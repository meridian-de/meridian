//! org.meridian.Audio: the sound outputs, the default one's volume and
//! whether the default input is muted, for the top bar and the volume keys.
//! org.meridian.Privacy: which apps record sound, and whether a camera films
//! or the screen is shared, for the top bar to show. What changes is
//! announced by `PropertiesChanged`.

use std::{
    cell::RefCell,
    os::fd::AsRawFd,
    rc::{Rc, Weak},
};

use gio::{DBusConnection, RegistrationId, prelude::*};
use glib::{ControlFlow, IOCondition, SourceId, Variant, VariantDict};
use pipewire::{context::ContextRc, loop_::LoopRc, loop_::Timeout};

use crate::{
    LOG_DOMAIN, bus,
    mixer::{Mixer, Sound, Watched},
};

const PATH: &str = "/org/meridian/Audio";
const INTERFACE: &str = "org.meridian.Audio";
const INTROSPECTION: &str = r#"
<node>
  <interface name="org.meridian.Audio">
    <method name="SetVolume"><arg name="volume" type="d" direction="in"/></method>
    <method name="SetMuted"><arg name="muted" type="b" direction="in"/></method>
    <method name="SetDefaultOutput"><arg name="name" type="s" direction="in"/></method>
    <method name="SetInputMuted"><arg name="muted" type="b" direction="in"/></method>
    <property name="Available" type="b" access="read"/>
    <property name="Volume" type="d" access="read"/>
    <property name="Muted" type="b" access="read"/>
    <property name="Outputs" type="a(ss)" access="read"/>
    <property name="DefaultOutput" type="s" access="read"/>
    <property name="HasInput" type="b" access="read"/>
    <property name="InputMuted" type="b" access="read"/>
  </interface>
</node>
"#;
const PROPERTY_NAMES: [&str; 7] = [
    "Available",
    "Volume",
    "Muted",
    "Outputs",
    "DefaultOutput",
    "HasInput",
    "InputMuted",
];
const PRIVACY_PATH: &str = "/org/meridian/Privacy";
const PRIVACY: &str = "org.meridian.Privacy";
const PRIVACY_INTROSPECTION: &str = r#"
<node>
  <interface name="org.meridian.Privacy">
    <property name="Recording" type="as" access="read"/>
    <property name="Filming" type="b" access="read"/>
    <property name="SharingScreen" type="b" access="read"/>
  </interface>
</node>
"#;
const PRIVACY_PROPERTY_NAMES: [&str; 3] = ["Recording", "Filming", "SharingScreen"];
const MAX_VOLUME: f64 = 1.5;
/// How long to wait before trying PipeWire again.
const RETRY_SECONDS: u32 = 2;

enum Set {
    Volume(f64),
    Muted(bool),
    DefaultOutput(String),
    InputMuted(bool),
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
            "SetInputMuted" => parameters.get().map(|(muted,)| Self::InputMuted(muted)),
            _ => None,
        };
        call.ok_or_else(|| bus::invalid_call(method, &parameters))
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
    mixer: RefCell<Option<Mixer>>,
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
            mixer: RefCell::default(),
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
            .invoke_and_return(move |_, _, call| {
                if let Some(shared) = called.upgrade() {
                    shared.call(call);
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
        Ok(Self { _shared: shared })
    }
}

impl Shared {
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
            Set::Muted(muted) => mixer.set_volume(sound.volume, muted),
            Set::InputMuted(muted) => mixer.set_input_muted(muted),
            Set::DefaultOutput(name) => mixer.set_default_output(&name),
        }
    }

    fn apply(&self, sound: Sound, watched: Watched) {
        let before = self.sound.replace(sound);
        self.announce(PATH, INTERFACE, &PROPERTY_NAMES, |name| {
            (
                value_of(&before, name),
                value_of(&self.sound.borrow(), name),
            )
        });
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
        }
        Err(error) => {
            glib::g_debug!(LOG_DOMAIN, "no PipeWire yet: {error}");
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
        "HasInput" => sound.input_muted.is_some().to_variant(),
        "InputMuted" => sound.input_muted.unwrap_or(false).to_variant(),
        _ => unreachable!("gio only asks for {INTERFACE}'s own properties, not {name}"),
    }
}

fn privacy_value_of(watched: &Watched, name: &str) -> Variant {
    match name {
        "Recording" => watched.recording.to_variant(),
        "Filming" => watched.filming.to_variant(),
        "SharingScreen" => watched.sharing_screen.to_variant(),
        _ => unreachable!("gio only asks for {PRIVACY}'s own properties, not {name}"),
    }
}
