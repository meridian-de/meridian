//! org.meridian.Audio: the sound outputs and inputs, the default ones'
//! volumes, and the apps playing sound with theirs, for the top bar, the
//! volume keys and Settings; and the desktop's sounds, played as asked.
//! How loud both are, told in `Levels` every moment to those who asked.
//! org.meridian.Privacy: which apps record sound, and whether a camera
//! films or the screen is shared, for the top bar to show. What changes is announced by `PropertiesChanged`.

use std::{
    cell::RefCell,
    collections::HashMap,
    fmt::Display,
    path::PathBuf,
    rc::{Rc, Weak},
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use meridian_loop::{
    Source, Task,
    bus::{self, Calls, Outbox},
};
use pipewire::{context::ContextRc, loop_::LoopRc, loop_::Timeout};
use zbus::{Connection, fdo, message::Header, object_server::SignalEmitter, zvariant::Value};

use crate::{
    levels::Meters,
    mixer::{Mixer, POSITIONS, Sound, Stream, Watched},
    sounds::{self, Sounds},
};

const PATH: &str = "/org/meridian/Audio";
const INTERFACE: &str = "org.meridian.Audio";
const PROPERTY_NAMES: [&str; 18] = [
    "Available",
    "Volume",
    "Muted",
    "Outputs",
    "DefaultOutput",
    "Balance",
    "Channels",
    "HasInput",
    "InputMuted",
    "Inputs",
    "DefaultInput",
    "InputVolume",
    "Streams",
    "RecordingStreams",
    "OutputProfiles",
    "OutputProfile",
    "InputProfiles",
    "InputProfile",
];
const PRIVACY_PATH: &str = "/org/meridian/Privacy";
const PRIVACY: &str = "org.meridian.Privacy";
const PRIVACY_PROPERTY_NAMES: [&str; 3] = ["Recording", "Filming", "SharingScreen"];
const MAX_VOLUME: f64 = 1.5;
const LEVELS_EVERY: Duration = Duration::from_millis(50);
/// How long to wait before trying PipeWire again.
const RETRY: Duration = Duration::from_secs(2);

enum Set {
    Volume(f64),
    Muted(bool),
    DefaultOutput(String),
    Balance(f64),
    OutputProfile(i32),
    InputProfile(i32),
    InputMuted(bool),
    DefaultInput(String),
    InputVolume(f64),
    StreamVolume(u32, f64),
    StreamMuted(u32, bool),
    StreamTarget(u32, String),
}

struct Served {
    calls: Calls<Shared>,
    told: Arc<Mutex<Sound>>,
}

impl Served {
    fn set(&self, set: Set) -> impl Future<Output = fdo::Result<()>> + use<'_> {
        self.calls.run(move |shared| shared.call(set))
    }

    fn get<T>(&self, name: &str) -> fdo::Result<T>
    where
        T: TryFrom<Value<'static>>,
        T::Error: Display,
    {
        let value = value_of(
            &self.told.lock().unwrap_or_else(PoisonError::into_inner),
            name,
        );
        T::try_from(value).map_err(|error| fdo::Error::Failed(error.to_string()))
    }
}

fn sender(header: &Header<'_>) -> fdo::Result<String> {
    header
        .sender()
        .map(ToString::to_string)
        .ok_or_else(|| fdo::Error::InvalidArgs("a caller with no name".to_owned()))
}

fn finite(value: f64) -> fdo::Result<f64> {
    value
        .is_finite()
        .then_some(value)
        .ok_or_else(|| fdo::Error::InvalidArgs(format!("{value} is not finite")))
}

#[zbus::interface(name = "org.meridian.Audio")]
impl Served {
    async fn set_volume(&self, volume: f64) -> fdo::Result<()> {
        self.set(Set::Volume(finite(volume)?)).await
    }

    async fn set_muted(&self, muted: bool) -> fdo::Result<()> {
        self.set(Set::Muted(muted)).await
    }

    async fn set_default_output(&self, name: String) -> fdo::Result<()> {
        self.set(Set::DefaultOutput(name)).await
    }

