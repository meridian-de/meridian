//! Automatic brightness: while the display settings have it on and the
//! display is lit, the light sensor iio-sensor-proxy tells of on the system
//! bus sets the built-in display's brightness through meridian-daemon. The
//! light is put on a curve even to the eye, freed of short pulses, smoothed,
//! and only followed once it moves the lightness far enough, which the
//! backlight then eases to. A brightness set by hand, as the daemon tells of
//! it, shifts the curve by a saved offset while keeping automatic
//! brightness active.

use std::{
    collections::VecDeque,
    pin::Pin,
    thread,
    time::{Duration, Instant},
};

use calloop::{
    LoopHandle, RegistrationToken, channel,
    timer::{TimeoutAction, Timer},
};
use futures_util::{Stream, StreamExt, stream};
use meridian_loop::bus::{self as dbus, Properties};
use tracing::{debug, warn};
use zbus::{
    Connection,
    proxy::{CacheProperties, MethodFlags},
    zvariant::OwnedValue,
};

use crate::{session, state::State};

const SENSORS: &str = "net.hadess.SensorProxy";
const SENSORS_PATH: &str = "/net/hadess/SensorProxy";
const DAEMON: &str = "org.meridian.Daemon";
const BRIGHTNESS_PATH: &str = "/org/meridian/Brightness";
const BRIGHTNESS: &str = "org.meridian.Brightness";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

/// How long the light stays brighter before it is followed, so that a flash
/// or a reflection is not.
const BRIGHTER_AFTER: Duration = Duration::from_millis(1500);
/// How long the light stays darker before it is followed, so that a hand or
/// a shadow over the sensor is not. Longer than for brighter light: a display
/// too dim to read is worse than one too bright for a moment.
const DARKER_AFTER: Duration = Duration::from_secs(3);
/// The time constant the light taken is smoothed with, so that the backlight
/// slows as it nears the level.
const SMOOTHING: Duration = Duration::from_millis(600);
/// How far the lightness the light calls for moves before it is followed,
/// so that light about a step of the curve does not pump the backlight.
const HYSTERESIS: f64 = 0.05;
const SETTLED: f64 = 0.002;
/// How fast the lightness eases toward where it is going, a second.
const EASE_RATE: f64 = 0.5;
const EASE_STEP: Duration = Duration::from_millis(50);
const WATCH_STEP: Duration = Duration::from_millis(250);
/// How long the offset set by hand stays the same before it is kept, so
/// that a slider dragged writes the settings once.
const KEEP_AFTER: Duration = Duration::from_secs(1);
/// How long a first reading of no light waits for a real one, as the sensors
/// can tell 0 just after the claim and the light a moment later.
const FIRST_DARK_WAIT: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy, PartialEq)]
enum LightEvent {
    Light(Option<f64>),
    SetByHand { times: u32, level: f64 },
    TimesSetByHand(u32),
}

fn lightness(level: f64) -> f64 {
    let level = level.clamp(0.0, 1.0);
    if level > 0.008_856 {
        1.16 * level.cbrt() - 0.16
    } else {
        9.033 * level
    }
}

fn level(lightness: f64) -> f64 {
    let lightness = lightness.clamp(0.0, 1.0);
    if lightness > 0.08 {
        ((lightness + 0.16) / 1.16).powi(3)
    } else {
        lightness / 9.033
    }
}

fn called_for(light: f64) -> f64 {
    (0.2 + 0.2 * light).clamp(0.0, 1.0)
}

#[derive(Debug, Default)]
struct Easing {
    light: Option<(f64, Instant)>,
    read: f64,
    /// Each reading since the longer of the two waits before now began and
    /// when it came. The sensor tells only changes, so each holds until the
    /// next.
    readings: VecDeque<(Instant, f64)>,
    first_dark: Option<Instant>,
    aim: Option<f64>,
    shown: Option<f64>,
    stepped: Option<Instant>,
    following: bool,
    hand: Option<f64>,
    offset: f64,
    moved_offset: Option<f64>,
    lowest: f64,
}

