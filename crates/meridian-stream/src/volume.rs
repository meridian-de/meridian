//! This machine's own volume while a stream plays, which the PC's sink stands
//! for: set from the PC's controls, told to the PC when set here, and as it was
//! again once the stream ends.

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
const PATH: &str = "/org/meridian/Audio";
const AUDIO: &str = "org.meridian.Audio";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const BUS_TIMEOUT_MS: i32 = 2000;
const SAME_VOLUME: f64 = 0.005;
/// How many of the PC's volumes are waited for at most: one the daemon never
/// tells back is not waited for forever.
const AWAITED: usize = 16;

/// Follows the volume for as long as it is kept, and puts it back when dropped.
pub struct Following {
    context: glib::MainContext,
    thread: Option<thread::JoinHandle<()>>,
}

/// Sets the volume from another thread.
#[derive(Clone)]
pub struct Setter(glib::MainContext);

impl Setter {
    /// The PC's controls set the volume to `level`.
    pub fn set(&self, level: Level) {
        self.0.invoke(move || {
            with_followed(|followed| followed.set_from_pc(level));
        });
    }
}

impl Following {
    /// Starts following, telling the PC through `told` from the volume there is
    /// now on. Without the daemon that keeps the volume, nothing is told.
    ///
    /// # Errors
    /// When the thread cannot be started.
    pub fn start(told: Sender<Message>) -> io::Result<Self> {
        let context = glib::MainContext::new();
        let running = context.clone();
        let thread = thread::Builder::new()
            .name("volume".to_owned())
            .spawn(move || {
                let followed = running.with_thread_default(|| follow(&running, told));
                match followed {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => {
                        tracing::warn!("the volume here does not follow the PC's: {error}");
                    }
                    Err(error) => tracing::warn!("the volume cannot be followed: {error}"),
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
    output: String,
    volume: f64,
    muted: bool,
    /// What the PC set that the daemon has not told back yet, oldest first, so
    /// that it is not told to the PC again as set here.
    volumes_awaited: VecDeque<f64>,
    mutes_awaited: VecDeque<bool>,
    was: HashMap<String, (f64, bool)>,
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

fn follow(context: &glib::MainContext, told: Sender<Message>) -> Result<(), glib::Error> {
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)?;
    // Followed from before the volume is read, for a change in between to be
    // heard: it waits for the loop, which runs once the volume is.
    let _changed = bus.subscribe_to_signal(
        Some(DAEMON),
        Some(PROPERTIES),
        Some("PropertiesChanged"),
        Some(PATH),
        Some(AUDIO),
        gio::DBusSignalFlags::NONE,
        |signal| {
            let changed = glib::VariantDict::new(Some(&signal.parameters.child_value(1)));
            with_followed(|followed| followed.changed(&changed));
        },
    );
    let all = bus.call_sync(
        Some(DAEMON),
        PATH,
        PROPERTIES,
        "GetAll",
        Some(&(AUDIO,).to_variant()),
        Some(glib::VariantTy::new("(a{sv})").expect("a type")),
        gio::DBusCallFlags::NONE,
        BUS_TIMEOUT_MS,
        gio::Cancellable::NONE,
    )?;
    let all = glib::VariantDict::new(Some(&all.child_value(0)));
    let looked_up = |name: &str| all.lookup_value(name, None);
    let volume = looked_up("Volume")
        .and_then(|value| value.get::<f64>())
        .unwrap_or(1.0);
    let muted = looked_up("Muted")
        .and_then(|value| value.get::<bool>())
        .unwrap_or(false);
    let output = looked_up("DefaultOutput")
        .and_then(|value| value.get::<String>())
        .unwrap_or_default();
    let main_loop = glib::MainLoop::new(Some(context), false);
    let followed = Followed {
        bus: bus.clone(),
        main_loop: main_loop.clone(),
        told,
        was: HashMap::from([(output.clone(), (volume, muted))]),
        output,
        volume,
        muted,
        volumes_awaited: VecDeque::new(),
        mutes_awaited: VecDeque::new(),
    };
    followed.tell();
    FOLLOWED.set(Some(followed));
    main_loop.run();
    FOLLOWED.take();
    Ok(())
}

impl Followed {
    fn level(&self) -> Level {
        #[expect(clippy::cast_possible_truncation, reason = "a volume")]
        let volume = self.volume as f32;
        Level {
            volume,
            muted: self.muted,
        }
    }

    fn tell(&self) {
        let _ = self.told.send(Message::Volume(self.level()));
    }

    fn changed(&mut self, changed: &glib::VariantDict) {
        let mut set_here = false;
        if let Some(output) = changed
            .lookup_value("DefaultOutput", None)
            .and_then(|value| value.get::<String>())
            && output != self.output
        {
            self.output = output;
            set_here = true;
        }
        if let Some(volume) = changed
            .lookup_value("Volume", None)
            .and_then(|value| value.get::<f64>())
        {
            self.volume = volume;
            set_here |= !came_back(&mut self.volumes_awaited, |awaited| {
                (awaited - volume).abs() < SAME_VOLUME
            });
        }
        if let Some(muted) = changed
            .lookup_value("Muted", None)
            .and_then(|value| value.get::<bool>())
        {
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
            self.tell();
        }
    }

    fn set_from_pc(&mut self, level: Level) {
        let volume = f64::from(level.volume);
        let going_to = self.volumes_awaited.back().copied().unwrap_or(self.volume);
        if (volume - going_to).abs() >= SAME_VOLUME {
            awaiting(&mut self.volumes_awaited, volume);
            self.call("SetVolume", &(volume,).to_variant());
        }
        let going_to = self.mutes_awaited.back().copied().unwrap_or(self.muted);
        if level.muted != going_to {
            awaiting(&mut self.mutes_awaited, level.muted);
            self.call("SetMuted", &(level.muted,).to_variant());
        }
    }

    fn put_back(&mut self) {
        if let Some(&(volume, muted)) = self.was.get(&self.output) {
            self.call("SetVolume", &(volume,).to_variant());
            self.call("SetMuted", &(muted,).to_variant());
        }
        self.main_loop.quit();
    }

    fn call(&self, method: &str, arguments: &glib::Variant) {
        if let Err(error) = self.bus.call_sync(
            Some(DAEMON),
            PATH,
            AUDIO,
            method,
            Some(arguments),
            None,
            gio::DBusCallFlags::NONE,
            BUS_TIMEOUT_MS,
            gio::Cancellable::NONE,
        ) {
            tracing::warn!("the volume here was not set: {error}");
        }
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
    fn volumes_set_from_the_pc_come_back_in_order() {
        let mut awaited = VecDeque::new();
        awaiting(&mut awaited, 0.5);
        awaiting(&mut awaited, 0.55);
        awaiting(&mut awaited, 0.6);
        let near = |heard: f64| move |value: f64| (value - heard).abs() < SAME_VOLUME;
        assert!(came_back(&mut awaited, near(0.551)));
        assert_eq!(awaited, [0.6]);
        assert!(!came_back(&mut awaited, near(0.5)));
        assert!(came_back(&mut awaited, near(0.6)));
        assert!(awaited.is_empty());
    }

    #[test]
    fn a_volume_the_daemon_never_tells_back_is_not_waited_for_forever() {
        let mut awaited = VecDeque::new();
        for step in 0..=AWAITED {
            awaiting(&mut awaited, step);
        }
        assert_eq!(awaited.len(), AWAITED);
        assert_eq!(awaited.front(), Some(&1));
    }
}
