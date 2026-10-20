//! How things in Meridian move: on springs, which carry the speed a thing
//! has into where it is sent next, so that turning it back half way, or
//! letting go of it with the fingers, leaves no jolt. The compositor and the
//! shell take their springs from here, to move alike; with `gtk`, the
//! shell, the lock screen and the polkit agent their driver too.

mod leap;
mod shake;
mod sweep;
mod wave;
#[cfg(feature = "gtk")]
mod widget;

pub use leap::Leap;
pub use shake::{SHAKE, SWING, SWINGS, Shake};
pub use sweep::Sweep;
pub use wave::{Sine, Wave};
#[cfg(feature = "gtk")]
pub use widget::{Fade, Sprung, add_timed_style, lingers, reduced, speed, travelling};

use std::{
    f64::consts::TAU,
    time::{Duration, Instant},
};

const NEAR: f64 = 0.001;

/// A type a drag offers beside what it carries when what nothing takes is
/// thrown away, as an app dragged off a dock is: its icon then fades where
/// it is let go, and does not go back where it was taken from.
pub const THROWN_AWAY: &str = "application/x-meridian-thrown-away";

/// The curve a CSS transition [`Spring::css_millis`] long follows to move
/// as the spring does, fitted to within 1% of the way.
pub const CSS_CURVE: &str = "cubic-bezier(0.2, 0.05, 0.15, 1)";

/// A spring pulling a value to where it goes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spring {
    /// How long it seems to take, in seconds: one swing of it undamped. It
    /// settles in about one and a half of this, and from rest never goes
    /// past its end.
    pub response: f64,
}

impl Spring {
    /// What answers the pointer: hovering, pressing, a small thing changing.
    pub const QUICK: Self = Self::new(0.2);
    /// Menus, popups and what leaves.
    pub const SWIFT: Self = Self::new(0.3);
    /// Windows, cards and the desktop itself.
    pub const SMOOTH: Self = Self::new(0.4);
    /// What takes the whole screen.
    pub const SLOW: Self = Self::new(0.6);

    pub const fn new(response: f64) -> Self {
        Self { response }
    }

    /// How stiff it is with a mass of 1, critically damped: what a toolkit's
    /// own springs are given to move as this does.
    pub fn stiffness(self) -> f64 {
        (TAU / self.response).powi(2)
    }

    /// How long a CSS transition on [`CSS_CURVE`] runs to move as this
    /// does, in milliseconds: from rest, it is 99% of the way there then.
    pub const fn css_millis(self) -> u64 {
        (self.response * 1060.0 + 0.5) as u64
    }

    /// As it is at `speed` times the usual pace; there at once at an
    /// infinite one.
    #[must_use]
    pub fn at_speed(self, speed: f64) -> Self {
        Self {
            response: self.response / speed.max(0.01),
        }
    }

    /// How far from its end a value is, and how fast it goes, `after`
    /// seconds of starting `away` from it at `velocity` a second.
    pub fn after(self, away: f64, velocity: f64, after: f64) -> (f64, f64) {
        if self.response <= 0.0 {
            return (0.0, 0.0);
        }
        let pull = TAU / self.response;
        let decay = (-pull * after).exp();
        let drift = velocity + pull * away;
        (
            (away + drift * after) * decay,
            (velocity - pull * drift * after) * decay,
        )
    }

    fn within(self, away: f64, velocity: f64, after: f64) -> f64 {
        let pull = TAU / self.response;
        (away.abs() + (velocity + pull * away).abs() * after) * (-pull * after).exp()
    }

    fn reach(self, away: f64, velocity: f64) -> f64 {
        away.abs() + velocity.abs() * self.response / TAU
    }

    fn settling(self, away: f64, velocity: f64) -> Duration {
        let reach = self.reach(away, velocity);
        if self.response <= 0.0 || reach == 0.0 {
            return Duration::ZERO;
        }
        let step = self.response / 16.0;
        let mut after = step;
        while self.within(away, velocity, after) > NEAR * reach && after < self.response * 20.0 {
            after += step;
        }
        Duration::from_secs_f64(after)
    }
}