impl Easing {
    fn smooth(&mut self, now: Instant) {
        if let Some((light, since)) = &mut self.light {
            let elapsed = now.saturating_duration_since(*since).as_secs_f64();
            *light += (self.read - *light) * (1.0 - (-elapsed / SMOOTHING.as_secs_f64()).exp());
            *since = now;
        }
    }

    fn filtered(&mut self, now: Instant) -> f64 {
        let ago = |at: Instant| now.saturating_duration_since(at);
        let kept = BRIGHTER_AFTER.max(DARKER_AFTER);
        while self.readings.get(1).is_some_and(|&(at, _)| ago(at) >= kept) {
            self.readings.pop_front();
        }
        let readings = &self.readings;
        let held_within = |within: Duration| {
            readings
                .iter()
                .enumerate()
                .filter(move |&(at, _)| {
                    readings
                        .get(at + 1)
                        .is_none_or(|&(next, _)| ago(next) < within)
                })
                .map(|(_, &(_, read))| read)
        };
        if let Some(brighter) = held_within(BRIGHTER_AFTER).reduce(f64::min)
            && brighter > self.read
        {
            return brighter;
        }
        if let Some(darker) = held_within(DARKER_AFTER).reduce(f64::max)
            && darker < self.read
        {
            return darker;
        }
        self.read
    }

    /// Starts from the first light read since the sensor was claimed, which
    /// a level set by hand since the sensor was last read sets the offset by.
    fn first_light(&mut self, read: f64, now: Instant) {
        self.readings.clear();
        self.readings.push_back((now, read));
        self.read = read;
        self.light = Some((read, now));
        self.aim = None;
        self.stepped = None;
        self.following = false;
        if let Some(level) = self.hand.take() {
            self.set_by_hand(level, now);
        }
    }

    /// Takes the light read in lux; the first since the sensor was claimed
    /// is shown at once, though one of no light only after
    /// [`FIRST_DARK_WAIT`] with nothing else read.
    fn read(&mut self, lux: f64, now: Instant) {
        if self.light.is_none() && lux <= 0.0 {
            self.first_dark.get_or_insert(now);
            return;
        }
        self.first_dark = None;
        let read = (1.0 + lux.max(0.0)).log10();
        if self.light.is_none() {
            self.first_light(read, now);
            return;
        }
        self.smooth(now);
        self.readings.push_back((now, read));
        self.read = self.filtered(now);
    }

    fn lost(&mut self) {
        self.light = None;
        self.readings.clear();
        self.first_dark = None;
        self.aim = None;
        self.stepped = None;
        self.following = false;
    }

    fn target(&self) -> Option<f64> {
        self.light
            .map(|(light, _)| (called_for(light) + self.offset).clamp(0.0, 1.0))
    }

    fn step(&mut self, now: Instant) -> Option<f64> {
        if self
            .first_dark
            .is_some_and(|since| now.saturating_duration_since(since) >= FIRST_DARK_WAIT)
        {
            self.first_dark = None;
            self.first_light(0.0, now);
        }
        self.smooth(now);
        self.read = self.filtered(now);
        let target = self.target()?;
        let first = self.aim.is_none();
        if self.following || self.aim.is_none_or(|aim| (target - aim).abs() > HYSTERESIS) {
            self.aim = Some(target);
            self.following = self.light.is_some_and(|(light, _)| {
                (called_for(self.read) - called_for(light)).abs() > SETTLED
            });
        }
        let aim = self.aim?;
        let shown = match (first, self.shown, self.stepped) {
            (false, Some(shown), Some(stepped)) => {
                let most = EASE_RATE * now.saturating_duration_since(stepped).as_secs_f64();
                shown + (aim - shown).clamp(-most, most)
            }
            _ => aim,
        };
        self.stepped = Some(now);
        if self.shown == Some(shown) {
            return None;
        }
        self.shown = Some(shown);
        Some(level(shown).clamp(self.lowest.clamp(0.0, 1.0), 1.0))
    }

