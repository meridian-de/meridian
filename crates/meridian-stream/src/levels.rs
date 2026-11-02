//! This machine's own volume and screen brightness while a stream plays, which
//! the PC's stream sink and stream display stand for: set from the PC's
//! controls, told to the PC when set here, and as they were again once the
//! stream ends.

use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    io,
    sync::mpsc::Sender,
    thread,
};

use gio::prelude::*;

use crate::net::wire::{Level, Message};

const DAEMON: &str = "org.meridian.Daemon";
const AUDIO_PATH: &str = "/org/meridian/Audio";
const AUDIO: &str = "org.meridian.Audio";
const BRIGHTNESS_PATH: &str = "/org/meridian/Brightness";
const BRIGHTNESS: &str = "org.meridian.Brightness";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const BUS_TIMEOUT_MS: i32 = 2000;
const SAME_LEVEL: f64 = 0.005;
/// How many of the PC's levels are waited for at most: one the daemon never
/// tells back is not waited for forever.
const AWAITED: usize = 16;

/// Follows the levels for as long as it is kept, and puts them back when
/// dropped.
pub struct Following {
    context: glib::MainContext,
    thread: Option<thread::JoinHandle<()>>,
}

/// Sets the levels from another thread.
#[derive(Clone)]
pub struct Setter(glib::MainContext);

impl Setter {
    /// The PC's controls set the volume to `level`.
    pub fn set_volume(&self, level: Level) {
        self.0.invoke(move || {
            with_followed(|followed| followed.set_volume(level));
        });
    }

    /// The PC's controls set the screen's brightness to `level`.
    pub fn set_brightness(&self, level: f32) {
        self.0.invoke(move || {
            with_followed(|followed| followed.set_brightness(f64::from(level)));
        });
    }
}

impl Following {
    /// Starts following, telling the PC through `told` from the levels there
    /// are now on. Without the daemon that keeps them, nothing is told.
    ///
    /// # Errors
    /// When the thread cannot be started.
    pub fn start(told: Sender<Message>) -> io::Result<Self> {
        let context = glib::MainContext::new();
        let running = context.clone();
        let thread = thread::Builder::new()
            .name("levels".to_owned())
            .spawn(move || {
                let followed = running.with_thread_default(|| follow(&running, told));
                match followed {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => {
                        tracing::warn!("the levels here do not follow the PC's: {error}");
                    }
                    Err(error) => tracing::warn!("the levels cannot be followed: {error}"),
                }
            })?;
        Ok(Self {
            context,
            thread: Some(thread),
        })
    }

    pub fn setter(&self) -> Setter {
        Setter(self.context.clone())
    }
}

