//! The desktop's sounds, named as the freedesktop sound naming
//! specification names them: found in the sound theme the sound settings
//! pick, the themes it inherits and the freedesktop one last, decoded once and played on PipeWire streams of
//! their own, in the notification role, as loud as the sound settings'
//! alert volume says. Event sounds turned off silence them all but the
//! ring of a call.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    fs::File,
    io::{BufReader, Cursor},
    path::{Path, PathBuf},
    rc::{Rc, Weak},
    time::SystemTime,
};

use meridian_config::{Store, groups};
use pipewire::{
    core::CoreRc,
    keys,
    properties::properties,
    spa::{
        param::audio::{AudioFormat, AudioInfoRaw, MAX_CHANNELS},
        pod::{Object, Pod, Value, serialize::PodSerializer},
        sys as spa_sys,
        utils::Direction,
    },
    stream::{StreamFlags, StreamListener, StreamRc, StreamState},
};

const FALLBACK_THEME: &str = "freedesktop";
const INDEX: &str = "index.theme";
const EXTENSIONS: [&str; 3] = ["oga", "ogg", "wav"];
/// The name the streams' nodes go by, which the mixer does not count as
/// something playing.
pub const NODE_NAME: &str = "meridian-sound";
/// How much of a file is played at most: a notification may name any
/// file, and decoding it holds the daemon up.
const LONGEST_SECONDS: usize = 10;
/// The most samples kept of a file, as many as ten seconds of 192 kHz
/// stereo: its rate and channels are the header's own words, which may
/// say anything.
const MOST_SAMPLES: usize = 192_000 * 2 * LONGEST_SECONDS;
const BYTES_PER_SAMPLE: usize = size_of::<f32>();
/// How quickly a sound cut short fades away, in parts of a second: soon
/// enough not to be heard over the one taking its place, slow enough not
/// to click.
const CUT_FADE_PER_SECOND: usize = 200;
const RING_PAUSE_SECONDS: f32 = 1.4;

/// A sound decoded: interleaved samples, one or two channels.
#[derive(Debug, PartialEq)]
pub struct Clip {
    rate: u32,
    channels: usize,
    samples: Vec<f32>,
}

impl Clip {
    fn mono(&self) -> Self {
        Self {
            rate: self.rate,
            channels: 1,
            samples: self
                .samples
                .chunks_exact(self.channels)
                .map(|frame| frame.iter().sum::<f32>() / self.channels as f32)
                .collect(),
        }
    }
}

const CHANNEL_SOUNDS: [(u32, &[&str]); 9] = [
    (spa_sys::SPA_AUDIO_CHANNEL_FL, &["audio-channel-front-left"]),
    (
        spa_sys::SPA_AUDIO_CHANNEL_FR,
        &["audio-channel-front-right"],
    ),
    (
        spa_sys::SPA_AUDIO_CHANNEL_FC,
        &["audio-channel-front-center"],
    ),
    (
        spa_sys::SPA_AUDIO_CHANNEL_LFE,
        &["audio-channel-lfe", "audio-channel-front-center"],
    ),
    (spa_sys::SPA_AUDIO_CHANNEL_RL, &["audio-channel-rear-left"]),
    (spa_sys::SPA_AUDIO_CHANNEL_RR, &["audio-channel-rear-right"]),
    (
        spa_sys::SPA_AUDIO_CHANNEL_RC,
        &["audio-channel-rear-center"],
    ),
    (spa_sys::SPA_AUDIO_CHANNEL_SL, &["audio-channel-side-left"]),
    (spa_sys::SPA_AUDIO_CHANNEL_SR, &["audio-channel-side-right"]),
];

struct Decoded {
    changed: Option<SystemTime>,
    clip: Rc<Clip>,
}

struct Playing {
    id: u64,
    name: String,
    cut: Rc<Cell<bool>>,
    _stream: StreamRc,
    _listener: StreamListener<Place>,
}

struct Place {
    clip: Rc<Clip>,
    gain: f32,
    at: usize,
    end: usize,
    cut: Rc<Cell<bool>>,
    fading_from: Option<usize>,
    looped: bool,
    draining: bool,
}

