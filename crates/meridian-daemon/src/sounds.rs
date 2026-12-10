//! The desktop's sounds, named as the freedesktop sound naming
//! specification names them: found in the sound theme the sound settings
//! pick, the themes it inherits and the freedesktop one last, decoded once and played on PipeWire streams of
//! their own, in the notification role, as loud as the sound settings'
//! alert volume says. Event sounds turned off silence them all.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    fs::File,
    io::{BufReader, Read},
    path::{Path, PathBuf},
    rc::{Rc, Weak},
    time::SystemTime,
};

use meridian_config::{Store, groups};
use pipewire::{
    keys,
    properties::properties,
    spa::{pod::Pod, sys as spa_sys, utils::Direction},
    stream::{StreamFlags, StreamListener, StreamRc, StreamState},
};

use crate::mixer::Core;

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
const MAX_SAMPLES: usize = 192_000 * 2 * LONGEST_SECONDS;
const BYTES_PER_SAMPLE: usize = size_of::<f32>();
/// How quickly a sound cut short fades away, in parts of a second: soon
/// enough not to be heard over the one taking its place, slow enough not
/// to click.
const CUT_FADE_PER_SECOND: usize = 200;
// Matches POSIX NAME_MAX so theme and sound names stay single path entries.
const MAX_NAME_BYTES: usize = 255;
// Bounds theme inheritance chains against loops or wide fan-out.
const MAX_THEMES: usize = 64;
// Bounds index.theme reads so an oversized file cannot exhaust memory.
const MAX_INDEX_BYTES: usize = 64 * 1024;
// Caps cached clips so distinct theme sounds cannot grow daemon memory without bound.
const MAX_CACHED_CLIPS: usize = 32;
// Caps cached PCM at about two full-length 192 kHz stereo clips.
const MAX_CACHED_BYTES: usize = 32 * 1024 * 1024;
// Caps simultaneous PipeWire streams to prevent node and fd exhaustion.
const MAX_PLAYING: usize = 8;
// Caps concurrent off-thread decodes so burst calls cannot exhaust memory.
const MAX_PENDING_DECODES: usize = 8;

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
    bytes: usize,
    last_used: u64,
    clip: Rc<Clip>,
}

#[derive(Default)]
struct Cache {
    entries: HashMap<PathBuf, Decoded>,
    bytes: usize,
    tick: u64,
}

impl Cache {
    fn next_tick(&mut self) -> u64 {
        self.tick = self.tick.wrapping_add(1);
        self.tick
    }

    fn get(&mut self, file: &Path, changed: Option<SystemTime>) -> Option<Rc<Clip>> {
        let tick = self.next_tick();
        let entry = self.entries.get_mut(file)?;
        if entry.changed != changed {
            return None;
        }
        entry.last_used = tick;
        Some(Rc::clone(&entry.clip))
    }

    fn insert(&mut self, file: PathBuf, changed: Option<SystemTime>, clip: Rc<Clip>) {
        let clip_bytes = clip.samples.len().saturating_mul(BYTES_PER_SAMPLE);
        if clip_bytes > MAX_CACHED_BYTES {
            return;
        }
        if let Some(previous) = self.entries.remove(&file) {
            self.bytes = self.bytes.saturating_sub(previous.bytes);
        }
        while self.entries.len() >= MAX_CACHED_CLIPS
            || self.bytes.saturating_add(clip_bytes) > MAX_CACHED_BYTES
        {
            let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(path, _)| path.clone())
            else {
                break;
            };
            if let Some(removed) = self.entries.remove(&oldest) {
                self.bytes = self.bytes.saturating_sub(removed.bytes);
            }
        }
        let last_used = self.next_tick();
        self.bytes = self.bytes.saturating_add(clip_bytes);
        self.entries.insert(
            file,
            Decoded {
                changed,
                bytes: clip_bytes,
                last_used,
                clip,
            },
        );
    }

    fn snapshot(&self) -> HashMap<PathBuf, Option<SystemTime>> {
        self.entries
            .iter()
            .map(|(path, entry)| (path.clone(), entry.changed))
            .collect()
    }
}

pub enum Resolved {
    Cached(PathBuf, Option<SystemTime>),
    Decoded(PathBuf, Option<SystemTime>, Clip),
}

pub struct DecodeSlot(Rc<Cell<usize>>);

impl Drop for DecodeSlot {
    fn drop(&mut self) {
        self.0.set(self.0.get().saturating_sub(1));
    }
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
    draining: bool,
}

pub struct Sounds {
    decoded: RefCell<Cache>,
    playing: Rc<RefCell<Vec<Playing>>>,
    pending_decodes: Rc<Cell<usize>>,
    next_id: Cell<u64>,
}

impl Sounds {
    pub fn new() -> Self {
        Self {
            decoded: RefCell::default(),
            playing: Rc::default(),
            pending_decodes: Rc::default(),
            next_id: Cell::new(0),
        }
    }