    /// How soon to step again: soon while the lightness is on its way, the
    /// light still settling where it will move it, or a first reading of no
    /// light still waiting; less soon while a reading far from the light
    /// taken can still become it; none otherwise.
    fn next_step(&self) -> Option<Duration> {
        if self.first_dark.is_some() {
            return Some(EASE_STEP);
        }
        let aim = self.aim?;
        let settles_at = (called_for(self.read) + self.offset).clamp(0.0, 1.0);
        if self.shown != Some(aim) || self.following || (settles_at - aim).abs() > HYSTERESIS {
            return Some(EASE_STEP);
        }
        let taken = called_for(self.read);
        self.readings
            .iter()
            .any(|&(_, read)| (called_for(read) - taken).abs() > HYSTERESIS)
            .then_some(WATCH_STEP)
    }

    #[cfg(test)]
    fn easing(&self) -> bool {
        self.next_step().is_some()
    }

    fn set_by_hand(&mut self, level: f64, now: Instant) {
        if self.light.is_none() {
            self.hand = Some(level);
            return;
        }
        self.read = self.filtered(now);
        self.light = Some((self.read, now));
        self.following = false;
        let shown = lightness(level);
        self.shown = Some(shown);
        self.aim = Some(shown);
        self.offset = (shown - called_for(self.read)).clamp(-1.0, 1.0);
        self.moved_offset = Some(self.offset);
    }
}

/// Automatic brightness, as the compositor runs it.
#[derive(Default)]
pub struct Light {
    follower: Option<async_channel::Sender<Asked>>,
    claimed: bool,
    easing: Easing,
    ease: Option<RegistrationToken>,
    keep: Option<RegistrationToken>,
    unechoed: Option<f64>,
    times_set_by_hand: u32,
}

/// Follows the light sensor on the system bus at `system`, or the system's
/// own, and meridian-daemon's brightness on the session bus at `session`,
/// on a thread of its own, which the sender it returns asks.
pub fn watch(
    handle: &LoopHandle<'static, State>,
    system: Option<String>,
    session: Option<String>,
) -> Option<async_channel::Sender<Asked>> {
    let (sender, told) = channel::channel();
    let inserted = handle.insert_source(told, |event, (), state| {
        if let channel::Event::Msg(told) = event {
            state.light_told(told);
        }
    });
    if let Err(error) = inserted {
        warn!("the brightness follows no light: {error}");
        return None;
    }
    let (asking, asked) = async_channel::unbounded();
    let started = thread::Builder::new()
        .name("light".to_owned())
        .spawn(move || {
            let Some(system) = session::system_bus(system.as_deref()) else {
                return;
            };
            let session = session::bus(session.as_deref());
            let following = follow(
                system.into_inner(),
                session.map(zbus::blocking::Connection::into_inner),
                sender,
                asked,
            );
            if let Err(error) = async_io::block_on(following) {
                warn!("the light is not followed: {error}");
            }
        });
    match started {
        Ok(_) => Some(asking),
        Err(error) => {
            warn!("the brightness follows no light: {error}");
            None
        }
    }
}

/// What the light thread is asked by the compositor.
pub enum Asked {
    /// Whether the light is wanted.
    Wanted(bool),
    /// Sets the brightness to a level, knowing of so many times it was
    /// set by hand.
    Brightness(f64, u32),
}

enum SensorEvent {
    Asked(Asked),
    Sensors(bool),
    Sensed(Properties),
    SystemGone,
    Brightness(Properties),
    Daemon,
}

struct Follower {
    system: Connection,
    session: Option<Connection>,
    sender: channel::Sender<LightEvent>,
    owned: bool,
    wanted: bool,
    claimed: Option<(Option<bool>, Option<f64>)>,
}

impl Follower {
    async fn reconsider(&mut self) {
        match (self.owned && self.wanted, self.claimed.is_some()) {
            (true, false) => self.claimed = claim(&self.system).await,
            (false, true) => {
                self.claimed = None;
                if self.owned {
                    release(&self.system, "ReleaseLight", "light sensor").await;
                }
                let _ = self.sender.send(LightEvent::Light(None));
            }
            _ => {}
        }
    }