    async fn set_balance(&self, balance: f64) -> fdo::Result<()> {
        self.set(Set::Balance(finite(balance)?)).await
    }

    async fn set_output_profile(&self, index: i32) -> fdo::Result<()> {
        self.set(Set::OutputProfile(index)).await
    }

    async fn set_input_profile(&self, index: i32) -> fdo::Result<()> {
        self.set(Set::InputProfile(index)).await
    }

    async fn set_input_muted(&self, muted: bool) -> fdo::Result<()> {
        self.set(Set::InputMuted(muted)).await
    }

    async fn set_default_input(&self, name: String) -> fdo::Result<()> {
        self.set(Set::DefaultInput(name)).await
    }

    async fn set_input_volume(&self, volume: f64) -> fdo::Result<()> {
        self.set(Set::InputVolume(finite(volume)?)).await
    }

    async fn set_stream_volume(&self, id: u32, volume: f64) -> fdo::Result<()> {
        self.set(Set::StreamVolume(id, finite(volume)?)).await
    }

    async fn set_stream_muted(&self, id: u32, muted: bool) -> fdo::Result<()> {
        self.set(Set::StreamMuted(id, muted)).await
    }

    async fn set_stream_target(&self, id: u32, name: String) -> fdo::Result<()> {
        self.set(Set::StreamTarget(id, name)).await
    }

    async fn play(&self, name: String) -> fdo::Result<()> {
        if !sounds::is_valid_name(&name) {
            return Err(fdo::Error::InvalidArgs(format!(
                "invalid sound name: {name}"
            )));
        }
        self.calls
            .run(move |shared| shared.play_theme(name, false))
            .await
    }

    async fn play_if_quiet(&self, name: String) -> fdo::Result<()> {
        if !sounds::is_valid_name(&name) {
            return Err(fdo::Error::InvalidArgs(format!(
                "invalid sound name: {name}"
            )));
        }
        self.calls
            .run(move |shared| shared.play_theme(name, true))
            .await
    }

    async fn play_file(&self, path: String) -> fdo::Result<()> {
        self.calls
            .run(move |shared| shared.play_file(path.into()))
            .await
    }

    async fn test_channel(&self, channel: String) -> fdo::Result<()> {
        self.calls
            .run(move |shared| shared.test_channel(&channel))
            .await
    }

    /// `Levels` told to the caller until it asks no more or goes away.
    async fn watch_levels(&self, #[zbus(header)] header: Header<'_>) -> fdo::Result<()> {
        let sender = sender(&header)?;
        self.calls
            .run(move |shared| shared.watch_levels(sender))
            .await
    }

    async fn unwatch_levels(&self, #[zbus(header)] header: Header<'_>) -> fdo::Result<()> {
        let sender = sender(&header)?;
        self.calls
            .run(move |shared| shared.unwatch_levels(&sender))
            .await
    }

