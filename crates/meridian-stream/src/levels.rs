//! This machine's own volume and screen brightness while a stream plays, which
//! the PC's stream sink and stream display stand for: set from the PC's
//! controls, told to the PC when set here, and as they were again once the
//! stream ends.

use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    io,
    rc::Rc,
    thread,
    time::Duration,
};

use futures_util::{Stream, StreamExt};
use meridian_loop::{Loop, Task};
use zbus::{
    Connection,
    zvariant::{OwnedValue, Value},
};

use crate::{
    connect::ToPc,
    net::wire::{Level, Message},
};

const DAEMON: &str = "org.meridian.Daemon";
const AUDIO_PATH: &str = "/org/meridian/Audio";
const AUDIO: &str = "org.meridian.Audio";
const BRIGHTNESS_PATH: &str = "/org/meridian/Brightness";
const BRIGHTNESS: &str = "org.meridian.Brightness";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const BUS_TIMEOUT: Duration = Duration::from_secs(2);
const SAME_LEVEL: f64 = 0.005;
/// How many of the PC's levels are waited for at most: one the daemon never
/// tells back is not waited for forever.
const AWAITED: usize = 16;

/// Follows the levels for as long as it is kept, and puts them back when
/// dropped.
pub struct Following {
    asked: async_channel::Sender<Asked>,
    thread: Option<thread::JoinHandle<()>>,
}

/// Sets the levels from another thread.
#[derive(Clone)]
pub struct Setter(async_channel::Sender<Asked>);

enum Asked {
    Volume(Level),
    Brightness(f32),
    Resend,
}

impl Setter {
    /// The PC's controls set the volume to `level`.
    pub fn set_volume(&self, level: Level) {
        // Only once the levels are no longer followed.
        let _ = self.0.try_send(Asked::Volume(level));
    }

    /// The PC's controls set the screen's brightness to `level`.
    pub fn set_brightness(&self, level: f32) {
        let _ = self.0.try_send(Asked::Brightness(level));
    }

    /// Tells the PC the current volume and brightness again after a reconnect.
    pub fn resend(&self) {
        let _ = self.0.try_send(Asked::Resend);
    }
}

impl Following {
    /// Starts following, telling the PC through `told` from the levels there
    /// are now on. Without the daemon that keeps them, nothing is told.
    ///
    /// # Errors
    /// When the thread cannot be started.
    pub fn start(told: ToPc) -> io::Result<Self> {
        let (asked, asking) = async_channel::unbounded();
        let thread = thread::Builder::new()
            .name("levels".to_owned())
            .spawn(move || {
                if let Err(error) = run(told, asking) {
                    tracing::warn!("the levels cannot be followed: {error}");
                }
            })?;
        Ok(Self {
            asked,
            thread: Some(thread),
        })
    }

    pub fn setter(&self) -> Setter {
        Setter(self.asked.clone())
    }
}