    fn set_brightness(&self, level: f64, times_set_by_hand: u32) {
        let Some(session) = self.session.clone() else {
            return;
        };
        // Not waited for: the light goes on being followed meanwhile.
        let spawner = session.clone();
        spawner
            .executor()
            .spawn(
                async move {
                    let set = session
                        .call_method(
                            Some(DAEMON),
                            BRIGHTNESS_PATH,
                            Some(BRIGHTNESS),
                            "SetAutomaticBrightness",
                            &(level, times_set_by_hand),
                        )
                        .await;
                    if let Err(error) = set {
                        debug!("the brightness was not set to {level}: {error}");
                    }
                },
                "brightness",
            )
            .detach();
    }

    fn sensed(&mut self, changed: &Properties) {
        let Some((has, level)) = &mut self.claimed else {
            return;
        };
        let has_now = dbus::get::<bool>(changed, "HasAmbientLight");
        let level_now = dbus::get::<f64>(changed, "LightLevel");
        if has_now.is_none() && level_now.is_none() {
            return;
        }
        if has_now.is_some() {
            *has = has_now;
        }
        if level_now.is_some() {
            *level = level_now;
        }
        let _ = self.sender.send(LightEvent::Light(light(*has, *level)));
    }
}

type Hearing = Pin<Box<dyn Stream<Item = SensorEvent>>>;

async fn follow(
    system: Connection,
    session: Option<Connection>,
    sender: channel::Sender<LightEvent>,
    asked: async_channel::Receiver<Asked>,
) -> zbus::Result<()> {
    // Subscribed before claiming, as the first reading can come before the
    // claim's reply.
    let sensed = dbus::signals(
        &system,
        (Some(SENSORS), SENSORS_PATH, PROPERTIES),
        Some("PropertiesChanged"),
    )
    .await?
    .filter_map(|signal| {
        let changed = dbus::body::<(String, Properties, Vec<String>)>(&signal)
            .filter(|(interface, _, _)| interface == SENSORS)
            .map(|(_, changed, _)| SensorEvent::Sensed(changed));
        std::future::ready(changed)
    })
    .chain(stream::once(std::future::ready(SensorEvent::SystemGone)));
    let sensors = dbus::owners(&system, SENSORS)
        .await?
        .map(|owner| SensorEvent::Sensors(owner.is_some()));
    let mut heard: Vec<Hearing> = vec![
        Box::pin(asked.map(SensorEvent::Asked)),
        Box::pin(sensed),
        Box::pin(sensors),
    ];
    if let Some(session) = &session {
        let brightness = dbus::signals(
            session,
            (Some(DAEMON), BRIGHTNESS_PATH, PROPERTIES),
            Some("PropertiesChanged"),
        )
        .await?
        .filter_map(|signal| {
            let changed = dbus::body::<(String, Properties, Vec<String>)>(&signal)
                .filter(|(interface, _, _)| interface == BRIGHTNESS)
                .map(|(_, changed, _)| SensorEvent::Brightness(changed));
            std::future::ready(changed)
        });
        // A daemon started again counts from nothing, and one already
        // there has counted what was never told here.
        let daemons = dbus::owners(session, DAEMON)
            .await?
            .filter_map(|owner| std::future::ready(owner.map(|_| SensorEvent::Daemon)));
        heard.push(Box::pin(brightness));
        heard.push(Box::pin(daemons));
    }
    let mut heard = stream::select_all(heard);
    let mut follower = Follower {
        system,
        session,
        sender,
        owned: false,
        wanted: false,
        claimed: None,
    };
    while let Some(heard) = heard.next().await {
        match heard {
            SensorEvent::Asked(Asked::Wanted(wanted)) => follower.wanted = wanted,
            SensorEvent::Asked(Asked::Brightness(level, times)) => {
                follower.set_brightness(level, times);
            }
            SensorEvent::Sensors(owned) => {
                follower.owned = owned;
                if !owned {
                    follower.claimed = None;
                    let _ = follower.sender.send(LightEvent::Light(None));
                }
            }
            SensorEvent::Sensed(changed) => follower.sensed(&changed),
            SensorEvent::SystemGone => return Ok(()),
            SensorEvent::Brightness(changed) => {
                if let Some((times, level)) = dbus::get::<(u32, f64)>(&changed, "SetByHand") {
                    let _ = follower.sender.send(LightEvent::SetByHand { times, level });
                }
                continue;
            }
            SensorEvent::Daemon => {
                if let Some(session) = &follower.session {
                    tell_times_set_by_hand(session, &follower.sender).await;
                }
                continue;
            }
        }
        follower.reconsider().await;
    }
    Ok(())
}