pub struct Sounds {
    decoded: RefCell<HashMap<PathBuf, Decoded>>,
    playing: Rc<RefCell<Vec<Playing>>>,
    next_id: Cell<u64>,
    ring: Cell<Option<u64>>,
}

impl Sounds {
    pub fn new() -> Self {
        Self {
            decoded: RefCell::default(),
            playing: Rc::default(),
            next_id: Cell::new(0),
            ring: Cell::new(None),
        }
    }

    /// Whether a sound of its own other than `name` is still playing.
    pub fn busy_but(&self, name: &str) -> bool {
        self.playing
            .borrow()
            .iter()
            .any(|playing| playing.name != name)
    }

    /// Plays the theme's sound named `name` in place of the same sound
    /// still playing, which fades away.
    pub fn replay(&self, core: &CoreRc, name: &str) {
        for playing in self.playing.borrow().iter() {
            if playing.name == name {
                playing.cut.set(true);
            }
        }
        self.play(core, name);
    }

    /// Plays the theme's sound named `name`, if it has one.
    pub fn play(&self, core: &CoreRc, name: &str) {
        if !Self::enabled() {
            return;
        }
        let theme = Self::theme();
        let Some(file) = find(&bases(), &theme, name) else {
            tracing::debug!("no sound {name} in the theme {theme}");
            return;
        };
        if let Some(clip) = self.decoded(file) {
            self.start(core, name, clip);
        }
    }

    /// Plays the theme's sound naming the speaker at `position` from that
    /// speaker alone, whether or not event sounds are on and however loud
    /// alerts are, since it was asked for.
    pub fn play_on(&self, core: &CoreRc, position: u32) {
        let Some(&(_, names)) = CHANNEL_SOUNDS.iter().find(|(known, _)| *known == position) else {
            return;
        };
        let theme = Self::theme();
        let Some(file) = names.iter().find_map(|name| find(&bases(), &theme, name)) else {
            tracing::debug!("no sound for channel {position} in the theme {theme}");
            return;
        };
        if let Some(clip) = self.decoded(file) {
            self.start_with(core, names[0], Rc::new(clip.mono()), 1.0, Some(position));
        }
    }

    /// Plays the theme's sound named `name` over and over, a pause after
    /// each time, in place of a ring playing, until [`Sounds::stop_ringing`];
    /// whether or not event sounds are on, since a call is not an event
    /// sound.
    pub fn ring(&self, core: &CoreRc, name: &str) {
        self.stop_ringing();
        let theme = Self::theme();
        let Some(file) = find(&bases(), &theme, name) else {
            tracing::warn!("no sound {name} in the theme {theme} to ring with");
            return;
        };
        let Some(clip) = self.decoded(file) else {
            return;
        };
        let pause = (RING_PAUSE_SECONDS * clip.rate as f32) as usize * clip.channels;
        let mut samples = Vec::with_capacity(clip.samples.len() + pause);
        samples.extend_from_slice(&clip.samples);
        samples.resize(clip.samples.len() + pause, 0.0);
        let paused = Clip {
            rate: clip.rate,
            channels: clip.channels,
            samples,
        };
        self.ring.set(Some(self.next_id.get()));
        self.start_looped(core, name, Rc::new(paused), Self::gain(), None, true);
    }

    /// Has the ring playing fade away.
    pub fn stop_ringing(&self) {
        let Some(ring) = self.ring.take() else {
            return;
        };
        for playing in self.playing.borrow().iter() {
            if playing.id == ring {
                playing.cut.set(true);
            }
        }
    }

    fn theme() -> String {
        Self::settings().theme
    }

    fn settings() -> groups::Sound {
        Store::desktop().get()
    }

    fn decoded(&self, file: PathBuf) -> Option<Rc<Clip>> {
        let changed = std::fs::metadata(&file)
            .and_then(|metadata| metadata.modified())
            .ok();
        if let Some(decoded) = self.decoded.borrow().get(&file)
            && decoded.changed == changed
        {
            return Some(Rc::clone(&decoded.clip));
        }
        let clip = Rc::new(decode(&file)?);
        self.decoded.borrow_mut().insert(
            file,
            Decoded {
                changed,
                clip: Rc::clone(&clip),
            },
        );
        Some(clip)
    }

