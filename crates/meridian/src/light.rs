//! Automatic brightness: while `org.meridian.displays` has it on and the
//! display is lit, the light sensor iio-sensor-proxy tells of on the system
//! bus sets the built-in display's brightness through meridian-daemon. The
//! light is put on a curve even to the eye, smoothed, and only followed once
//! it moves the lightness far enough, which the backlight then eases to. A
//! brightness set by hand while it is on moves the curve by an offset the
//! settings keep, rather than turning it off.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    thread,
    time::{Duration, Instant},
};

use calloop::{
    LoopHandle, RegistrationToken, channel,
    timer::{TimeoutAction, Timer},
};
use gio::prelude::*;
use tracing::{debug, warn};

use crate::{session, state::State};

const SENSORS: &str = "net.hadess.SensorProxy";
const SENSORS_PATH: &str = "/net/hadess/SensorProxy";
const DAEMON: &str = "org.meridian.Daemon";
const BRIGHTNESS_PATH: &str = "/org/meridian/Brightness";
const BRIGHTNESS: &str = "org.meridian.Brightness";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const BUS: &str = "org.freedesktop.DBus";
const BUS_PATH: &str = "/org/freedesktop/DBus";

const SMOOTHING: Duration = Duration::from_millis(1500);
/// How far the lightness the light calls for moves before it is followed,
/// so that light about a step of the curve does not pump the backlight.
const HYSTERESIS: f64 = 0.05;
const SETTLED: f64 = 0.002;
/// How fast the lightness eases toward where it is going, a second.
const EASE_RATE: f64 = 0.25;
const EASE_STEP: Duration = Duration::from_millis(50);
/// How long the offset set by hand stays the same before it is kept, so
/// that a slider dragged writes the settings once.
const KEEP_AFTER: Duration = Duration::from_secs(1);
const SAME_LEVEL: f64 = 0.01;
/// How long a first reading of no light waits for a real one, as the sensors
/// can tell 0 just after the claim and the light a moment later.
const FIRST_DARK_WAIT: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy, PartialEq)]
enum Told {
    Light(Option<f64>),
    Brightness(f64),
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
    first_dark: Option<Instant>,
    aim: Option<f64>,
    shown: Option<f64>,
    stepped: Option<Instant>,
    following: bool,
    asked: Vec<f64>,
    told: Option<f64>,
    offset: f64,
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
        self.smooth(now);
        self.read = read;
        if self.light.is_none() {
            self.light = Some((read, now));
            self.aim = None;
            self.stepped = None;
            self.following = false;
        }
    }

    fn lost(&mut self) {
        self.light = None;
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
            self.light = Some((0.0, now));
            self.read = 0.0;
            self.aim = None;
            self.stepped = None;
            self.following = false;
        }
        self.smooth(now);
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
        let level = level(shown).clamp(self.lowest.clamp(0.0, 1.0), 1.0);
        self.asked.push(level);
        Some(level)
    }

    fn easing(&self) -> bool {
        if self.first_dark.is_some() {
            return true;
        }
        let Some(aim) = self.aim else {
            return false;
        };
        let settles_at = (called_for(self.read) + self.offset).clamp(0.0, 1.0);
        self.shown != Some(aim) || self.following || (settles_at - aim).abs() > HYSTERESIS
    }

    fn told(&mut self, level: f64, now: Instant) -> Option<f64> {
        let before = self.told.replace(level);
        let old = before.is_none() && !self.asked.is_empty() && !self.asked.contains(&level);
        if before == Some(level) || old {
            return None;
        }
        if let Some(at) = self
            .asked
            .iter()
            .position(|asked| (asked - level).abs() <= SAME_LEVEL)
        {
            self.asked.drain(..=at);
            return None;
        }
        let shown = lightness(level);
        self.shown = Some(shown);
        self.aim = Some(shown);
        let (light, since) = self.light.as_mut()?;
        *light = self.read;
        *since = now;
        self.following = false;
        self.offset = (shown - called_for(self.read)).clamp(-1.0, 1.0);
        Some(self.offset)
    }
}

