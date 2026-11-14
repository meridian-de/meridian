//! org.meridian.Audio: the sound outputs and inputs, the default ones'
//! volumes, and the apps playing sound with theirs, for the top bar, the
//! volume keys and Settings; and the desktop's sounds, played as asked.
//! How loud both are, told in `Levels` every moment to those who asked.
//! org.meridian.Privacy: which apps record sound, whether a phone call takes
//! the microphone, and whether a camera films or the screen is shared, for
//! the top bar to show. What changes is announced by `PropertiesChanged`.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    os::fd::AsRawFd,
    path::PathBuf,
    rc::{Rc, Weak},
    time::Duration,
};

use gio::{BusNameWatcherFlags, DBusConnection, RegistrationId, prelude::*};
use glib::{ControlFlow, IOCondition, SourceId, Variant, VariantDict};
use pipewire::{context::ContextRc, loop_::LoopRc, loop_::Timeout};

use crate::{
    bus,
    levels::Meters,
    mixer::{Mixer, POSITIONS, Sound, Stream, Watched},
    sounds::{self, Sounds},
};

const PATH: &str = "/org/meridian/Audio";
const INTERFACE: &str = "org.meridian.Audio";
const INTROSPECTION: &str = r#"
<node>
  <interface name="org.meridian.Audio">
    <method name="SetVolume"><arg name="volume" type="d" direction="in"/></method>
    <method name="SetMuted"><arg name="muted" type="b" direction="in"/></method>
    <method name="SetDefaultOutput"><arg name="name" type="s" direction="in"/></method>
    <method name="SetBalance"><arg name="balance" type="d" direction="in"/></method>
    <method name="SetOutputProfile"><arg name="index" type="i" direction="in"/></method>
    <method name="SetInputProfile"><arg name="index" type="i" direction="in"/></method>
    <method name="SetInputMuted"><arg name="muted" type="b" direction="in"/></method>
    <method name="SetDefaultInput"><arg name="name" type="s" direction="in"/></method>
    <method name="SetInputVolume"><arg name="volume" type="d" direction="in"/></method>
    <method name="SetStreamVolume">
      <arg name="id" type="u" direction="in"/><arg name="volume" type="d" direction="in"/>
    </method>
    <method name="SetStreamMuted">
      <arg name="id" type="u" direction="in"/><arg name="muted" type="b" direction="in"/>
    </method>
    <method name="SetStreamTarget">
      <arg name="id" type="u" direction="in"/><arg name="name" type="s" direction="in"/>
    </method>
    <method name="Play"><arg name="name" type="s" direction="in"/></method>
    <method name="PlayIfQuiet"><arg name="name" type="s" direction="in"/></method>
    <method name="PlayFile"><arg name="path" type="s" direction="in"/></method>
    <method name="Ring"><arg name="name" type="s" direction="in"/></method>
    <method name="StopRinging"/>
    <method name="TestChannel"><arg name="channel" type="s" direction="in"/></method>
    <method name="WatchLevels"/>
    <method name="UnwatchLevels"/>
    <signal name="Levels">
      <arg name="output" type="d"/><arg name="input" type="d"/>
    </signal>
    <property name="Available" type="b" access="read"/>
    <property name="Volume" type="d" access="read"/>
    <property name="Muted" type="b" access="read"/>
    <property name="Outputs" type="a(ss)" access="read"/>
    <property name="DefaultOutput" type="s" access="read"/>
    <property name="Balance" type="d" access="read"/>
    <property name="Channels" type="as" access="read"/>
    <property name="HasInput" type="b" access="read"/>
    <property name="InputMuted" type="b" access="read"/>
    <property name="Inputs" type="a(ss)" access="read"/>
    <property name="DefaultInput" type="s" access="read"/>
    <property name="InputVolume" type="d" access="read"/>
    <property name="Streams" type="a(usssdbs)" access="read"/>
    <property name="RecordingStreams" type="a(usssdbs)" access="read"/>
    <property name="OutputProfiles" type="a(is)" access="read"/>
    <property name="OutputProfile" type="i" access="read"/>
    <property name="InputProfiles" type="a(is)" access="read"/>
    <property name="InputProfile" type="i" access="read"/>
  </interface>