    /// Plays `clip`, decoded from `file`, as a notification may ask.
    pub fn play_file(&self, core: &CoreRc, file: &Path, clip: Clip) {
        if !Self::enabled() {
            return;
        }
        let name = file.file_stem().unwrap_or_default().to_string_lossy();
        self.start(core, &name, Rc::new(clip));
    }

    pub fn enabled() -> bool {
        Self::settings().event_sounds
    }

    fn gain() -> f32 {
        let level = Self::settings().alert_volume;
        level.powi(3) as f32
    }

    fn start(&self, core: &CoreRc, name: &str, clip: Rc<Clip>) {
        self.start_with(core, name, clip, Self::gain(), None);
    }

    fn start_with(
        &self,
        core: &CoreRc,
        name: &str,
        clip: Rc<Clip>,
        gain: f32,
        position: Option<u32>,
    ) {
        self.start_looped(core, name, clip, gain, position, false);
    }

    fn start_looped(
        &self,
        core: &CoreRc,
        name: &str,
        clip: Rc<Clip>,
        gain: f32,
        position: Option<u32>,
        looped: bool,
    ) {
        let id = self.next_id.get();
        self.next_id.set(id + 1);
        let cut = Rc::new(Cell::new(false));
        let place = Place {
            end: clip.samples.len(),
            clip,
            gain,
            at: 0,
            cut,
            fading_from: None,
            looped,
            draining: false,
        };
        match stream(
            core,
            name,
            place,
            position,
            id,
            Rc::downgrade(&self.playing),
        ) {
            Ok(playing) => self.playing.borrow_mut().push(playing),
            Err(error) => tracing::warn!("could not play {name}: {error}"),
        }
    }
}

impl Place {
    fn looping(&self) -> bool {
        self.looped && !self.cut.get()
    }

    fn fill(&mut self, bytes: &mut [u8], requested: usize) -> usize {
        let channels = self.clip.channels;
        if self.cut.get() && self.fading_from.is_none() {
            self.fading_from = Some(self.at);
            let fade = self.clip.rate as usize / CUT_FADE_PER_SECOND * channels;
            self.end = self.end.min(self.at + fade);
        }
        if self.looping() && self.at >= self.end {
            self.at = 0;
        }
        let left = &self.clip.samples[self.at..self.end];
        let mut frames = (bytes.len() / (BYTES_PER_SAMPLE * channels)).min(left.len() / channels);
        if requested > 0 {
            frames = frames.min(requested);
        }
        for (index, (to, sample)) in bytes
            .chunks_exact_mut(BYTES_PER_SAMPLE)
            .zip(&left[..frames * channels])
            .enumerate()
        {
            let faded = self.fading_from.map_or(1.0, |from| {
                1.0 - (self.at + index - from) as f32 / (self.end - from) as f32
            });
            to.copy_from_slice(&(sample * self.gain * faded).to_le_bytes());
        }
        self.at += frames * channels;
        frames
    }
}

fn stream(
    core: &CoreRc,
    name: &str,
    place: Place,
    position: Option<u32>,
    id: u64,
    playing: Weak<RefCell<Vec<Playing>>>,
) -> Result<Playing, pipewire::Error> {
    let cut = Rc::clone(&place.cut);
    let mut properties = properties! {
        *keys::MEDIA_TYPE => "Audio",
        *keys::MEDIA_CATEGORY => "Playback",
        *keys::MEDIA_ROLE => "Notification",
        *keys::MEDIA_NAME => name,
        *keys::APP_NAME => "Meridian",
        *keys::NODE_NAME => NODE_NAME,
    };
    if position.is_some() {
        // Or a front speaker's sound is spread to the center and the back.
        properties.insert("channelmix.upmix", "false");
    }
    let stream = StreamRc::new(core.clone(), NODE_NAME, properties)?;
    let finish = move || {
        let playing = playing.clone();
        // Not from within the stream's own callbacks, which dropping it
        // would pull out from under.
        meridian_loop::idle(move || {
            if let Some(playing) = playing.upgrade() {
                playing.borrow_mut().retain(|playing| playing.id != id);
            }
        });
    };
    let drained = finish.clone();
    let format = format(&place.clip, position);
    let listener = stream
        .add_local_listener_with_user_data(place)
        .process(|stream, place| {
            if let Some(mut buffer) = stream.dequeue_buffer() {
                let requested = usize::try_from(buffer.requested()).unwrap_or_default();
                let stride = BYTES_PER_SAMPLE * place.clip.channels;
                let data = &mut buffer.datas_mut()[0];
                let frames = data.data().map_or(0, |bytes| place.fill(bytes, requested));
                let chunk = data.chunk_mut();
                *chunk.offset_mut() = 0;
                *chunk.stride_mut() = i32::try_from(stride).unwrap_or_default();
                *chunk.size_mut() = (frames * stride) as u32;
            }
            if place.at >= place.end && !place.draining && !place.looping() {
                place.draining = true;
                if let Err(error) = stream.flush(true) {
                    tracing::warn!("a sound did not end: {error}");
                }
            }
        })
        .drained(move |_, _| drained())
        .state_changed(move |_, _, _, state| {
            if matches!(state, StreamState::Error(_) | StreamState::Unconnected) {
                finish();
            }
        })
        .register()?;
    let format = Pod::from_bytes(&format).ok_or(pipewire::Error::CreationFailed)?;
    stream.connect(
        Direction::Output,
        None,
        StreamFlags::AUTOCONNECT | StreamFlags::MAP_BUFFERS,
        &mut [format],
    )?;
    Ok(Playing {
        id,
        name: name.to_owned(),
        cut,
        _stream: stream,
        _listener: listener,
    })
}