    #[zbus(signal)]
    async fn levels(emitter: &SignalEmitter<'_>, output: f64, input: f64) -> zbus::Result<()>;

    #[zbus(property)]
    fn available(&self) -> fdo::Result<bool> {
        self.get("Available")
    }

    #[zbus(property)]
    fn volume(&self) -> fdo::Result<f64> {
        self.get("Volume")
    }

    #[zbus(property)]
    fn muted(&self) -> fdo::Result<bool> {
        self.get("Muted")
    }

    #[zbus(property)]
    fn outputs(&self) -> fdo::Result<Vec<(String, String)>> {
        self.get("Outputs")
    }

    #[zbus(property)]
    fn default_output(&self) -> fdo::Result<String> {
        self.get("DefaultOutput")
    }

    #[zbus(property)]
    fn balance(&self) -> fdo::Result<f64> {
        self.get("Balance")
    }

    #[zbus(property)]
    fn channels(&self) -> fdo::Result<Vec<String>> {
        self.get("Channels")
    }

    #[zbus(property)]
    fn has_input(&self) -> fdo::Result<bool> {
        self.get("HasInput")
    }

    #[zbus(property)]
    fn input_muted(&self) -> fdo::Result<bool> {
        self.get("InputMuted")
    }

    #[zbus(property)]
    fn inputs(&self) -> fdo::Result<Vec<(String, String)>> {
        self.get("Inputs")
    }

    #[zbus(property)]
    fn default_input(&self) -> fdo::Result<String> {
        self.get("DefaultInput")
    }

    #[zbus(property)]
    fn input_volume(&self) -> fdo::Result<f64> {
        self.get("InputVolume")
    }

    #[zbus(property)]
    fn streams(&self) -> fdo::Result<Vec<StreamValue>> {
        self.get("Streams")
    }

    #[zbus(property)]
    fn recording_streams(&self) -> fdo::Result<Vec<StreamValue>> {
        self.get("RecordingStreams")
    }

    #[zbus(property)]
    fn output_profiles(&self) -> fdo::Result<Vec<(i32, String)>> {
        self.get("OutputProfiles")
    }

    #[zbus(property)]
    fn output_profile(&self) -> fdo::Result<i32> {
        self.get("OutputProfile")
    }

    #[zbus(property)]
    fn input_profiles(&self) -> fdo::Result<Vec<(i32, String)>> {
        self.get("InputProfiles")
    }

    #[zbus(property)]
    fn input_profile(&self) -> fdo::Result<i32> {
        self.get("InputProfile")
    }
}

type StreamValue = (u32, String, String, String, f64, bool, String);

struct PrivacyServed {
    told: Arc<Mutex<Watched>>,
}

impl PrivacyServed {
    fn get<T>(&self, name: &str) -> fdo::Result<T>
    where
        T: TryFrom<Value<'static>>,
        T::Error: Display,
    {
        let watched = self.told.lock().unwrap_or_else(PoisonError::into_inner);
        T::try_from(privacy_value_of(&watched, name))
            .map_err(|error| fdo::Error::Failed(error.to_string()))
    }
}

#[zbus::interface(name = "org.meridian.Privacy")]
impl PrivacyServed {
    #[zbus(property)]
    fn recording(&self) -> fdo::Result<Vec<String>> {
        self.get("Recording")
    }

    #[zbus(property)]
    fn filming(&self) -> fdo::Result<bool> {
        self.get("Filming")
    }

    #[zbus(property)]
    fn sharing_screen(&self) -> fdo::Result<bool> {
        self.get("SharingScreen")
    }
}

#[derive(Default)]
struct Levels {
    watchers: HashMap<String, Task>,
    meters: Option<Meters>,
    tick: Option<Source>,
}

impl Levels {
    fn stop(&mut self) {
        self.meters = None;
        self.tick = None;
    }
}

/// The objects on the bus, and PipeWire behind them.
pub struct Audio {
    _shared: Rc<Shared>,
}

struct Shared {
    connection: Connection,
    outbox: Outbox,
    sound: RefCell<Sound>,
    watched: RefCell<Watched>,
    told_sound: Arc<Mutex<Sound>>,
    told_watched: Arc<Mutex<Watched>>,
    mixer: RefCell<Option<Mixer>>,
    sounds: Sounds,
    levels: RefCell<Levels>,
    context: ContextRc,
    _loop: LoopRc,
    _watch: Source,
}

impl Audio {
    /// Serves the sound on `session`.
    pub async fn serve(session: &Connection) -> zbus::Result<Self> {
        let failed = |error: pipewire::Error| zbus::Error::Failure(error.to_string());
        let pipewire_loop = LoopRc::new(None).map_err(failed)?;
        let context = ContextRc::new(&pipewire_loop, None).map_err(failed)?;
        // PipeWire's loop runs inside the daemon's: its fd wakes the loop,
        // which lets it dispatch what is ready.
        let iterated = pipewire_loop.clone();
        let fd = pipewire_loop.fd().try_clone_to_owned()?;
        let watch = meridian_loop::readable(fd, move || {
            iterated.iterate(Timeout::None);
            true
        })?;
        let shared = Rc::new(Shared {
            connection: session.clone(),
            outbox: Outbox::new(session),
            sound: RefCell::default(),
            watched: RefCell::default(),
            told_sound: Arc::default(),
            told_watched: Arc::default(),
            mixer: RefCell::default(),
            sounds: Sounds::new(),
            levels: RefCell::default(),
            context,
            _loop: pipewire_loop,
            _watch: watch,
        });
        let server = session.object_server();
        server
            .at(
                PATH,
                Served {
                    calls: Calls::serve(Rc::downgrade(&shared)),
                    told: Arc::clone(&shared.told_sound),
                },
            )
            .await?;
        server
            .at(
                PRIVACY_PATH,
                PrivacyServed {
                    told: Arc::clone(&shared.told_watched),
                },
            )
            .await?;
        connect(&shared);
        Ok(Self { _shared: shared })
    }
}

impl Shared {
    fn resolve_theme(
        self: &Rc<Self>,
        lookup: Vec<String>,
        on_ready: impl FnOnce(&Self, &Mixer, Rc<sounds::Clip>) + 'static,
    ) {
        let Some(slot) = self.sounds.begin_decode() else {
            tracing::debug!("too many sounds decoding; dropping {:?}", lookup.first());
            return;
        };
        let bases = sounds::bases();
        let theme = Sounds::theme();
        let cached = self.sounds.cached_mtimes();
        let shared = Rc::downgrade(self);
        meridian_loop::spawn(async move {
            let _slot = slot;
            let Ok(Some(resolved)) = meridian_loop::off_thread(move || {
                sounds::resolve(&bases, &theme, &lookup, &cached)
            })
            .await
            else {
                return;
            };
            let Some(shared) = shared.upgrade() else {
                return;
            };
            let mixer = shared.mixer.borrow();
            let Some(mixer) = mixer.as_ref() else {
                return;
            };
            if let Some(clip) = shared.sounds.take_resolved(resolved) {
                on_ready(&shared, mixer, clip);
            }
        });
    }