impl Drop for Following {
    fn drop(&mut self) {
        self.context.invoke(|| {
            with_followed(Followed::put_back);
        });
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Followed {
    bus: gio::DBusConnection,
    main_loop: glib::MainLoop,
    told: Sender<Message>,
    audio: Option<Audio>,
    screen: Option<Screen>,
}

struct Audio {
    output: String,
    volume: f64,
    muted: bool,
    /// What the PC set that the daemon has not told back yet, oldest first, so
    /// that it is not told to the PC again as set here.
    volumes_awaited: VecDeque<f64>,
    mutes_awaited: VecDeque<bool>,
    was: HashMap<String, (f64, bool)>,
}

#[derive(Default)]
struct Screen {
    brightness: Option<f64>,
    awaited: VecDeque<f64>,
    was: Option<f64>,
}

thread_local! {
    static FOLLOWED: RefCell<Option<Followed>> = const { RefCell::new(None) };
}

fn with_followed(act: impl FnOnce(&mut Followed)) {
    FOLLOWED.with_borrow_mut(|followed| {
        if let Some(followed) = followed {
            act(followed);
        }
    });
}

fn changes_of(
    bus: &gio::DBusConnection,
    path: &str,
    interface: &str,
    heard: impl Fn(&mut Followed, &glib::VariantDict) + 'static,
) -> gio::SignalSubscription {
    bus.subscribe_to_signal(
        Some(DAEMON),
        Some(PROPERTIES),
        Some("PropertiesChanged"),
        Some(path),
        Some(interface),
        gio::DBusSignalFlags::NONE,
        move |signal| {
            let changed = glib::VariantDict::new(Some(&signal.parameters.child_value(1)));
            with_followed(|followed| heard(followed, &changed));
        },
    )
}

fn all_of(bus: &gio::DBusConnection, path: &str, interface: &str) -> Option<glib::VariantDict> {
    let all = bus.call_sync(
        Some(DAEMON),
        path,
        PROPERTIES,
        "GetAll",
        Some(&(interface,).to_variant()),
        Some(glib::VariantTy::new("(a{sv})").expect("a type")),
        gio::DBusCallFlags::NONE,
        BUS_TIMEOUT_MS,
        gio::Cancellable::NONE,
    );
    match all {
        Ok(all) => Some(glib::VariantDict::new(Some(&all.child_value(0)))),
        Err(error) => {
            tracing::warn!("{interface} is not followed: {error}");
            None
        }
    }
}

fn follow(context: &glib::MainContext, told: Sender<Message>) -> Result<(), glib::Error> {
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)?;
    // Followed from before the levels are read, for a change in between to be
    // heard: it waits for the loop, which runs once they are.
    let _volume = changes_of(&bus, AUDIO_PATH, AUDIO, Followed::volume_changed);
    let _brightness = changes_of(
        &bus,
        BRIGHTNESS_PATH,
        BRIGHTNESS,
        Followed::brightness_changed,
    );
    let audio = all_of(&bus, AUDIO_PATH, AUDIO).map(|all| {
        let volume = all.lookup::<f64>("Volume").ok().flatten().unwrap_or(1.0);
        let muted = all.lookup::<bool>("Muted").ok().flatten().unwrap_or(false);
        let output = all
            .lookup::<String>("DefaultOutput")
            .ok()
            .flatten()
            .unwrap_or_default();
        Audio {
            was: HashMap::from([(output.clone(), (volume, muted))]),
            output,
            volume,
            muted,
            volumes_awaited: VecDeque::new(),
            mutes_awaited: VecDeque::new(),
        }
    });
    let screen = all_of(&bus, BRIGHTNESS_PATH, BRIGHTNESS).map(|all| {
        let available = all.lookup::<bool>("Available").ok().flatten() == Some(true);
        let brightness = available
            .then(|| all.lookup::<f64>("Brightness").ok().flatten())
            .flatten();
        Screen {
            brightness,
            awaited: VecDeque::new(),
            was: brightness,
        }
    });
    let main_loop = glib::MainLoop::new(Some(context), false);
    let followed = Followed {
        bus,
        main_loop: main_loop.clone(),
        told,
        audio,
        screen,
    };
    followed.tell_volume();
    followed.tell_brightness();
    FOLLOWED.set(Some(followed));
    main_loop.run();
    FOLLOWED.take();
    Ok(())
}

impl Followed {
    fn tell_volume(&self) {
        if let Some(audio) = &self.audio {
            #[expect(clippy::cast_possible_truncation, reason = "a volume")]
            let volume = audio.volume as f32;
            let _ = self.told.send(Message::Volume(Level {
                volume,
                muted: audio.muted,
            }));
        }
    }

    fn tell_brightness(&self) {
        if let Some(brightness) = self.screen.as_ref().and_then(|screen| screen.brightness) {
            #[expect(clippy::cast_possible_truncation, reason = "a brightness")]
            let _ = self.told.send(Message::Brightness(brightness as f32));
        }
    }

    fn volume_changed(&mut self, changed: &glib::VariantDict) {
        if self
            .audio
            .as_mut()
            .is_some_and(|audio| audio.changed(changed))
        {
            self.tell_volume();
        }
    }

    fn brightness_changed(&mut self, changed: &glib::VariantDict) {
        if self.screen.get_or_insert_default().changed(changed) {
            self.tell_brightness();
        }
    }

    fn set_volume(&mut self, level: Level) {
        let Some(audio) = &mut self.audio else {
            return;
        };
        let volume = f64::from(level.volume);
        let mut calls = Vec::new();
        let going_to = audio
            .volumes_awaited
            .back()
            .copied()
            .unwrap_or(audio.volume);
        if (volume - going_to).abs() >= SAME_LEVEL {
            awaiting(&mut audio.volumes_awaited, volume);
            calls.push(("SetVolume", (volume,).to_variant()));
        }
        let going_to = audio.mutes_awaited.back().copied().unwrap_or(audio.muted);
        if level.muted != going_to {
            awaiting(&mut audio.mutes_awaited, level.muted);
            calls.push(("SetMuted", (level.muted,).to_variant()));
        }
        for (method, arguments) in calls {
            self.call(AUDIO_PATH, AUDIO, method, &arguments);
        }
    }