/// Automatic brightness, as the compositor runs it.
#[derive(Default)]
pub struct Light {
    follower: Option<glib::MainContext>,
    claimed: bool,
    easing: Easing,
    ease: Option<RegistrationToken>,
    keep: Option<RegistrationToken>,
}

/// Follows the light sensor on the system bus at `system`, or the system's
/// own, and meridian-daemon's brightness on the session bus at `session`,
/// on a thread of its own whose main loop it returns.
pub fn watch(
    handle: &LoopHandle<'static, State>,
    system: Option<String>,
    session: Option<String>,
) -> Option<glib::MainContext> {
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
    let context = glib::MainContext::new();
    let followed = context.clone();
    let started = thread::Builder::new()
        .name("light".to_owned())
        .spawn(move || follow(&followed, system.as_deref(), session.as_deref(), sender));
    match started {
        Ok(_) => Some(context),
        Err(error) => {
            warn!("the brightness follows no light: {error}");
            None
        }
    }
}

thread_local! {
    static FOLLOWER: RefCell<Option<Follower>> = const { RefCell::new(None) };
}

struct Follower {
    system: gio::DBusConnection,
    session: Option<gio::DBusConnection>,
    sender: channel::Sender<Told>,
    owned: bool,
    wanted: bool,
    claimed: Option<gio::SignalSubscription>,
}

impl Follower {
    fn reconsider(&mut self) {
        match (self.owned && self.wanted, self.claimed.is_some()) {
            (true, false) => self.claimed = claim(&self.system, &self.sender),
            (false, true) => {
                self.claimed = None;
                if self.owned {
                    release(&self.system);
                }
                let _ = self.sender.send(Told::Light(None));
            }
            _ => {}
        }
    }