    /// Whether a sound of its own other than `name` is still playing.
    pub fn busy_but(&self, name: &str) -> bool {
        self.playing
            .borrow()
            .iter()
            .any(|playing| playing.name != name)
    }

    pub fn cut(&self, name: &str) {
        for playing in self.playing.borrow().iter() {
            if playing.name == name {
                playing.cut.set(true);
            }
        }
    }

    pub fn begin_decode(&self) -> Option<DecodeSlot> {
        let pending = self.pending_decodes.get();
        if pending >= MAX_PENDING_DECODES {
            return None;
        }
        self.pending_decodes.set(pending + 1);
        Some(DecodeSlot(Rc::clone(&self.pending_decodes)))
    }

    pub fn cached_mtimes(&self) -> HashMap<PathBuf, Option<SystemTime>> {
        self.decoded.borrow().snapshot()
    }

    pub fn take_resolved(&self, resolved: Resolved) -> Option<Rc<Clip>> {
        match resolved {
            Resolved::Cached(file, changed) => self.decoded.borrow_mut().get(&file, changed),
            Resolved::Decoded(file, changed, clip) => {
                let clip = Rc::new(clip);
                self.decoded
                    .borrow_mut()
                    .insert(file, changed, Rc::clone(&clip));
                Some(clip)
            }
        }
    }

    pub fn play_clip(&self, core: &Core, name: &str, clip: Rc<Clip>) {
        self.start(core, name, clip);
    }

    pub fn play_channel_clip(&self, core: &Core, name: &str, clip: &Clip, position: u32) {
        self.start_with(core, name, Rc::new(clip.mono()), 1.0, Some(position));
    }

    pub fn theme() -> String {
        Self::settings().theme
    }

    fn settings() -> groups::Sound {
        Store::desktop().get()
    }