</node>
"#;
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
const PRIVACY_INTROSPECTION: &str = r#"
<node>
  <interface name="org.meridian.Privacy">
    <property name="Recording" type="as" access="read"/>
    <property name="Calling" type="b" access="read"/>
    <property name="Filming" type="b" access="read"/>
    <property name="SharingScreen" type="b" access="read"/>
  </interface>
</node>
"#;
const PRIVACY_PROPERTY_NAMES: [&str; 4] = ["Recording", "Calling", "Filming", "SharingScreen"];
const MAX_VOLUME: f64 = 1.5;
const LEVELS_EVERY: Duration = Duration::from_millis(50);
/// How long to wait before trying PipeWire again.
const RETRY_SECONDS: u32 = 2;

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
    Play(String),
    /// A sound of the theme, unless something else plays, an app's or
    /// another of the desktop's; the same sound still playing gives way to
    /// it, so that each volume step is heard.
    PlayIfQuiet(String),
    PlayFile(PathBuf),
    Ring(String),
    StopRinging,
    TestChannel(String),
    WatchLevels,
    UnwatchLevels,
}

impl DBusMethodCall for Set {
    fn parse_call(
        _path: &str,
        _interface: Option<&str>,
        method: &str,
        parameters: Variant,
    ) -> Result<Self, glib::Error> {
        let call = match method {
            "SetVolume" => parameters.get().map(|(volume,)| Self::Volume(volume)),
            "SetMuted" => parameters.get().map(|(muted,)| Self::Muted(muted)),
            "SetDefaultOutput" => parameters.get().map(|(name,)| Self::DefaultOutput(name)),
            "SetBalance" => parameters.get().map(|(balance,)| Self::Balance(balance)),
            "SetOutputProfile" => parameters.get().map(|(index,)| Self::OutputProfile(index)),
            "SetInputProfile" => parameters.get().map(|(index,)| Self::InputProfile(index)),
            "SetInputMuted" => parameters.get().map(|(muted,)| Self::InputMuted(muted)),
            "SetDefaultInput" => parameters.get().map(|(name,)| Self::DefaultInput(name)),
            "SetInputVolume" => parameters.get().map(|(volume,)| Self::InputVolume(volume)),
            "SetStreamVolume" => parameters
                .get()
                .map(|(id, volume)| Self::StreamVolume(id, volume)),
            "SetStreamMuted" => parameters
                .get()
                .map(|(id, muted)| Self::StreamMuted(id, muted)),
            "SetStreamTarget" => parameters
                .get()
                .map(|(id, name)| Self::StreamTarget(id, name)),
            "Play" => parameters.get().map(|(name,)| Self::Play(name)),
            "PlayIfQuiet" => parameters.get().map(|(name,)| Self::PlayIfQuiet(name)),
            "PlayFile" => parameters
                .get::<(String,)>()
                .map(|(path,)| Self::PlayFile(path.into())),
            "Ring" => parameters.get().map(|(name,)| Self::Ring(name)),
            "StopRinging" => Some(Self::StopRinging),
            "TestChannel" => parameters
                .get()
                .map(|(channel,)| Self::TestChannel(channel)),
            "WatchLevels" => Some(Self::WatchLevels),
            "UnwatchLevels" => Some(Self::UnwatchLevels),
            _ => None,
        };
        call.ok_or_else(|| bus::invalid_call(method, &parameters))
    }
}

#[derive(Default)]
struct Levels {
    watchers: HashMap<String, Box<dyn FnOnce()>>,
    meters: Option<Meters>,
    tick: Option<SourceId>,
}