fn format(clip: &Clip, speaker: Option<u32>) -> Vec<u8> {
    let mut info = AudioInfoRaw::new();
    info.set_format(AudioFormat::F32LE);
    info.set_rate(clip.rate);
    info.set_channels(clip.channels as u32);
    let mut position = [0; MAX_CHANNELS];
    if clip.channels == 1 {
        position[0] = speaker.unwrap_or(spa_sys::SPA_AUDIO_CHANNEL_MONO);
    } else {
        position[0] = spa_sys::SPA_AUDIO_CHANNEL_FL;
        position[1] = spa_sys::SPA_AUDIO_CHANNEL_FR;
    }
    info.set_position(position);
    let object = Value::Object(Object {
        type_: spa_sys::SPA_TYPE_OBJECT_Format,
        id: spa_sys::SPA_PARAM_EnumFormat,
        properties: info.into(),
    });
    PodSerializer::serialize(Cursor::new(Vec::new()), &object)
        .map(|(bytes, _)| bytes.into_inner())
        .unwrap_or_default()
}

fn bases() -> Vec<PathBuf> {
    let absolute = |folder: &Path| folder.is_absolute();
    let own = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|folder| absolute(folder))
        .or_else(|| std::env::home_dir().map(|home| home.join(".local/share")));
    let system = std::env::var_os("XDG_DATA_DIRS")
        .filter(|folders| !folders.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    own.into_iter()
        .chain(std::env::split_paths(&system).filter(|folder| absolute(folder)))
        .map(|folder| folder.join("sounds"))
        .collect()
}

fn inherits(index: &str) -> Vec<String> {
    let mut in_theme = false;
    for line in index.lines().map(str::trim) {
        if line.starts_with('[') {
            in_theme = line == "[Sound Theme]";
        } else if in_theme
            && let Some((key, value)) = line.split_once('=')
            && key.trim() == "Inherits"
        {
            return value
                .split(',')
                .map(|parent| parent.trim().to_owned())
                .collect();
        }
    }
    Vec::new()
}

fn themes(bases: &[PathBuf], theme: &str) -> Vec<String> {
    let mut themes = Vec::new();
    let mut seen = HashSet::new();
    let mut waiting = vec![theme.to_owned()];
    while let Some(theme) = waiting.pop() {
        if theme.is_empty() || !seen.insert(theme.clone()) {
            continue;
        }
        let index = bases
            .iter()
            .map(|base| base.join(&theme).join(INDEX))
            .find(|index| index.is_file());
        if let Some(index) = index.and_then(|index| std::fs::read_to_string(index).ok()) {
            // Looked in in the order listed.
            waiting.extend(inherits(&index).into_iter().rev());
        }
        themes.push(theme);
    }
    if !themes.iter().any(|theme| theme == FALLBACK_THEME) {
        themes.push(FALLBACK_THEME.to_owned());
    }
    themes
}