    fn play_theme(self: &Rc<Self>, name: String, quiet: bool) {
        if !Sounds::enabled() {
            return;
        }
        {
            let mixer = self.mixer.borrow();
            let Some(mixer) = mixer.as_ref() else {
                return;
            };
            if quiet && (mixer.playing() || self.sounds.busy_but(&name)) {
                return;
            }
        }
        let played = name.clone();
        self.resolve_theme(vec![name], move |shared, mixer, clip| {
            if !Sounds::enabled() {
                return;
            }
            if quiet && (mixer.playing() || shared.sounds.busy_but(&played)) {
                return;
            }
            if quiet {
                shared.sounds.cut(&played);
            }
            shared.sounds.play_clip(mixer.core(), &played, clip);
        });
    }

    fn test_channel(self: &Rc<Self>, channel: &str) {
        let Some(&(_, position)) = POSITIONS.iter().find(|(name, _)| *name == channel) else {
            return;
        };
        let Some(names) = sounds::channel_names(position) else {
            return;
        };
        if self.mixer.borrow().is_none() {
            return;
        }
        let lookup = names.iter().map(|name| (*name).to_owned()).collect();
        let label = names[0];
        self.resolve_theme(lookup, move |shared, mixer, clip| {
            shared
                .sounds
                .play_channel_clip(mixer.core(), label, &clip, position);
        });
    }

    fn play_file(self: &Rc<Self>, file: PathBuf) {
        if !Sounds::enabled() || self.mixer.borrow().is_none() {
            return;
        }
        let Some(slot) = self.sounds.begin_decode() else {
            tracing::debug!("too many sounds decoding; dropping {}", file.display());
            return;
        };
        let shared = Rc::downgrade(self);
        meridian_loop::spawn(async move {
            let _slot = slot;
            let read = file.clone();
            let Ok(Some(clip)) = meridian_loop::off_thread(move || sounds::decode(&read)).await
            else {
                return;
            };
            let Some(shared) = shared.upgrade() else {
                return;
            };
            if let Some(mixer) = shared.mixer.borrow().as_ref() {
                shared.sounds.play_file(mixer.core(), &file, clip);
            }
        });
    }