async fn tell_times_set_by_hand(session: &Connection, sender: &channel::Sender<LightEvent>) {
    let told = property(session, DAEMON, BRIGHTNESS_PATH, BRIGHTNESS, "SetByHand")
        .await
        .and_then(|set| <(u32, f64)>::try_from(set).ok());
    if let Some((times, _)) = told {
        let _ = sender.send(LightEvent::TimesSetByHand(times));
    }
}

async fn property(
    bus: &Connection,
    service: &str,
    path: &str,
    interface: &str,
    name: &str,
) -> Option<OwnedValue> {
    let proxy: zbus::Proxy<'_> = zbus::proxy::Builder::new(bus)
        .destination(service)
        .ok()?
        .path(path)
        .ok()?
        .interface(PROPERTIES)
        .ok()?
        .cache_properties(CacheProperties::No)
        .build()
        .await
        .ok()?;
    proxy
        .call_with_flags("Get", MethodFlags::NoAutoStart.into(), &(interface, name))
        .await
        .ok()?
}

fn light(has: Option<bool>, level: Option<f64>) -> Option<f64> {
    has.filter(|has| *has).and(level)
}

async fn claim(bus: &Connection) -> Option<(Option<bool>, Option<f64>)> {
    let claimed = bus
        .call_method(
            Some(SENSORS),
            SENSORS_PATH,
            Some(SENSORS),
            "ClaimLight",
            &(),
        )
        .await;
    if let Err(error) = claimed {
        warn!("the light is not told: {error}");
        return None;
    }
    let has = property(bus, SENSORS, SENSORS_PATH, SENSORS, "HasAmbientLight")
        .await
        .and_then(|has| bool::try_from(has).ok());
    Some((has, None))
}

pub(crate) async fn release(bus: &Connection, method: &str, sensor: &str) {
    let released = bus
        .call_method(Some(SENSORS), SENSORS_PATH, Some(SENSORS), method, &())
        .await;
    if let Err(error) = released {
        debug!("the {sensor} was not let go of: {error}");
    }
}

impl State {
    pub(crate) fn follow_light(&mut self, follower: async_channel::Sender<Asked>) {
        self.light.follower = Some(follower);
        self.light.claimed = false;
        self.reconsider_light();
    }

    fn lit_by_light(&self) -> bool {
        let outputs = &self.shell.outputs;
        self.built_in_output()
            .or_else(|| (outputs.len() == 1).then(|| outputs[0].clone()))
            .is_some_and(|output| self.lit(&output))
    }

    /// Claims the light sensor while automatic brightness is on, its
    /// display lit and the session in front, and lets go of it otherwise:
    /// it costs nothing while the screen is off, locked or not, and a
    /// session out of sight neither may claim it nor sets the brightness of
    /// the one shown.
    pub(crate) fn reconsider_light(&mut self) {
        let settings = self.shell.desktop.auto_brightness;
        let wanted = settings.enabled && self.lit_by_light() && self.in_front();
        let light = &mut self.light;
        if light.unechoed == Some(settings.offset) {
            light.unechoed = None;
        }
        if light.unechoed.is_none() {
            light.easing.offset = settings.offset;
        }
        light.easing.lowest = settings.lowest;
        let Some(follower) = &light.follower else {
            return;
        };
        if std::mem::replace(&mut light.claimed, wanted) != wanted {
            let _ = follower.try_send(Asked::Wanted(wanted));
            if !wanted {
                light.easing.lost();
                if let Some(ease) = light.ease.take() {
                    self.loop_handle.remove(ease);
                }
            }
        }
        if wanted {
            self.ease_light();
        }
    }