/// A value on its way to where it was last sent.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Animated {
    spring: Spring,
    to: f64,
    away: f64,
    velocity: f64,
    start: Instant,
    length: Duration,
}

impl Default for Animated {
    fn default() -> Self {
        Self::at(0.0)
    }
}

impl Animated {
    /// Resting at `value`.
    pub fn at(value: f64) -> Self {
        Self {
            spring: Spring::SMOOTH,
            to: value,
            away: 0.0,
            velocity: 0.0,
            start: Instant::now(),
            length: Duration::ZERO,
        }
    }

    /// Sent to `to` on `spring` from wherever it is at `now`, keeping the
    /// speed it has.
    #[must_use]
    pub fn toward(self, to: f64, spring: Spring, now: Instant) -> Self {
        Self::let_go(self.value(now), self.velocity(now), to, spring, now)
    }

    /// Let go at `value` going `velocity` a second, and pulled to `to`.
    pub fn let_go(value: f64, velocity: f64, to: f64, spring: Spring, now: Instant) -> Self {
        let away = value - to;
        Self {
            spring,
            to,
            away,
            velocity,
            start: now,
            length: spring.settling(away, velocity),
        }
    }

    /// Let go as [`Self::let_go`], and slowed at once to the most that
    /// brings it to `to` without going past: what goes past and comes back
    /// looks late.
    pub fn landing(value: f64, velocity: f64, to: f64, spring: Spring, now: Instant) -> Self {
        let away = value - to;
        let most = || TAU / spring.response * away.abs();
        let velocity = if away < 0.0 {
            velocity.min(most())
        } else if away > 0.0 {
            velocity.max(-most())
        } else {
            0.0
        };
        Self::let_go(value, velocity, to, spring, now)
    }

    pub fn target(&self) -> f64 {
        self.to
    }

    pub fn value(&self, now: Instant) -> f64 {
        self.to + self.moving(now).0
    }

    /// In what it is measured in a second.
    pub fn velocity(&self, now: Instant) -> f64 {
        self.moving(now).1
    }

    /// When it comes to rest.
    pub fn ends(&self) -> Instant {
        self.start + self.length
    }