impl Levels {
    fn stop(&mut self) {
        self.meters = None;
        if let Some(tick) = self.tick.take() {
            tick.remove();
        }
    }
}

/// The object on the bus, and PipeWire behind it.
pub struct Audio {
    _shared: Rc<Shared>,
}

struct Shared {
    connection: DBusConnection,
    registrations: RefCell<Vec<RegistrationId>>,
    sound: RefCell<Sound>,
    watched: RefCell<Watched>,
    calling: Cell<bool>,
    calls: RefCell<Option<Rc<meridian_modem::CallWatch>>>,
    mixer: RefCell<Option<Mixer>>,
    sounds: Sounds,
    levels: RefCell<Levels>,
    ringer: Cell<Option<Box<dyn FnOnce()>>>,
    context: ContextRc,
    _loop: LoopRc,
    watch: RefCell<Option<SourceId>>,
}

impl Audio {
    pub fn new(connection: &DBusConnection) -> Result<Self, glib::Error> {
        let pipewire_loop = LoopRc::new(None).map_err(bus::failed)?;
        let context = ContextRc::new(&pipewire_loop, None).map_err(bus::failed)?;
        // PipeWire's loop runs inside GLib's: its fd wakes GLib, which lets
        // it dispatch what is ready.
        let iterated = pipewire_loop.clone();
        let watch = glib_unix::unix_fd_add_local(
            pipewire_loop.fd().as_raw_fd(),
            IOCondition::IN,
            move |_, _| {
                iterated.iterate(Timeout::None);
                ControlFlow::Continue
            },
        );
        let shared = Rc::new(Shared {
            connection: connection.clone(),
            registrations: RefCell::default(),
            sound: RefCell::default(),
            watched: RefCell::default(),
            calling: Cell::new(false),
            calls: RefCell::default(),
            mixer: RefCell::default(),
            sounds: Sounds::new(),
            levels: RefCell::default(),
            ringer: Cell::new(None),
            context,
            _loop: pipewire_loop,
            watch: RefCell::new(Some(watch)),
        });
        let interface = bus::interface(INTROSPECTION, INTERFACE)?;
        let called = Rc::downgrade(&shared);
        let asked = Rc::downgrade(&shared);
        let registration = connection
            .register_object(PATH, &interface)
            .typed_method_call::<Set>()
            .invoke_and_return(move |_, sender, call| {
                if let Some(shared) = called.upgrade() {
                    match (call, sender) {
                        (Set::WatchLevels, Some(sender)) => shared.watch_levels(sender),
                        (Set::UnwatchLevels, Some(sender)) => shared.unwatch_levels(sender),
                        (Set::PlayFile(path), _) => shared.play_file(path),
                        (Set::Ring(name), Some(sender)) => shared.ring(&name, sender),
                        (Set::StopRinging, _) => shared.stop_ringing(),
                        (call, _) => shared.call(call),
                    }
                }
                Ok(None)
            })
            .property(move |_, _, _, _, name| {
                asked.upgrade().map_or_else(
                    || false.to_variant(),
                    |shared| value_of(&shared.sound.borrow(), name),
                )
            })
            .build()?;
        shared.registrations.borrow_mut().push(registration);
        let interface = bus::interface(PRIVACY_INTROSPECTION, PRIVACY)?;
        let asked = Rc::downgrade(&shared);
        let registration = connection
            .register_object(PRIVACY_PATH, &interface)
            .property(move |_, _, _, _, name| {
                asked.upgrade().map_or_else(
                    || false.to_variant(),
                    |shared| privacy_value_of(&shared.watched.borrow(), name),
                )
            })
            .build()?;
        shared.registrations.borrow_mut().push(registration);
        connect(&shared);
        follow_calls(&shared);
        Ok(Self { _shared: shared })
    }
}