impl Drop for Following {
    fn drop(&mut self) {
        // What was asked before is still done, then the levels are put back.
        self.asked.close();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run(told: ToPc, asked: async_channel::Receiver<Asked>) -> io::Result<()> {
    let mut main_loop = Loop::new()?;
    meridian_loop::spawn(async move {
        if let Err(error) = follow(told, asked).await {
            tracing::warn!("the levels here do not follow the PC's: {error}");
        }
        meridian_loop::quit();
    });
    main_loop.run()
}

struct Followed {
    told: ToPc,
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

type Properties = HashMap<String, OwnedValue>;

#[derive(Clone, Copy)]
enum Set {
    Volume(f64),
    Muted(bool),
    Brightness(f64),
}

impl Set {
    async fn on(self, bus: &Connection) {
        let (path, interface) = match self {
            Self::Volume(_) | Self::Muted(_) => (AUDIO_PATH, AUDIO),
            Self::Brightness(_) => (BRIGHTNESS_PATH, BRIGHTNESS),
        };
        let done = match self {
            Self::Volume(volume) => call(bus, path, interface, "SetVolume", &(volume,)).await,
            Self::Muted(muted) => call(bus, path, interface, "SetMuted", &(muted,)).await,
            Self::Brightness(level) => call(bus, path, interface, "SetBrightness", &(level,)).await,
        };
        if let Err(error) = done {
            tracing::warn!("{interface} was not set here: {error}");
        }
    }
}

async fn call<B>(
    bus: &Connection,
    path: &str,
    interface: &str,
    method: &str,
    body: &B,
) -> zbus::Result<()>
where
    B: serde::Serialize + zbus::zvariant::DynamicType,
{
    bus.call_method(Some(DAEMON), path, Some(interface), method, body)
        .await
        .map(drop)
}

async fn changes_of(
    bus: &Connection,
    path: &str,
    interface: &'static str,
) -> zbus::Result<impl Stream<Item = Properties> + use<>> {
    let signals = meridian_loop::bus::signals(
        bus,
        (Some(DAEMON), path, PROPERTIES),
        Some("PropertiesChanged"),
    )
    .await?;
    Ok(signals.filter_map(move |signal| {
        let changed = meridian_loop::bus::body::<(String, Properties, Vec<String>)>(&signal)
            .filter(|(of, ..)| of == interface)
            .map(|(_, changed, _)| changed);
        std::future::ready(changed)
    }))
}

async fn all_of(bus: &Connection, path: &str, interface: &str) -> Option<Properties> {
    let all = bus
        .call_method(
            Some(DAEMON),
            path,
            Some(PROPERTIES),
            "GetAll",
            &(interface,),
        )
        .await
        .and_then(|reply| reply.body().deserialize::<(Properties,)>());
    match all {
        Ok((all,)) => Some(all),
        Err(error) => {
            tracing::warn!("{interface} is not followed: {error}");
            None
        }
    }
}

fn number(properties: &Properties, name: &str) -> Option<f64> {
    properties.get(name)?.downcast_ref::<f64>().ok()
}

fn flag(properties: &Properties, name: &str) -> Option<bool> {
    properties.get(name)?.downcast_ref::<bool>().ok()
}

fn text(properties: &Properties, name: &str) -> Option<String> {
    match &**properties.get(name)? {
        Value::Str(text) => Some(text.to_string()),
        _ => None,
    }
}

async fn follow(told: ToPc, asked: async_channel::Receiver<Asked>) -> zbus::Result<()> {
    let bus = zbus::connection::Builder::session()?
        .method_timeout(BUS_TIMEOUT)
        .build()
        .await?;
    // Followed from before the levels are read, for a change in between to be
    // heard after them.
    let volumes = changes_of(&bus, AUDIO_PATH, AUDIO).await?;
    let brightnesses = changes_of(&bus, BRIGHTNESS_PATH, BRIGHTNESS).await?;
    let audio = all_of(&bus, AUDIO_PATH, AUDIO).await.map(|all| {
        let volume = number(&all, "Volume").unwrap_or(1.0);
        let muted = flag(&all, "Muted").unwrap_or(false);
        let output = text(&all, "DefaultOutput").unwrap_or_default();
        Audio {
            was: HashMap::from([(output.clone(), (volume, muted))]),
            output,
            volume,
            muted,
            volumes_awaited: VecDeque::new(),
            mutes_awaited: VecDeque::new(),
        }
    });
    let screen = all_of(&bus, BRIGHTNESS_PATH, BRIGHTNESS).await.map(|all| {
        let available = flag(&all, "Available") == Some(true);
        let brightness = available.then(|| number(&all, "Brightness")).flatten();
        Screen {
            brightness,
            awaited: VecDeque::new(),
            was: brightness,
        }
    });
    let followed = Rc::new(RefCell::new(Followed {
        told,
        audio,
        screen,
    }));
    followed.borrow().tell_volume();
    followed.borrow().tell_brightness();
    let _heard = [
        hear(&followed, volumes, Followed::volume_changed),
        hear(&followed, brightnesses, Followed::brightness_changed),
    ];
    while let Ok(asked) = asked.recv().await {
        let sets = match asked {
            Asked::Volume(level) => followed.borrow_mut().set_volume(level),
            Asked::Brightness(level) => followed
                .borrow_mut()
                .set_brightness(f64::from(level))
                .into_iter()
                .collect(),
            Asked::Resend => {
                let current = followed.borrow();
                current.tell_volume();
                current.tell_brightness();
                Vec::new()
            }
        };
        for set in sets {
            set.on(&bus).await;
        }
    }
    let put_back = followed.borrow().put_back();
    for set in put_back {
        set.on(&bus).await;
    }
    Ok(())
}

fn hear(
    followed: &Rc<RefCell<Followed>>,
    changes: impl Stream<Item = Properties> + 'static,
    heard: fn(&mut Followed, &Properties),
) -> Task {
    let followed = Rc::clone(followed);
    Task::start(async move {
        let mut changes = std::pin::pin!(changes);
        while let Some(changed) = changes.next().await {
            heard(&mut followed.borrow_mut(), &changed);
        }
    })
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

    fn volume_changed(&mut self, changed: &Properties) {
        if self
            .audio
            .as_mut()
            .is_some_and(|audio| audio.changed(changed))
        {
            self.tell_volume();
        }
    }

    fn brightness_changed(&mut self, changed: &Properties) {
        if self.screen.get_or_insert_default().changed(changed) {
            self.tell_brightness();
        }
    }

    fn set_volume(&mut self, level: Level) -> Vec<Set> {
        let Some(audio) = &mut self.audio else {
            return Vec::new();
        };
        let volume = f64::from(level.volume);
        let mut sets = Vec::new();
        let going_to = audio
            .volumes_awaited
            .back()
            .copied()
            .unwrap_or(audio.volume);
        if (volume - going_to).abs() >= SAME_LEVEL {
            awaiting(&mut audio.volumes_awaited, volume);
            sets.push(Set::Volume(volume));
        }
        let going_to = audio.mutes_awaited.back().copied().unwrap_or(audio.muted);
        if level.muted != going_to {
            awaiting(&mut audio.mutes_awaited, level.muted);
            sets.push(Set::Muted(level.muted));
        }
        sets
    }

    fn set_brightness(&mut self, level: f64) -> Option<Set> {
        let screen = self.screen.as_mut()?;
        let brightness = screen.brightness?;
        let going_to = screen.awaited.back().copied().unwrap_or(brightness);
        if (level - going_to).abs() < SAME_LEVEL {
            return None;
        }
        awaiting(&mut screen.awaited, level);
        Some(Set::Brightness(level))
    }

    fn put_back(&self) -> Vec<Set> {
        let mut sets = Vec::new();
        let volume = self
            .audio
            .as_ref()
            .and_then(|audio| audio.was.get(&audio.output).copied());
        if let Some((volume, muted)) = volume {
            sets.extend([Set::Volume(volume), Set::Muted(muted)]);
        }
        if let Some(brightness) = self.screen.as_ref().and_then(|screen| screen.was) {
            sets.push(Set::Brightness(brightness));
        }
        sets
    }
}

impl Audio {
    fn changed(&mut self, changed: &Properties) -> bool {
        let mut set_here = false;
        if let Some(output) = text(changed, "DefaultOutput")
            && output != self.output
        {
            self.output = output;
            set_here = true;
        }
        if let Some(volume) = number(changed, "Volume") {
            self.volume = volume;
            set_here |= !came_back(&mut self.volumes_awaited, |awaited| {
                (awaited - volume).abs() < SAME_LEVEL
            });
        }
        if let Some(muted) = flag(changed, "Muted") {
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
    fn changed(&mut self, changed: &Properties) -> bool {
        if flag(changed, "Available") == Some(false) {
            self.brightness = None;
            return false;
        }
        let Some(brightness) = number(changed, "Brightness") else {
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