    fn call(&self, call: Set) {
        let mixer = self.mixer.borrow();
        let Some(mixer) = mixer.as_ref() else {
            return;
        };
        let sound = self.sound.borrow();
        match call {
            Set::Volume(volume) => {
                // Turning it up unmutes it.
                mixer.set_volume(volume.clamp(0.0, MAX_VOLUME), sound.muted && volume <= 0.0);
            }
            Set::Muted(muted) => mixer.set_muted(muted),
            Set::Balance(balance) => mixer.set_balance(balance),
            Set::OutputProfile(index) => mixer.set_output_profile(index),
            Set::InputProfile(index) => mixer.set_input_profile(index),
            Set::InputMuted(muted) => mixer.set_input_muted(muted),
            Set::DefaultOutput(name) => mixer.set_default_output(&name),
            Set::DefaultInput(name) => mixer.set_default_input(&name),
            Set::InputVolume(volume) => mixer.set_input_volume(
                volume.clamp(0.0, MAX_VOLUME),
                sound.input_muted.unwrap_or(false) && volume <= 0.0,
            ),
            Set::StreamVolume(id, volume) => {
                let muted = sound
                    .streams
                    .iter()
                    .chain(&sound.recording_streams)
                    .find(|stream| stream.id == id)
                    .is_some_and(|stream| stream.muted);
                mixer.set_stream_volume(
                    id,
                    Some(volume.clamp(0.0, MAX_VOLUME)),
                    muted && volume <= 0.0,
                );
            }
            Set::StreamMuted(id, muted) => mixer.set_stream_volume(id, None, muted),
            Set::StreamTarget(id, name) => mixer.set_stream_target(id, &name),
        }
    }

    fn watch_levels(self: &Rc<Self>, sender: String) {
        if self.levels.borrow().watchers.contains_key(&sender) {
            return;
        }
        let weak = Rc::downgrade(self);
        let name = sender.clone();
        let watcher = bus::when_gone(&self.connection, sender.clone(), move || {
            if let Some(shared) = weak.upgrade() {
                shared.unwatch_levels(&name);
            }
        });
        self.levels.borrow_mut().watchers.insert(sender, watcher);
        self.start_meters();
    }

    fn unwatch_levels(&self, sender: &str) {
        let mut levels = self.levels.borrow_mut();
        levels.watchers.remove(sender);
        if levels.watchers.is_empty() {
            levels.stop();
        }
    }

    fn start_meters(self: &Rc<Self>) {
        let mut levels = self.levels.borrow_mut();
        if levels.meters.is_some() || levels.watchers.is_empty() {
            return;
        }
        let Some(mixer) = self.mixer.borrow().as_ref().map(Mixer::core).cloned() else {
            return;
        };
        match Meters::new(&mixer) {
            Ok(meters) => levels.meters = Some(meters),
            Err(error) => {
                tracing::warn!("no level meters: {error}");
                return;
            }
        }
        let weak = Rc::downgrade(self);
        levels.tick = Some(meridian_loop::every(LEVELS_EVERY, move || {
            let Some(shared) = weak.upgrade() else {
                return;
            };
            let told = shared.levels.borrow().meters.as_ref().map(Meters::take);
            if let Some(told) = told {
                shared.outbox.signal(PATH, INTERFACE, "Levels", &told);
            }
        }));
    }

    fn apply(&self, sound: Sound, watched: Watched) {
        self.told_sound
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone_from(&sound);
        let before = self.sound.replace(sound);
        self.announce(PATH, INTERFACE, &PROPERTY_NAMES, |name| {
            (
                value_of(&before, name),
                value_of(&self.sound.borrow(), name),
            )
        });
        self.apply_watched(watched);
    }

    fn apply_watched(&self, watched: Watched) {
        self.told_watched
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone_from(&watched);
        let before = self.watched.replace(watched);
        self.announce(PRIVACY_PATH, PRIVACY, &PRIVACY_PROPERTY_NAMES, |name| {
            (
                privacy_value_of(&before, name),
                privacy_value_of(&self.watched.borrow(), name),
            )
        });
    }