    fn set_brightness(&self, level: f64) {
        let Some(session) = &self.session else {
            return;
        };
        session.call(
            Some(DAEMON),
            BRIGHTNESS_PATH,
            BRIGHTNESS,
            "SetBrightness",
            Some(&(level,).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
            move |reply| {
                if let Err(error) = reply {
                    debug!("the brightness was not set to {level}: {error}");
                }
            },
        );
    }
}

fn with_follower(change: impl FnOnce(&mut Follower)) {
    FOLLOWER.with_borrow_mut(|follower| {
        if let Some(follower) = follower {
            change(follower);
            follower.reconsider();
        }
    });
}

fn follow(
    context: &glib::MainContext,
    system: Option<&str>,
    session: Option<&str>,
    sender: channel::Sender<Told>,
) {
    let followed = context.with_thread_default(|| {
        let Some(system) = session::system_bus(system) else {
            return;
        };
        let session = session::bus(session);
        let main_loop = glib::MainLoop::new(Some(context), false);
        let ended = main_loop.clone();
        system.connect_closed(move |_, _, _| ended.quit());
        let _owners = system.subscribe_to_signal(
            Some(BUS),
            Some(BUS),
            Some("NameOwnerChanged"),
            Some(BUS_PATH),
            Some(SENSORS),
            gio::DBusSignalFlags::NONE,
            move |signal| {
                if let Some((_, _, owner)) = signal.parameters.get::<(String, String, String)>() {
                    with_follower(|follower| {
                        follower.owned = !owner.is_empty();
                        if !follower.owned {
                            follower.claimed = None;
                            let _ = follower.sender.send(Told::Light(None));
                        }
                    });
                }
            },
        );
        let told = sender.clone();
        let _brightness = session.as_ref().map(|session| {
            session.subscribe_to_signal(
                Some(DAEMON),
                Some(PROPERTIES),
                Some("PropertiesChanged"),
                Some(BRIGHTNESS_PATH),
                Some(BRIGHTNESS),
                gio::DBusSignalFlags::NONE,
                move |signal| {
                    let changed = glib::VariantDict::new(Some(&signal.parameters.child_value(1)));
                    if let Some(level) = changed.lookup::<f64>("Brightness").ok().flatten() {
                        let _ = told.send(Told::Brightness(level));
                    }
                },
            )
        });
        let has_owner = system
            .call_sync(
                Some(BUS),
                BUS_PATH,
                BUS,
                "NameHasOwner",
                Some(&(SENSORS,).to_variant()),
                Some(glib::VariantTy::new("(b)").expect("the reply's type")),
                gio::DBusCallFlags::NONE,
                -1,
                gio::Cancellable::NONE,
            )
            .ok()
            .and_then(|reply| reply.get::<(bool,)>());
        FOLLOWER.set(Some(Follower {
            system,
            session,
            sender,
            owned: has_owner == Some((true,)),
            wanted: false,
            claimed: None,
        }));
        main_loop.run();
        FOLLOWER.take();
    });
    if let Err(error) = followed {
        warn!("the light is not followed: {error}");
    }
}

fn sensor_property(bus: &gio::DBusConnection, name: &str) -> Option<glib::Variant> {
    bus.call_sync(
        Some(SENSORS),
        SENSORS_PATH,
        PROPERTIES,
        "Get",
        Some(&(SENSORS, name).to_variant()),
        Some(glib::VariantTy::new("(v)").expect("the reply's type")),
        gio::DBusCallFlags::NONE,
        -1,
        gio::Cancellable::NONE,
    )
    .ok()
    .and_then(|reply| reply.child_value(0).as_variant())
}

fn light(has: Option<bool>, level: Option<f64>) -> Option<f64> {
    has.filter(|has| *has).and(level)
}

fn claim(
    bus: &gio::DBusConnection,
    sender: &channel::Sender<Told>,
) -> Option<gio::SignalSubscription> {
    let has = Rc::new(Cell::new(None));
    let level = Cell::new(None);
    let told = sender.clone();
    let found = has.clone();
    let subscription = bus.subscribe_to_signal(
        Some(SENSORS),
        Some(PROPERTIES),
        Some("PropertiesChanged"),
        Some(SENSORS_PATH),
        Some(SENSORS),
        gio::DBusSignalFlags::NONE,
        move |signal| {
            let changed = glib::VariantDict::new(Some(&signal.parameters.child_value(1)));
            let has_now = changed.lookup::<bool>("HasAmbientLight").ok().flatten();
            let level_now = changed.lookup::<f64>("LightLevel").ok().flatten();
            if has_now.is_none() && level_now.is_none() {
                return;
            }
            if has_now.is_some() {
                found.set(has_now);
            }
            if level_now.is_some() {
                level.set(level_now);
            }
            let _ = told.send(Told::Light(light(found.get(), level.get())));
        },
    );
    let claimed = bus.call_sync(
        Some(SENSORS),
        SENSORS_PATH,
        SENSORS,
        "ClaimLight",
        None,
        None,
        gio::DBusCallFlags::NONE,
        -1,
        gio::Cancellable::NONE,
    );
    if let Err(error) = claimed {
        warn!("the light is not told: {error}");
        return None;
    }
    has.set(sensor_property(bus, "HasAmbientLight").and_then(|has| has.get::<bool>()));
    Some(subscription)
}

fn release(bus: &gio::DBusConnection) {
    let released = bus.call_sync(
        Some(SENSORS),
        SENSORS_PATH,
        SENSORS,
        "ReleaseLight",
        None,
        None,
        gio::DBusCallFlags::NONE,
        -1,
        gio::Cancellable::NONE,
    );
    if let Err(error) = released {
        debug!("the light sensor was not let go of: {error}");
    }
}

impl State {
    pub(crate) fn follow_light(&mut self, follower: glib::MainContext) {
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
        light.easing.offset = settings.offset;
        light.easing.lowest = settings.lowest;
        let Some(follower) = &light.follower else {
            return;
        };
        if std::mem::replace(&mut light.claimed, wanted) != wanted {
            follower.invoke(move || with_follower(|follower| follower.wanted = wanted));
            if !wanted {
                light.easing.lost();
                light.easing.asked.clear();
                if let Some(ease) = light.ease.take() {
                    self.loop_handle.remove(ease);
                }
            }
        }
        if wanted {
            self.ease_light();
        }
    }