    fn set_brightness(&mut self, level: f64) {
        let Some(screen) = &mut self.screen else {
            return;
        };
        let Some(brightness) = screen.brightness else {
            return;
        };
        let going_to = screen.awaited.back().copied().unwrap_or(brightness);
        if (level - going_to).abs() >= SAME_LEVEL {
            awaiting(&mut screen.awaited, level);
            self.call(
                BRIGHTNESS_PATH,
                BRIGHTNESS,
                "SetBrightness",
                &(level,).to_variant(),
            );
        }
    }

    fn put_back(&mut self) {
        let volume = self
            .audio
            .as_ref()
            .and_then(|audio| audio.was.get(&audio.output).copied());
        if let Some((volume, muted)) = volume {
            self.call(AUDIO_PATH, AUDIO, "SetVolume", &(volume,).to_variant());
            self.call(AUDIO_PATH, AUDIO, "SetMuted", &(muted,).to_variant());
        }
        if let Some(brightness) = self.screen.as_ref().and_then(|screen| screen.was) {
            self.call(
                BRIGHTNESS_PATH,
                BRIGHTNESS,
                "SetBrightness",
                &(brightness,).to_variant(),
            );
        }
        self.main_loop.quit();
    }

    fn call(&self, path: &str, interface: &str, method: &str, arguments: &glib::Variant) {
        if let Err(error) = self.bus.call_sync(
            Some(DAEMON),
            path,
            interface,
            method,
            Some(arguments),
            None,
            gio::DBusCallFlags::NONE,
            BUS_TIMEOUT_MS,
            gio::Cancellable::NONE,
        ) {
            tracing::warn!("{method} was not done here: {error}");
        }
    }
}

impl Audio {
    fn changed(&mut self, changed: &glib::VariantDict) -> bool {
        let mut set_here = false;
        if let Some(output) = changed.lookup::<String>("DefaultOutput").ok().flatten()
            && output != self.output
        {
            self.output = output;
            set_here = true;
        }
        if let Some(volume) = changed.lookup::<f64>("Volume").ok().flatten() {
            self.volume = volume;
            set_here |= !came_back(&mut self.volumes_awaited, |awaited| {
                (awaited - volume).abs() < SAME_LEVEL
            });
        }
        if let Some(muted) = changed.lookup::<bool>("Muted").ok().flatten() {
            self.muted = muted;
            set_here |= !came_back(&mut self.mutes_awaited, |awaited| awaited == muted);
        }
        // The daemon tells the output and its volume together.
        if !self.was.contains_key(&self.output) {
            self.was
                .insert(self.output.clone(), (self.volume, self.muted));
        }
        if set_here {
            self.volumes_awaited.clear();
            self.mutes_awaited.clear();
        }
        set_here
    }
}

impl Screen {
    fn changed(&mut self, changed: &glib::VariantDict) -> bool {
        if changed.lookup::<bool>("Available").ok().flatten() == Some(false) {
            self.brightness = None;
            return false;
        }
        let Some(brightness) = changed.lookup::<f64>("Brightness").ok().flatten() else {
            return false;
        };
        self.brightness = Some(brightness);
        self.was.get_or_insert(brightness);
        let set_here = !came_back(&mut self.awaited, |awaited| {
            (awaited - brightness).abs() < SAME_LEVEL
        });
        if set_here {
            self.awaited.clear();
        }
        set_here
    }
}

fn came_back<T: Copy>(awaited: &mut VecDeque<T>, matches: impl Fn(T) -> bool) -> bool {
    let Some(at) = awaited.iter().position(|&value| matches(value)) else {
        return false;
    };
    awaited.drain(..=at);
    true
}

fn awaiting<T>(awaited: &mut VecDeque<T>, value: T) {
    if awaited.len() == AWAITED {
        awaited.pop_front();
    }
    awaited.push_back(value);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_set_from_the_pc_come_back_in_order() {
        let mut awaited = VecDeque::new();
        awaiting(&mut awaited, 0.5);
        awaiting(&mut awaited, 0.55);
        awaiting(&mut awaited, 0.6);
        let near = |heard: f64| move |value: f64| (value - heard).abs() < SAME_LEVEL;
        assert!(came_back(&mut awaited, near(0.551)));
        assert_eq!(awaited, [0.6]);
        assert!(!came_back(&mut awaited, near(0.5)));
        assert!(came_back(&mut awaited, near(0.6)));
        assert!(awaited.is_empty());
    }

    #[test]
    fn a_level_the_daemon_never_tells_back_is_not_waited_for_forever() {
        let mut awaited = VecDeque::new();
        for step in 0..=AWAITED {
            awaiting(&mut awaited, step);
        }
        assert_eq!(awaited.len(), AWAITED);
        assert_eq!(awaited.front(), Some(&1));
    }
}