    fn announce(
        &self,
        path: &str,
        interface: &str,
        names: &[&'static str],
        values: impl Fn(&'static str) -> (Value<'static>, Value<'static>),
    ) {
        let changed: HashMap<&str, Value<'static>> = names
            .iter()
            .filter_map(|&name| {
                let (before, now) = values(name);
                (now != before).then_some((name, now))
            })
            .collect();
        self.outbox.properties_changed(path, interface, &changed);
    }
}

fn connect(shared: &Rc<Shared>) {
    let changed = Rc::downgrade(shared);
    let lost = Rc::downgrade(shared);
    let mixer = Mixer::connect(
        &shared.context,
        move || {
            if let Some(shared) = changed.upgrade() {
                let told = shared
                    .mixer
                    .borrow()
                    .as_ref()
                    .map(|mixer| (mixer.sound(), mixer.watched()));
                let (sound, watched) = told.unwrap_or_default();
                shared.apply(sound, watched);
            }
        },
        move || {
            if let Some(shared) = lost.upgrade() {
                shared.levels.borrow_mut().stop();
                shared.mixer.replace(None);
                // Gone with PipeWire, as far as anyone watching can tell.
                shared.apply(Sound::default(), Watched::default());
                retry(Rc::downgrade(&shared));
            }
        },
    );
    match mixer {
        Ok(mixer) => {
            shared.mixer.replace(Some(mixer));
            shared.start_meters();
        }
        Err(error) => {
            tracing::debug!("no PipeWire yet: {error}");
            retry(Rc::downgrade(shared));
        }
    }
}

fn retry(shared: Weak<Shared>) {
    meridian_loop::after(RETRY, move || {
        if let Some(shared) = shared.upgrade() {
            connect(&shared);
        }
    })
    .keep();
}

fn value_of(sound: &Sound, name: &str) -> Value<'static> {
    let named = |devices: &[crate::mixer::Output]| {
        devices
            .iter()
            .map(|device| (device.name.clone(), device.description.clone()))
            .collect::<Vec<_>>()
    };
    match name {
        "Available" => sound.default_output.is_some().into(),
        "Volume" => sound.volume.into(),
        "Muted" => sound.muted.into(),
        "Outputs" => named(&sound.outputs).into(),
        "DefaultOutput" => sound.default_output.clone().unwrap_or_default().into(),
        // Centered when there is no left and right to be between.
        "Balance" => sound.balance.unwrap_or(0.0).into(),
        "Channels" => sound.channels.clone().into(),
        "HasInput" => sound.input_muted.is_some().into(),
        "InputMuted" => sound.input_muted.unwrap_or(false).into(),
        "Inputs" => named(&sound.inputs).into(),
        "DefaultInput" => sound.default_input.clone().unwrap_or_default().into(),
        "InputVolume" => sound.input_volume.into(),
        "Streams" => streams_value(&sound.streams),
        "RecordingStreams" => streams_value(&sound.recording_streams),
        "OutputProfiles" => sound.output_profiles.choices.clone().into(),
        // -1 for none.
        "OutputProfile" => sound.output_profiles.current.unwrap_or(-1).into(),
        "InputProfiles" => sound.input_profiles.choices.clone().into(),
        "InputProfile" => sound.input_profiles.current.unwrap_or(-1).into(),
        _ => unreachable!("only {INTERFACE}'s own properties are asked for, not {name}"),
    }
}

fn streams_value(streams: &[Stream]) -> Value<'static> {
    streams
        .iter()
        .map(|stream| -> StreamValue {
            (
                stream.id,
                stream.app.clone(),
                stream.icon.clone(),
                stream.app_id.clone(),
                stream.volume,
                stream.muted,
                stream.target.clone(),
            )
        })
        .collect::<Vec<_>>()
        .into()
}

fn privacy_value_of(watched: &Watched, name: &str) -> Value<'static> {
    match name {
        "Recording" => watched.recording.clone().into(),
        "Filming" => watched.filming.into(),
        "SharingScreen" => watched.sharing_screen.into(),
        _ => unreachable!("only {PRIVACY}'s own properties are asked for, not {name}"),
    }
}