    /// Whether it has come to rest where it goes.
    pub fn done(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.start) >= self.length
    }

    /// Whether from `now` on it stays within `share` of how far it had to
    /// go: sooner than it is done, for what need not be as near.
    pub fn near(&self, now: Instant, share: f64) -> bool {
        if self.done(now) {
            return true;
        }
        let after = now.saturating_duration_since(self.start).as_secs_f64();
        after >= self.spring.response / TAU
            && self.spring.within(self.away, self.velocity, after)
                <= share * self.spring.reach(self.away, self.velocity)
    }

    fn moving(&self, now: Instant) -> (f64, f64) {
        if self.done(now) {
            return (0.0, 0.0);
        }
        self.spring.after(
            self.away,
            self.velocity,
            now.saturating_duration_since(self.start).as_secs_f64(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn later(start: Instant, seconds: f64) -> Instant {
        start + Duration::from_secs_f64(seconds)
    }

    #[test]
    fn a_spring_never_passes_its_end_from_rest() {
        let start = Instant::now();
        let value = Animated::at(0.0).toward(100.0, Spring::SMOOTH, start);
        let mut last = 0.0;
        for step in 1..200 {
            let now = later(start, f64::from(step) * 0.005);
            let at = value.value(now);
            assert!(at >= last - 1e-9 && at <= 100.0, "{at} after {last}");
            last = at;
        }
        assert!((last - 100.0).abs() < f64::EPSILON, "{last}");
    }

    #[test]
    fn let_go_fast_near_its_end_it_passes_it_unless_it_is_to_land_there() {
        let start = Instant::now();
        let furthest = |value: Animated| {
            (0..400)
                .map(|step| value.value(later(start, f64::from(step) * 0.005)))
                .fold(0.0, f64::max)
        };
        let thrown = Animated::let_go(0.8, 12.0, 1.0, Spring::SMOOTH, start);
        assert!(furthest(thrown) > 1.01, "{}", furthest(thrown));
        let landing = Animated::landing(0.8, 12.0, 1.0, Spring::SMOOTH, start);
        assert!(furthest(landing) <= 1.0, "{}", furthest(landing));
        assert!((landing.value(start) - 0.8).abs() < 1e-9);
        // Still on its way as fast as that allows, and the other way too.
        assert!(landing.velocity(start) > 3.0, "{}", landing.velocity(start));
        let back = Animated::landing(0.2, -12.0, 0.0, Spring::SMOOTH, start);
        let least = (0..400)
            .map(|step| back.value(later(start, f64::from(step) * 0.005)))
            .fold(1.0, f64::min);
        assert!(least >= 0.0 && back.velocity(start) < -3.0, "{least}");
        // Slower than that, it is let go as it is.
        let slow = Animated::landing(0.4, 3.0, 1.0, Spring::SMOOTH, start);
        assert!((slow.velocity(start) - 3.0).abs() < 1e-9);
    }

    #[test]
    fn it_is_most_of_the_way_well_before_its_response_is_up() {
        let start = Instant::now();
        let value = Animated::at(0.0).toward(1.0, Spring::SMOOTH, start);
        let at = value.value(later(start, Spring::SMOOTH.response * 0.75));
        assert!(at > 0.94, "{at}");
        assert!(!value.done(later(start, Spring::SMOOTH.response)));
        assert!(value.done(later(start, Spring::SMOOTH.response * 2.0)));
    }

    #[test]
    fn sent_elsewhere_half_way_it_keeps_its_place_and_its_speed() {
        let start = Instant::now();
        let value = Animated::at(0.0).toward(100.0, Spring::SMOOTH, start);
        let turn = later(start, 0.08);
        let (at, speed) = (value.value(turn), value.velocity(turn));
        assert!(speed > 100.0, "{speed}");
        let back = value.toward(0.0, Spring::SMOOTH, turn);
        assert!((back.value(turn) - at).abs() < 1e-9);
        assert!((back.velocity(turn) - speed).abs() < 1e-9);
        // Still going the way it was for a moment, before it turns.
        assert!(back.value(later(turn, 0.01)) > at);
        assert!(back.done(later(turn, 2.0)));
    }

    #[test]
    fn let_go_faster_it_gets_near_sooner() {
        let start = Instant::now();
        let near = |velocity: f64| {
            let value = Animated::let_go(0.3, velocity, 1.0, Spring::SMOOTH, start);
            (1..400)
                .map(|step| f64::from(step) * 0.005)
                .find(|&after| value.value(later(start, after)) > 0.9)
                .unwrap()
        };
        assert!(near(4.0) < near(0.0), "{} then {}", near(4.0), near(0.0));
    }

    #[test]
    fn speed_shortens_a_spring() {
        let start = Instant::now();
        let usual = Animated::at(0.0).toward(1.0, Spring::SMOOTH, start);
        let doubled = Animated::at(0.0).toward(1.0, Spring::SMOOTH.at_speed(2.0), start);
        let after = later(start, 0.1);
        assert!(doubled.value(after) > usual.value(after));
        assert!(
            (doubled.value(after) - usual.value(later(start, 0.2))).abs() < 1e-9,
            "twice as fast is as far in half the time"
        );
    }

    #[test]
    fn it_is_near_its_end_before_it_is_done() {
        let start = Instant::now();
        let value = Animated::at(0.0).toward(1.0, Spring::QUICK, start);
        assert!(!value.near(later(start, 0.1), 0.01));
        let nearly = later(start, 0.22);
        assert!(value.near(nearly, 0.01) && !value.done(nearly));
        assert!((value.value(nearly) - 1.0).abs() < 0.01);
        // Thrown from its end, it has yet to go out and come back.
        let thrown = Animated::let_go(1.0, 10.0, 1.0, Spring::QUICK, start);
        assert!(!thrown.near(later(start, 0.001), 0.01));
        assert!(thrown.near(later(start, 0.3), 0.01));
    }

    #[test]
    fn a_value_at_rest_sent_where_it_is_stays_done() {
        let start = Instant::now();
        let value = Animated::at(5.0).toward(5.0, Spring::QUICK, start);
        assert!(value.done(start));
        assert!((value.value(start) - 5.0).abs() < f64::EPSILON);
    }
}