    /// Plays `clip`, decoded from `file`, as a notification may ask.
    pub fn play_file(&self, core: &Core, file: &Path, clip: Clip) {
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

    fn start(&self, core: &Core, name: &str, clip: Rc<Clip>) {
        self.start_with(core, name, clip, Self::gain(), None);
    }

    fn start_with(
        &self,
        core: &Core,
        name: &str,
        clip: Rc<Clip>,
        gain: f32,
        position: Option<u32>,
    ) {
        if self.playing.borrow().len() >= MAX_PLAYING {
            tracing::debug!("sound playback limit reached; dropping {name}");
            return;
        }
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
    fn fill(&mut self, bytes: &mut [u8], requested: usize) -> usize {
        let channels = self.clip.channels;
        if self.cut.get() && self.fading_from.is_none() {
            self.fading_from = Some(self.at);
            let fade = self.clip.rate as usize / CUT_FADE_PER_SECOND * channels;
            self.end = self.end.min(self.at + fade);
        }
        let left = &self.clip.samples[self.at..self.end];
        let mut frames = (bytes.len() / (BYTES_PER_SAMPLE * channels)).min(left.len() / channels);
        if requested > 0 {
            frames = frames.min(requested);
        }
        for (index, (to, sample)) in bytes
            .as_chunks_mut::<BYTES_PER_SAMPLE>()
            .0
            .iter_mut()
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
    core: &Core,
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
    let stream = core.stream(NODE_NAME, properties)?;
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
                if let Some(data) = buffer.datas_mut().first_mut() {
                    let frames = data.data().map_or(0, |bytes| place.fill(bytes, requested));
                    let chunk = data.chunk_mut();
                    *chunk.offset_mut() = 0;
                    *chunk.stride_mut() = i32::try_from(stride).unwrap_or_default();
                    *chunk.size_mut() = (frames * stride) as u32;
                }
            }
            if place.at >= place.end && !place.draining {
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
    if clip.channels == 1 {
        meridian_pipewire::f32_format(
            clip.rate,
            &[speaker.unwrap_or(spa_sys::SPA_AUDIO_CHANNEL_MONO)],
        )
    } else {
        meridian_pipewire::f32_format(
            clip.rate,
            &[spa_sys::SPA_AUDIO_CHANNEL_FL, spa_sys::SPA_AUDIO_CHANNEL_FR],
        )
    }
}

pub fn is_valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME_BYTES
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\', '\0'])
}

pub fn channel_names(position: u32) -> Option<&'static [&'static str]> {
    CHANNEL_SOUNDS
        .iter()
        .find(|(known, _)| *known == position)
        .map(|&(_, names)| names)
}

pub fn bases() -> Vec<PathBuf> {
    meridian_dirs::data_folders()
        .into_iter()
        .map(|folder| folder.join("sounds"))
        .collect()
}

pub fn resolve(
    bases: &[PathBuf],
    theme: &str,
    names: &[String],
    cached: &HashMap<PathBuf, Option<SystemTime>>,
) -> Option<Resolved> {
    let file = names.iter().find_map(|name| find(bases, theme, name));
    let Some(file) = file else {
        tracing::debug!("no sound {names:?} in the theme {theme}");
        return None;
    };
    let changed = std::fs::metadata(&file)
        .and_then(|metadata| metadata.modified())
        .ok();
    if cached.get(&file) == Some(&changed) {
        return Some(Resolved::Cached(file, changed));
    }
    let clip = decode(&file)?;
    Some(Resolved::Decoded(file, changed, clip))
}

fn read_index(path: &Path) -> Option<String> {
    let file = File::open(path).ok()?;
    let limit = MAX_INDEX_BYTES as u64;
    if file.metadata().ok()?.len() > limit {
        return None;
    }
    let mut text = String::new();
    file.take(limit + 1).read_to_string(&mut text).ok()?;
    (text.len() <= MAX_INDEX_BYTES).then_some(text)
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
        if !is_valid_name(&theme) || !seen.insert(theme.clone()) {
            continue;
        }
        if themes.len() >= MAX_THEMES {
            break;
        }
        let index = bases
            .iter()
            .map(|base| base.join(&theme).join(INDEX))
            .find(|index| index.is_file());
        if let Some(index) = index.and_then(|index| read_index(&index)) {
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
    if !is_valid_name(name) {
        return None;
    }
    let themes = themes(bases, theme);
    let mut name = name;
    loop {
        if !is_valid_name(name) {
            return None;
        }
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
        .min(MAX_SAMPLES)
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
            .as_chunks::<BYTES_PER_SAMPLE>()
            .0
            .iter()
            .map(|&sample| f32::from_le_bytes(sample))
            .collect();
        assert!((written[0] - 1.0).abs() < 1e-6);
        assert!(written.windows(2).all(|pair| pair[1] < pair[0]));
        assert!(written[frames - 1] < 0.01);
        assert_eq!(place.at, place.end);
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
        assert_eq!(clip.samples.len(), MAX_SAMPLES);
    }

    #[test]
    fn what_is_not_a_file_is_not_played() {
        let folders = Folders::new();
        assert_eq!(decode(folders.0.path()), None);
    }

    #[test]
    fn sound_and_theme_names_cannot_escape_the_theme_folder() {
        let folders = Folders::new();
        let bases = [folders.base("system")];
        let outside = folders.base("outside.wav");
        std::fs::write(&outside, "").expect("outside sound");
        let theme_root = folders.base("system").join("Warm");
        std::fs::create_dir_all(theme_root.join("stereo")).expect("theme");
        std::fs::write(theme_root.join("escape.wav"), "").expect("escape sound");
        std::fs::write(folders.base("system").join("escape.wav"), "").expect("system escape");
        folders.index("system", "Warm", "../Evil, /tmp/abs, Base");
        folders.sound("system", "Base", "bell.oga");
        folders.sound("system", "../Evil", "evil.oga");

        let absolute = outside.with_extension("");
        assert_eq!(find(&bases, "Warm", absolute.to_str().unwrap()), None);
        assert_eq!(find(&bases, "Warm", "../escape"), None);
        assert_eq!(find(&bases, "Warm", "../../escape"), None);
        assert_eq!(find(&bases, "Warm", "sub/bell"), None);
        assert_eq!(find(&bases, "Warm", "..-extra"), None);
        assert_eq!(find(&bases, "../Evil", "evil"), None);
        assert_eq!(themes(&bases, "Warm"), ["Warm", "Base", FALLBACK_THEME]);
    }

    #[test]
    fn decoded_cache_bounds_entries_and_bytes() {
        let mut cache = Cache::default();
        let small = || {
            Rc::new(Clip {
                rate: 8000,
                channels: 1,
                samples: vec![0.0; 16],
            })
        };
        for index in 0..MAX_CACHED_CLIPS {
            cache.insert(PathBuf::from(format!("clip-{index}.wav")), None, small());
        }
        assert!(cache.get(Path::new("clip-0.wav"), None).is_some());
        cache.insert(PathBuf::from("clip-extra.wav"), None, small());
        assert_eq!(cache.entries.len(), MAX_CACHED_CLIPS);
        assert!(cache.get(Path::new("clip-0.wav"), None).is_some());
        assert!(cache.get(Path::new("clip-1.wav"), None).is_none());

        let half_limit = MAX_CACHED_BYTES / BYTES_PER_SAMPLE / 2 + 1;
        let large = || {
            Rc::new(Clip {
                rate: 48_000,
                channels: 2,
                samples: vec![0.0; half_limit],
            })
        };
        cache.insert(PathBuf::from("large-a.wav"), None, large());
        cache.insert(PathBuf::from("large-b.wav"), None, large());
        assert!(cache.bytes <= MAX_CACHED_BYTES);
        assert!(cache.get(Path::new("large-a.wav"), None).is_none());
        assert!(cache.get(Path::new("large-b.wav"), None).is_some());
    }

    #[test]
    fn pending_decodes_are_capped_and_released_on_drop() {
        let sounds = Sounds::new();
        let mut slots = Vec::new();
        for _ in 0..MAX_PENDING_DECODES {
            slots.push(sounds.begin_decode().expect("slot available"));
        }
        assert!(sounds.begin_decode().is_none());
        slots.pop();
        assert!(sounds.begin_decode().is_some());
    }
}