fn find(bases: &[PathBuf], theme: &str, name: &str) -> Option<PathBuf> {
    let themes = themes(bases, theme);
    let mut name = name;
    loop {
        let found = themes.iter().find_map(|theme| {
            bases.iter().find_map(|base| {
                EXTENSIONS
                    .iter()
                    .map(|extension| {
                        base.join(theme)
                            .join("stereo")
                            .join(format!("{name}.{extension}"))
                    })
                    .find(|file| file.is_file())
            })
        });
        if found.is_some() {
            return found;
        }
        name = &name[..name.rfind('-')?];
    }
}

/// The sound in `file`, Ogg Vorbis or WAV, its first two channels at most.
/// Anything but a file is refused, a pipe or a device never ending.
pub fn decode(file: &Path) -> Option<Clip> {
    if !std::fs::metadata(file).is_ok_and(|metadata| metadata.is_file()) {
        tracing::warn!("cannot play {}: not a file", file.display());
        return None;
    }
    let decoded = if file.extension().is_some_and(|extension| extension == "wav") {
        decode_wav(file)
    } else {
        decode_vorbis(file)
    };
    match decoded {
        Ok(clip) if clip.rate > 0 && clip.channels > 0 => Some(clip),
        Ok(_) => {
            tracing::warn!("{} holds no sound", file.display());
            None
        }
        Err(error) => {
            tracing::warn!("cannot play {}: {error}", file.display());
            None
        }
    }
}

fn decode_vorbis(file: &Path) -> Result<Clip, Box<dyn std::error::Error>> {
    let mut reader = lewton::inside_ogg::OggStreamReader::new(BufReader::new(File::open(file)?))?;
    let rate = reader.ident_hdr.audio_sample_rate;
    let channels = usize::from(reader.ident_hdr.audio_channels);
    let most = most_samples(rate, channels);
    let mut samples = Vec::new();
    while samples.len() < most
        && let Some(packet) =
            reader.read_dec_packet_generic::<lewton::samples::InterleavedSamples<f32>>()?
    {
        samples.extend(packet.samples);
    }
    samples.truncate(most);
    Ok(two_channels(rate, channels, samples))
}

fn decode_wav(file: &Path) -> Result<Clip, Box<dyn std::error::Error>> {
    let mut reader = hound::WavReader::open(file)?;
    let spec = reader.spec();
    let channels = usize::from(spec.channels);
    let most = most_samples(spec.sample_rate, channels);
    let samples = match spec.sample_format {
        hound::SampleFormat::Float => reader
            .samples::<f32>()
            .take(most)
            .collect::<Result<Vec<_>, _>>()?,
        hound::SampleFormat::Int => {
            // The header's own word, which may say anything.
            let bits = spec.bits_per_sample;
            if !(1..=32).contains(&bits) {
                return Err(format!("{bits} bits a sample").into());
            }
            let full = (1_i64 << (bits - 1)) as f32;
            reader
                .samples::<i32>()
                .take(most)
                .map(|sample| sample.map(|sample| sample as f32 / full))
                .collect::<Result<Vec<_>, _>>()?
        }
    };
    Ok(two_channels(spec.sample_rate, channels, samples))
}

fn most_samples(rate: u32, channels: usize) -> usize {
    (rate as usize)
        .saturating_mul(channels)
        .saturating_mul(LONGEST_SECONDS)
        .min(MOST_SAMPLES)
}