    fn light_told(&mut self, told: LightEvent) {
        debug!("{told:?}");
        let now = Instant::now();
        match told {
            LightEvent::Light(Some(lux)) if self.light.claimed => self.light.easing.read(lux, now),
            LightEvent::Light(_) => self.light.easing.lost(),
            LightEvent::SetByHand { times, level } => {
                // Another session's backlight is no word on this one's.
                if times != std::mem::replace(&mut self.light.times_set_by_hand, times)
                    && self.in_front()
                {
                    self.light.easing.set_by_hand(level, now);
                    self.keep_moved_offset();
                }
                return;
            }
            LightEvent::TimesSetByHand(times) => {
                self.light.times_set_by_hand = times;
                return;
            }
        }
        self.ease_light();
    }

    fn ease_light(&mut self) {
        self.step_light();
        let Some(wait) = self.light.easing.next_step() else {
            return;
        };
        if self.light.ease.is_some() {
            return;
        }
        let token = self.loop_handle.insert_source(
            Timer::from_duration(wait),
            |_, (), state: &mut State| {
                state.step_light();
                if let Some(wait) = state.light.easing.next_step() {
                    TimeoutAction::ToDuration(wait)
                } else {
                    state.light.ease = None;
                    TimeoutAction::Drop
                }
            },
        );
        match token {
            Ok(token) => self.light.ease = Some(token),
            Err(error) => warn!("the brightness cannot ease: {error}"),
        }
    }

    fn step_light(&mut self) {
        if let Some(level) = self.light.easing.step(Instant::now()) {
            self.set_brightness(level);
        }
        self.keep_moved_offset();
    }

    fn set_brightness(&self, level: f64) {
        let times_set_by_hand = self.light.times_set_by_hand;
        if let Some(follower) = &self.light.follower {
            let _ = follower.try_send(Asked::Brightness(level, times_set_by_hand));
        }
    }