fn follow_calls(shared: &Rc<Shared>) {
    let weak = Rc::downgrade(shared);
    glib::spawn_future_local(async move {
        let system = match gio::bus_get_future(gio::BusType::System).await {
            Ok(system) => system,
            Err(error) => {
                tracing::info!("no phone calls followed: {error}");
                return;
            }
        };
        let Some(shared) = weak.upgrade() else {
            return;
        };
        let told = Rc::downgrade(&shared);
        let calls = meridian_modem::CallWatch::start(&system, move |calling| {
            if let Some(shared) = told.upgrade() {
                shared.calling.set(calling);
                let watched = shared.watched.borrow().clone();
                shared.apply_watched(watched);
            }
        });
        shared.calls.replace(Some(calls));
    });
}

impl Shared {
    fn play_file(self: &Rc<Self>, file: PathBuf) {
        if !self.sounds.enabled() {
            return;
        }
        let shared = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let read = file.clone();
            let Ok(Some(clip)) = gio::spawn_blocking(move || sounds::decode(&read)).await else {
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
            Set::Play(name) => self.sounds.play(mixer.core(), &name),
            Set::PlayIfQuiet(name) => {
                if !mixer.playing() && !self.sounds.busy_but(&name) {
                    self.sounds.replay(mixer.core(), &name);
                }
            }
            Set::PlayFile(_)
            | Set::Ring(_)
            | Set::StopRinging
            | Set::WatchLevels
            | Set::UnwatchLevels => {}
            Set::TestChannel(channel) => {
                if let Some(&(_, position)) = POSITIONS.iter().find(|(name, _)| *name == channel) {
                    self.sounds.play_on(mixer.core(), position);
                }
            }
        }
    }

    fn ring(self: &Rc<Self>, name: &str, sender: &str) {
        let Some(core) = self.mixer.borrow().as_ref().map(Mixer::core).cloned() else {
            tracing::warn!("no sound server to ring {name} on");
            return;
        };
        self.sounds.ring(&core, name);
        let weak = Rc::downgrade(self);
        let watcher = gio::bus_watch_name_on_connection(
            &self.connection,
            sender,
            BusNameWatcherFlags::NONE,
            |_, _, _| {},
            move |_, _| {
                if let Some(shared) = weak.upgrade() {
                    shared.stop_ringing();
                }
            },
        );
        let unwatch: Box<dyn FnOnce()> = Box::new(move || gio::bus_unwatch_name(watcher));
        if let Some(before) = self.ringer.replace(Some(unwatch)) {
            before();
        }
    }

    fn stop_ringing(&self) {
        if let Some(unwatch) = self.ringer.take() {
            unwatch();
        }
        self.sounds.stop_ringing();
    }

    fn watch_levels(self: &Rc<Self>, sender: &str) {
        if self.levels.borrow().watchers.contains_key(sender) {
            return;
        }
        let weak = Rc::downgrade(self);
        let watcher = gio::bus_watch_name_on_connection(
            &self.connection,
            sender,
            BusNameWatcherFlags::NONE,
            |_, _, _| {},
            move |_, name| {
                if let Some(shared) = weak.upgrade() {
                    shared.unwatch_levels(name);
                }
            },
        );
        self.levels.borrow_mut().watchers.insert(
            sender.to_owned(),
            Box::new(move || gio::bus_unwatch_name(watcher)),
        );
        self.start_meters();
    }

    fn unwatch_levels(&self, sender: &str) {
        let mut levels = self.levels.borrow_mut();
        if let Some(unwatch) = levels.watchers.remove(sender) {
            unwatch();
        }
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
        levels.tick = Some(glib::timeout_add_local(LEVELS_EVERY, move || {
            let Some(shared) = weak.upgrade() else {
                return ControlFlow::Break;
            };
            let told = shared.levels.borrow().meters.as_ref().map(Meters::take);
            if let Some(told) = told
                && let Err(error) = shared.connection.emit_signal(
                    None,
                    PATH,
                    INTERFACE,
                    "Levels",
                    Some(&told.to_variant()),
                )
            {
                tracing::warn!("could not tell the levels: {error}");
            }
            ControlFlow::Continue
        }));
    }