fn two_channels(rate: u32, channels: usize, mut samples: Vec<f32>) -> Clip {
    if channels <= 2 {
        samples.truncate(samples.len() / channels.max(1) * channels);
        return Clip {
            rate,
            channels,
            samples,
        };
    }
    Clip {
        rate,
        channels: 2,
        samples: samples
            .chunks_exact(channels)
            .flat_map(|frame| [frame[0], frame[1]])
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Folders(tempfile::TempDir);

    impl Folders {
        fn new() -> Self {
            Self(tempfile::tempdir().expect("a folder"))
        }

        fn base(&self, name: &str) -> PathBuf {
            self.0.path().join(name)
        }

        fn sound(&self, base: &str, theme: &str, file: &str) -> PathBuf {
            let folder = self.base(base).join(theme).join("stereo");
            std::fs::create_dir_all(&folder).expect("a theme");
            let file = folder.join(file);
            std::fs::write(&file, "").expect("a sound");
            file
        }

        fn index(&self, base: &str, theme: &str, inherits: &str) {
            let folder = self.base(base).join(theme);
            std::fs::create_dir_all(&folder).expect("a theme");
            std::fs::write(
                folder.join(INDEX),
                format!("[Sound Theme]\nName={theme}\nInherits={inherits}\n"),
            )
            .expect("an index");
        }
    }

    #[test]
    fn a_sound_cut_short_fades_away_within_a_moment_and_asks_go_no_further() {
        let mut place = Place {
            clip: Rc::new(Clip {
                rate: 48000,
                channels: 1,
                samples: vec![1.0; 48000],
            }),
            gain: 1.0,
            at: 0,
            end: 48000,
            cut: Rc::default(),
            fading_from: None,
            looped: false,
            draining: false,
        };
        let mut bytes = vec![0; 4096 * BYTES_PER_SAMPLE];
        assert_eq!(place.fill(&mut bytes, 100), 100);
        assert_eq!(
            place.fill(&mut bytes, 0),
            4096,
            "the whole buffer when not told"
        );
        place.cut.set(true);
        let frames = place.fill(&mut bytes, 1024);
        assert_eq!(frames, 48000 / CUT_FADE_PER_SECOND);
        let written: Vec<f32> = bytes[..frames * BYTES_PER_SAMPLE]
            .chunks_exact(BYTES_PER_SAMPLE)
            .map(|sample| f32::from_le_bytes(sample.try_into().unwrap()))
            .collect();
        assert!((written[0] - 1.0).abs() < 1e-6);
        assert!(written.windows(2).all(|pair| pair[1] < pair[0]));
        assert!(written[frames - 1] < 0.01);
        assert_eq!(place.at, place.end);
    }

    #[test]
    fn a_ring_starts_over_until_it_is_cut_then_fades_away() {
        let mut place = Place {
            clip: Rc::new(Clip {
                rate: 48000,
                channels: 1,
                samples: vec![1.0; 1000],
            }),
            gain: 1.0,
            at: 0,
            end: 1000,
            cut: Rc::default(),
            fading_from: None,
            looped: true,
            draining: false,
        };
        let mut bytes = vec![0; 4096 * BYTES_PER_SAMPLE];
        let mut written = 0;
        for _ in 0..5 {
            written += place.fill(&mut bytes, 0);
        }
        assert_eq!(written, 5000, "played five times over");
        assert!(place.looping());
        place.at = 100;
        place.cut.set(true);
        assert!(!place.looping());
        let frames = place.fill(&mut bytes, 0);
        assert_eq!(frames, 48000 / CUT_FADE_PER_SECOND);
        assert_eq!(place.fill(&mut bytes, 0), 0, "not started over once cut");
    }

    #[test]
    fn a_sound_is_found_in_the_theme_then_what_it_inherits_then_freedesktop() {
        let folders = Folders::new();
        let bases = [folders.base("user"), folders.base("system")];
        folders.index("system", "Warm", "Base");
        let own = folders.sound("system", "Warm", "bell.oga");
        let inherited = folders.sound("user", "Base", "complete.wav");
        let fallback = folders.sound("system", FALLBACK_THEME, "dialog-error.oga");
        folders.sound("system", "Other", "dialog-error.oga");
        assert_eq!(find(&bases, "Warm", "bell"), Some(own));
        assert_eq!(find(&bases, "Warm", "complete"), Some(inherited));
        assert_eq!(find(&bases, "Warm", "dialog-error"), Some(fallback));
        assert_eq!(find(&bases, "Warm", "phone-incoming-call"), None);
    }

    #[test]
    fn the_user_s_own_copy_of_a_theme_comes_first() {
        let folders = Folders::new();
        let bases = [folders.base("user"), folders.base("system")];
        let mine = folders.sound("user", "Warm", "bell.oga");
        folders.sound("system", "Warm", "bell.oga");
        assert_eq!(find(&bases, "Warm", "bell"), Some(mine));
    }

    #[test]
    fn a_name_not_found_falls_back_on_its_shorter_names_in_every_theme_first() {
        let folders = Folders::new();
        let bases = [folders.base("system")];
        let bell = folders.sound("system", "Warm", "bell.oga");
        let window = folders.sound("system", FALLBACK_THEME, "bell-window.oga");
        assert_eq!(find(&bases, "Warm", "bell-window-system"), Some(window));
        assert_eq!(find(&bases, "Warm", "bell-terminal"), Some(bell));
    }

    #[test]
    fn themes_inheriting_each_other_are_looked_in_once() {
        let folders = Folders::new();
        let bases = [folders.base("system")];
        folders.index("system", "A", "B, C");
        folders.index("system", "B", "A");
        assert_eq!(themes(&bases, "A"), ["A", "B", "C", FALLBACK_THEME]);
    }

    #[test]
    fn a_frame_cut_short_is_left_out() {
        assert_eq!(
            two_channels(8000, 2, vec![0.5, 0.5, 0.25]).samples,
            [0.5, 0.5]
        );
    }

    #[test]
    fn a_wav_of_more_channels_keeps_the_first_two_as_floats() {
        let folders = Folders::new();
        let file = folders.base("four.wav");
        let spec = hound::WavSpec {
            channels: 4,
            sample_rate: 8000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(&file, spec).expect("a writer");
        for sample in [16384_i16, -16384, 0, 0, 8192, 0, 0, 0] {
            writer.write_sample(sample).expect("a sample");
        }
        writer.finalize().expect("a file");
        assert_eq!(
            decode(&file),
            Some(Clip {
                rate: 8000,
                channels: 2,
                samples: vec![0.5, -0.5, 0.25, 0.0],
            })
        );
    }

    #[test]
    fn a_wav_claiming_more_bits_than_its_samples_hold_is_refused() {
        let folders = Folders::new();
        let file = folders.base("wide.wav");
        // An extensible fmt chunk: one channel, 8000 Hz, 32 bits in the
        // container, 4096 of them said to be valid, integer samples.
        let mut fmt = Vec::new();
        fmt.extend(0xFFFE_u16.to_le_bytes());
        fmt.extend(1_u16.to_le_bytes());
        fmt.extend(8000_u32.to_le_bytes());
        fmt.extend(32_000_u32.to_le_bytes());
        fmt.extend(4_u16.to_le_bytes());
        fmt.extend(32_u16.to_le_bytes());
        fmt.extend(22_u16.to_le_bytes());
        fmt.extend(4096_u16.to_le_bytes());
        fmt.extend(4_u32.to_le_bytes());
        fmt.extend([
            1, 0, 0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xAA, 0, 0x38, 0x9B, 0x71,
        ]);
        let data = [0_u8; 8];
        let mut wav = b"RIFF".to_vec();
        wav.extend(
            u32::try_from(4 + 8 + fmt.len() + 8 + data.len())
                .unwrap()
                .to_le_bytes(),
        );
        wav.extend(b"WAVEfmt ");
        wav.extend(u32::try_from(fmt.len()).unwrap().to_le_bytes());
        wav.extend(&fmt);
        wav.extend(b"data");
        wav.extend(u32::try_from(data.len()).unwrap().to_le_bytes());
        wav.extend(data);
        std::fs::write(&file, wav).expect("a file");
        assert_eq!(decode(&file), None);
    }

    #[test]
    fn no_more_samples_are_kept_than_ten_seconds_of_the_finest_stereo() {
        assert_eq!(most_samples(48_000, 2), 960_000);
        assert_eq!(most_samples(u32::MAX, 65_535), 3_840_000);
    }

    #[test]
    fn a_wav_claiming_a_rate_beyond_its_length_is_decoded_no_further_than_the_most_kept() {
        let folders = Folders::new();
        let file = folders.base("fast.wav");
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 1_000_000_000,
            bits_per_sample: 8,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(&file, spec).expect("a writer");
        for _ in 0..4_000_000 {
            writer.write_sample(0_i8).expect("a sample");
        }
        writer.finalize().expect("a file");
        let clip = decode(&file).expect("a clip");
        assert_eq!(clip.samples.len(), MOST_SAMPLES);
    }

    #[test]
    fn what_is_not_a_file_is_not_played() {
        let folders = Folders::new();
        assert_eq!(decode(folders.0.path()), None);
    }
}