    fn keep_moved_offset(&mut self) {
        let Some(offset) = self.light.easing.moved_offset.take() else {
            return;
        };
        self.light.unechoed = Some(offset);
        if let Some(keep) = self.light.keep.take() {
            self.loop_handle.remove(keep);
        }
        let token = self.loop_handle.insert_source(
            Timer::from_duration(KEEP_AFTER),
            |_, (), state: &mut State| {
                state.light.keep = None;
                let offset = state.light.easing.offset;
                if let Some(settings) = &state.settings {
                    settings.keep_brightness_offset(offset);
                }
                // Back where the settings have it, they will not say so.
                if (state.shell.desktop.auto_brightness.offset - offset).abs() < f64::EPSILON {
                    state.light.unechoed = None;
                }
                TimeoutAction::Drop
            },
        );
        match token {
            Ok(token) => self.light.keep = Some(token),
            Err(error) => warn!("the brightness offset cannot be kept: {error}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lightness_and_level_turn_into_each_other() {
        for level in [0.001, 0.05, 0.2, 0.5, 1.0] {
            assert!((super::level(lightness(level)) - level).abs() < 1e-9);
        }
    }

    #[test]
    fn brighter_light_calls_for_a_brighter_display() {
        let dark = called_for((1.0f64 + 0.0).log10());
        let room = called_for((1.0f64 + 300.0).log10());
        let day = called_for((1.0f64 + 20_000.0).log10());
        assert!(dark < room && room < day);
        assert!((day - 1.0).abs() < f64::EPSILON);
    }

    fn easing_at(lux: f64, now: Instant) -> Easing {
        let mut easing = Easing::default();
        easing.read(lux, now);
        easing
    }

    #[test]
    fn the_first_light_is_shown_at_once() {
        let now = Instant::now();
        let mut easing = easing_at(300.0, now);
        let level = easing.step(now).expect("a level");
        let called = called_for(301.0f64.log10());
        assert!((lightness(level) - called).abs() < 1e-9);
        assert!(!easing.easing());
    }

    #[test]
    fn light_a_little_brighter_is_not_followed() {
        let now = Instant::now();
        let mut easing = easing_at(300.0, now);
        easing.step(now);
        easing.read(330.0, now);
        let later = now + Duration::from_secs(10);
        easing.step(later);
        assert!(!easing.easing());
        assert_eq!(easing.step(later + EASE_STEP), None);
    }

    #[test]
    fn the_backlight_eases_toward_much_brighter_light() {
        let now = Instant::now();
        let mut easing = easing_at(10.0, now);
        easing.step(now);
        let mut shown = easing.shown.expect("shown");
        easing.read(10_000.0, now);
        let most = EASE_RATE * EASE_STEP.as_secs_f64() + 1e-9;
        let mut at = now;
        while easing.easing() {
            at += EASE_STEP;
            if let Some(level) = easing.step(at) {
                let now_shown = lightness(level);
                assert!(now_shown > shown && now_shown - shown <= most);
                shown = now_shown;
            }
        }
        assert!((shown - 1.0).abs() <= SETTLED, "full, at {shown}");
    }

    #[test]
    fn a_brightness_set_by_hand_moves_the_curve() {
        let now = Instant::now();
        let mut easing = easing_at(100.0, now);
        easing.step(now).expect("a level");
        easing.set_by_hand(0.9, now);
        assert!(easing.offset > 0.0);
        assert!(!easing.easing(), "it stays where it was set");
        // The same light again calls for where it was set.
        easing.lost();
        easing.read(100.0, now);
        let target = easing.target().expect("a target");
        assert!((level(target) - 0.9).abs() < 1e-9);
    }

    fn run(
        easing: &mut Easing,
        from: Instant,
        tenths: u32,
        lux_at: impl Fn(u32) -> f64,
    ) -> Vec<f64> {
        let mut last = None;
        let mut asked = Vec::new();
        for tenth in 0..tenths {
            let at = from + Duration::from_millis(u64::from(tenth) * 100);
            let lux = lux_at(tenth);
            if last != Some(lux) {
                easing.read(lux, at);
                last = Some(lux);
            }
            asked.extend(easing.step(at));
        }
        asked
    }

    fn pulsing(tenth: u32) -> f64 {
        if matches!(tenth % 47, 5 | 6 | 30..=39) || tenth % 31 == 13 {
            47.0
        } else {
            14.0
        }
    }

    #[test]
    fn short_pulses_of_light_are_not_followed() {
        let now = Instant::now();
        let mut easing = easing_at(14.0, now);
        easing.step(now).expect("a level");
        let taken = easing.read;
        let asked = run(&mut easing, now, 600, pulsing);
        assert!(asked.is_empty(), "{asked:?}");
        assert!((easing.read - taken).abs() < f64::EPSILON);
    }

    #[test]
    fn a_quiet_spell_outweighs_a_pulse_however_few_the_readings() {
        let now = Instant::now();
        let mut easing = easing_at(14.0, now);
        easing.step(now);
        let later = now + Duration::from_mins(10);
        easing.read(47.0, later);
        assert_eq!(easing.step(later), None);
        easing.read(14.0, later + Duration::from_millis(500));
        assert_eq!(easing.step(later + Duration::from_millis(500)), None);
    }

    #[test]
    fn a_lasting_change_of_light_is_followed_with_no_more_readings() {
        let now = Instant::now();
        let mut easing = easing_at(14.0, now);
        easing.step(now);
        easing.read(5_000.0, now);
        assert!(easing.easing(), "watching the reading");
        let before = now + BRIGHTER_AFTER.saturating_sub(WATCH_STEP);
        assert_eq!(easing.step(before), None);
        let mut at = before;
        let mut asked = 0;
        for _ in 0..200 {
            at += EASE_STEP;
            asked += usize::from(easing.step(at).is_some());
        }
        assert!(asked > 0);
        assert!(!easing.easing());
        assert!((easing.shown.expect("shown") - called_for(5_001f64.log10())).abs() <= 0.01);
    }

    #[test]
    fn darker_light_is_followed_later_than_brighter() {
        let now = Instant::now();
        let mut easing = easing_at(1000.0, now);
        easing.step(now);
        easing.read(10.0, now);
        assert_eq!(easing.step(now + BRIGHTER_AFTER), None);
        assert_eq!(
            easing.step(now + DARKER_AFTER.saturating_sub(WATCH_STEP)),
            None
        );
        let darker = now + DARKER_AFTER;
        let level = (0..20)
            .find_map(|step| easing.step(darker + EASE_STEP * step))
            .expect("a level");
        assert!(lightness(level) < called_for(1001f64.log10()));
    }

    #[test]
    fn a_level_set_by_hand_in_a_pulse_holds_once_it_ends() {
        let now = Instant::now();
        let mut easing = easing_at(14.0, now);
        easing.step(now);
        let pulse = now + Duration::from_mins(1);
        easing.read(47.0, pulse);
        easing.set_by_hand(0.6, pulse);
        let wanted = lightness(0.6) - called_for(15f64.log10());
        assert!((easing.offset - wanted).abs() < 1e-9, "{}", easing.offset);
        let asked = run(
            &mut easing,
            pulse,
            300,
            |tenth| {
                if tenth < 5 { 47.0 } else { 14.0 }
            },
        );
        assert!(asked.is_empty(), "{asked:?}");
    }

    #[test]
    fn a_level_set_by_hand_holds_as_the_light_settles() {
        let now = Instant::now();
        let mut easing = easing_at(10.0, now);
        easing.step(now);
        easing.read(1000.0, now);
        let moved = now + DARKER_AFTER;
        easing.step(moved);
        easing.set_by_hand(0.7, moved);
        assert!(!easing.easing(), "it stays where it was set");
        assert_eq!(easing.step(moved + Duration::from_secs(30)), None);
    }

    #[test]
    fn a_change_followed_leaves_the_offset_alone() {
        let now = Instant::now();
        let mut easing = easing_at(14.0, now);
        easing.step(now);
        easing.set_by_hand(0.6, now);
        easing.moved_offset = None;
        let offset = easing.offset;
        let asked = run(&mut easing, now, 300, |_| 5_000.0);
        assert!(!asked.is_empty());
        assert!((easing.offset - offset).abs() < f64::EPSILON);
        assert_eq!(easing.moved_offset, None);
    }

    #[test]
    fn a_level_set_by_hand_before_the_first_reading_is_held_from_it() {
        let now = Instant::now();
        let mut easing = Easing::default();
        easing.set_by_hand(0.6, now);
        assert_eq!(easing.moved_offset, None);
        easing.read(14.0, now);
        assert_eq!(easing.step(now), None, "it stays where it was set");
        let wanted = lightness(0.6) - called_for(15f64.log10());
        assert!((easing.moved_offset.expect("an offset") - wanted).abs() < 1e-9);
    }

    #[test]
    fn a_level_set_by_hand_with_the_sensor_let_go_is_held_once_claimed() {
        let now = Instant::now();
        let mut easing = easing_at(14.0, now);
        easing.step(now);
        easing.lost();
        easing.set_by_hand(0.6, now);
        easing.read(100.0, now);
        assert_eq!(easing.step(now), None);
        let target = easing.target().expect("a target");
        assert!((level(target) - 0.6).abs() < 1e-9);
    }

    #[test]
    fn no_light_first_read_waits_for_a_real_reading() {
        let now = Instant::now();
        let mut easing = easing_at(0.0, now);
        assert_eq!(easing.step(now), None);
        assert!(easing.easing(), "still waiting");
        easing.read(4.0, now + Duration::from_millis(400));
        let level = easing
            .step(now + Duration::from_millis(400))
            .expect("a level");
        assert!((lightness(level) - called_for(5.0f64.log10())).abs() < 1e-9);
        assert_eq!(easing.step(now + FIRST_DARK_WAIT), None, "not darkness");
    }

    #[test]
    fn no_light_is_believed_once_nothing_else_is_read() {
        let now = Instant::now();
        let mut easing = easing_at(0.0, now);
        assert_eq!(easing.step(now + FIRST_DARK_WAIT / 2), None);
        let level = easing.step(now + FIRST_DARK_WAIT).expect("a level");
        assert!((lightness(level) - called_for(0.0)).abs() < 1e-9);
        assert!(!easing.easing());
    }

    #[test]
    fn no_level_goes_below_the_lowest() {
        let now = Instant::now();
        let mut easing = easing_at(0.0, now);
        easing.lowest = 0.2;
        assert_eq!(easing.step(now + FIRST_DARK_WAIT), Some(0.2));
    }
}