    fn apply(&self, sound: Sound, watched: Watched) {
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
        let watched = Watched {
            calling: self.calling.get(),
            ..watched
        };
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
        names: &[&str],
        values: impl Fn(&str) -> (Variant, Variant),
    ) {
        let changed = VariantDict::new(None);
        for &name in names {
            let (before, now) = values(name);
            if now != before {
                changed.insert_value(name, &now);
            }
        }
        let changed = changed.end();
        if changed.n_children() == 0 {
            return;
        }
        bus::announce(&self.connection, path, interface, changed);
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        let mut levels = self.levels.borrow_mut();
        levels.stop();
        for (_, unwatch) in levels.watchers.drain() {
            unwatch();
        }
        if let Some(watch) = self.watch.take() {
            watch.remove();
        }
        for registration in self.registrations.take() {
            let _ = self.connection.unregister_object(registration);
        }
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
    glib::timeout_add_seconds_local_once(RETRY_SECONDS, move || {
        if let Some(shared) = shared.upgrade() {
            connect(&shared);
        }
    });
}

fn value_of(sound: &Sound, name: &str) -> Variant {
    match name {
        "Available" => sound.default_output.is_some().to_variant(),
        "Volume" => sound.volume.to_variant(),
        "Muted" => sound.muted.to_variant(),
        "Outputs" => sound
            .outputs
            .iter()
            .map(|output| (output.name.as_str(), output.description.as_str()))
            .collect::<Vec<_>>()
            .to_variant(),
        "DefaultOutput" => sound.default_output.as_deref().unwrap_or("").to_variant(),
        // Centered when there is no left and right to be between.
        "Balance" => sound.balance.unwrap_or(0.0).to_variant(),
        "Channels" => sound.channels.to_variant(),
        "HasInput" => sound.input_muted.is_some().to_variant(),
        "InputMuted" => sound.input_muted.unwrap_or(false).to_variant(),
        "Inputs" => sound
            .inputs
            .iter()
            .map(|input| (input.name.as_str(), input.description.as_str()))
            .collect::<Vec<_>>()
            .to_variant(),
        "DefaultInput" => sound.default_input.as_deref().unwrap_or("").to_variant(),
        "InputVolume" => sound.input_volume.to_variant(),
        "Streams" => streams_value(&sound.streams),
        "RecordingStreams" => streams_value(&sound.recording_streams),
        "OutputProfiles" => sound.output_profiles.choices.to_variant(),
        // -1 for none.
        "OutputProfile" => sound.output_profiles.current.unwrap_or(-1).to_variant(),
        "InputProfiles" => sound.input_profiles.choices.to_variant(),
        "InputProfile" => sound.input_profiles.current.unwrap_or(-1).to_variant(),
        _ => unreachable!("gio only asks for {INTERFACE}'s own properties, not {name}"),
    }
}

fn streams_value(streams: &[Stream]) -> Variant {
    streams
        .iter()
        .map(|stream| {
            (
                stream.id,
                stream.app.as_str(),
                stream.icon.as_str(),
                stream.app_id.as_str(),
                stream.volume,
                stream.muted,
                stream.target.as_str(),
            )
        })
        .collect::<Vec<_>>()
        .to_variant()
}

fn privacy_value_of(watched: &Watched, name: &str) -> Variant {
    match name {
        "Recording" => watched.recording.to_variant(),
        "Calling" => watched.calling.to_variant(),
        "Filming" => watched.filming.to_variant(),
        "SharingScreen" => watched.sharing_screen.to_variant(),
        _ => unreachable!("gio only asks for {PRIVACY}'s own properties, not {name}"),
    }
}