    fn light_told(&mut self, told: Told) {
        debug!("{told:?}");
        let now = Instant::now();
        match told {
            Told::Light(Some(lux)) if self.light.claimed => self.light.easing.read(lux, now),
            Told::Light(_) => self.light.easing.lost(),
            Told::Brightness(level) => {
                if !self.light.claimed {
                    self.light.easing.told = Some(level);
                } else if let Some(offset) = self.light.easing.told(level, now) {
                    self.shell.desktop.auto_brightness.offset = offset;
                    self.keep_brightness_offset();
                }
                return;
            }
        }
        self.ease_light();
    }

    fn ease_light(&mut self) {
        if let Some(level) = self.light.easing.step(Instant::now()) {
            self.set_brightness(level);
        }
        if !self.light.easing.easing() || self.light.ease.is_some() {
            return;
        }
        let token = self.loop_handle.insert_source(
            Timer::from_duration(EASE_STEP),
            |_, (), state: &mut State| {
                if let Some(level) = state.light.easing.step(Instant::now()) {
                    state.set_brightness(level);
                }
                if state.light.easing.easing() {
                    TimeoutAction::ToDuration(EASE_STEP)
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

    fn set_brightness(&self, level: f64) {
        if let Some(follower) = &self.light.follower {
            follower.invoke(move || {
                FOLLOWER.with_borrow(|follower| {
                    if let Some(follower) = follower {
                        follower.set_brightness(level);
                    }
                });
            });
        }
    }

    fn keep_brightness_offset(&mut self) {
        if let Some(keep) = self.light.keep.take() {
            self.loop_handle.remove(keep);
        }
        let token = self.loop_handle.insert_source(
            Timer::from_duration(KEEP_AFTER),
            |_, (), state: &mut State| {
                state.light.keep = None;
                if let Some(settings) = &state.settings {
                    settings.keep_brightness_offset(state.shell.desktop.auto_brightness.offset);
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
        let asked = easing.step(now).expect("a level");
        assert_eq!(easing.told(asked, now), None, "its own level");
        let offset = easing.told(0.9, now).expect("an offset");
        assert!(offset > 0.0);
        assert!(!easing.easing(), "it stays where it was set");
        // The same light again calls for where it was set.
        easing.lost();
        easing.read(100.0, now);
        let target = easing.target().expect("a target");
        assert!((level(target) - 0.9).abs() < 1e-9);
    }

    #[test]
    fn a_level_told_again_is_not_one_set_by_hand() {
        let now = Instant::now();
        let mut easing = easing_at(100.0, now);
        easing.told = Some(0.1);
        let asked = easing.step(now).expect("a level");
        assert_eq!(easing.told(0.1, now), None, "the old one, asked pending");
        assert_eq!(easing.told(asked, now), None, "its own");
        assert_eq!(easing.told(asked, now), None, "its own, nothing pending");
        assert!(easing.offset.abs() < f64::EPSILON);
    }

    #[test]
    fn a_level_told_again_near_the_next_asked_for_leaves_it_waiting() {
        let now = Instant::now();
        let mut easing = easing_at(100.0, now);
        let asked = easing.step(now).expect("a level");
        easing.told = Some(asked - 0.005);
        assert_eq!(easing.told(asked - 0.005, now), None);
        assert_eq!(easing.asked, [asked]);
        assert_eq!(easing.told(asked, now), None);
        assert!(easing.asked.is_empty());
        assert!(easing.offset.abs() < f64::EPSILON);
    }

    #[test]
    fn the_first_level_told_with_one_on_its_way_is_the_old_one() {
        let now = Instant::now();
        let mut easing = easing_at(100.0, now);
        let asked = easing.step(now).expect("a level");
        assert_eq!(easing.told(asked + 0.3, now), None);
        assert_eq!(easing.told(asked, now), None);
        assert!(easing.offset.abs() < f64::EPSILON);
    }

    #[test]
    fn a_brightness_set_as_the_light_settles_stays_once_it_has() {
        let now = Instant::now();
        let mut easing = easing_at(10.0, now);
        let asked = easing.step(now).expect("a level");
        easing.told(asked, now);
        easing.read(1000.0, now);
        let moved = now + Duration::from_millis(300);
        easing.step(moved);
        easing.told(0.7, moved).expect("an offset");
        assert!(!easing.easing(), "it stays where it was set");
        assert_eq!(easing.step(moved + Duration::from_secs(30)), None);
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
