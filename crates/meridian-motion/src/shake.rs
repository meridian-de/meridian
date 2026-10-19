//! A refusal shakes what was refused as a head shakes no: out one way, back
//! across and out the other, each swing smaller, at rest where it was.

use std::time::{Duration, Instant};

/// How long a shake takes at the usual pace.
pub const SHAKE: Duration = Duration::from_millis(450);

/// The first swing of what is refused, in logical pixels: to the left.
pub const SWING: f64 = -12.0;

/// When each swing is furthest out, as a share of the shake, and how far,
/// as a share of the first; it eases in and out on the way to each.
pub const SWINGS: [(f64, f64); 6] = [
    (0.15, 1.0),
    (0.35, -10.0 / 12.0),
    (0.55, 7.0 / 12.0),
    (0.75, -4.0 / 12.0),
    (0.9, 2.0 / 12.0),
    (1.0, 0.0),
];

/// A value shaking about where it comes to rest.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shake {
    from: f64,
    to: f64,
    swing: f64,
    start: Instant,
    length: Duration,
}

impl Shake {
    /// Shaking from `value` about `to`, out to `to + swing` first, from
    /// `now` at `speed` times the usual pace: at rest at once at an
    /// infinite one.
    pub fn new(value: f64, to: f64, swing: f64, now: Instant, speed: f64) -> Self {
        Self {
            from: value,
            to,
            swing,
            start: now,
            length: SHAKE.div_f64(speed.max(0.01)),
        }
    }

    pub fn value(&self, now: Instant) -> f64 {
        self.moving(now).0
    }

    /// In what it is measured in a second.
    pub fn velocity(&self, now: Instant) -> f64 {
        self.moving(now).1
    }

    /// When it comes to rest.
    pub fn ends(&self) -> Instant {
        self.start + self.length
    }

    pub fn done(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.start) >= self.length
    }

    fn moving(&self, now: Instant) -> (f64, f64) {
        if self.done(now) {
            return (self.to, 0.0);
        }
        let length = self.length.as_secs_f64();
        let along = now.saturating_duration_since(self.start).as_secs_f64() / length;
        let (mut at, mut was) = (0.0, self.from);
        for (when, share) in SWINGS {
            let out = self.to + self.swing * share;
            if along < when {
                let (eased, slope) = eased_in_out((along - at) / (when - at));
                let span = out - was;
                return (was + span * eased, span * slope / ((when - at) * length));
            }
            (at, was) = (when, out);
        }
        (self.to, 0.0)
    }
}

fn eased_in_out(x: f64) -> (f64, f64) {
    const X1: f64 = 0.42;
    const X2: f64 = 0.58;
    let across =
        |u: f64| 3.0 * (1.0 - u) * (1.0 - u) * u * X1 + 3.0 * (1.0 - u) * u * u * X2 + u * u * u;
    // Never below 0.87 between its ends, so Newton's steps close in fast.
    let slope = |u: f64| {
        3.0 * ((1.0 - u) * (1.0 - u) * X1 + 2.0 * (1.0 - u) * u * (X2 - X1) + u * u * (1.0 - X2))
    };
    let mut u = x;
    for _ in 0..8 {
        u = (u - (across(u) - x) / slope(u)).clamp(0.0, 1.0);
    }
    (u * u * (3.0 - 2.0 * u), 6.0 * u * (1.0 - u) / slope(u))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn later(start: Instant, seconds: f64) -> Instant {
        start + Duration::from_secs_f64(seconds)
    }

    #[test]
    fn a_shake_swings_out_as_far_as_each_swing_goes_and_comes_to_rest() {
        let start = Instant::now();
        let shake = Shake::new(5.0, 5.0, SWING, start, 1.0);
        for (when, share) in SWINGS {
            let at = shake.value(later(start, when * SHAKE.as_secs_f64() - 1e-9));
            assert!((at - (5.0 + SWING * share)).abs() < 1e-3, "{at} at {when}");
        }
        assert!(shake.done(start + SHAKE));
        assert!((shake.value(start + SHAKE) - 5.0).abs() < f64::EPSILON);
        assert!(shake.velocity(start).abs() < 1e-9);
    }

    #[test]
    fn a_shake_goes_no_further_out_than_its_swings() {
        let start = Instant::now();
        let shake = Shake::new(0.0, 0.0, SWING, start, 1.0);
        let mut last = 0.0;
        for step in 1..=450 {
            let now = later(start, f64::from(step) / 1000.0);
            let at = shake.value(now);
            assert!(at.abs() <= SWING.abs() + 1e-9, "{at} at {step} ms");
            // What it moved over the millisecond is what its velocity said.
            let moved = (at - last) * 1000.0;
            let said = shake.velocity(later(start, (f64::from(step) - 0.5) / 1000.0));
            assert!(
                (moved - said).abs() < 1.0 + said.abs() * 0.01,
                "{moved} and {said}"
            );
            last = at;
        }
    }

    #[test]
    fn faster_a_shake_is_shorter_and_at_an_infinite_pace_none() {
        let start = Instant::now();
        assert_eq!(
            Shake::new(0.0, 0.0, SWING, start, 2.0).ends(),
            start + SHAKE / 2
        );
        let none = Shake::new(3.0, 0.0, SWING, start, f64::INFINITY);
        assert!(none.done(start));
        assert!(none.value(start).abs() < f64::EPSILON);
    }

    #[test]
    fn eased_in_and_out_it_starts_and_ends_at_rest() {
        assert_eq!(eased_in_out(0.0), (0.0, 0.0));
        let (end, slope) = eased_in_out(1.0);
        assert!((end - 1.0).abs() < 1e-12 && slope.abs() < 1e-12);
        let (middle, _) = eased_in_out(0.5);
        assert!((middle - 0.5).abs() < 1e-9);
    }
}
