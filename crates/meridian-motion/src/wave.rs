//! What plays shows bars rising and falling as sound does: each the sum of
//! a few sines, going on for as long as it plays.

use std::time::Instant;

/// How fast a wave takes over from where the value was, per second.
const TAKE_OVER: f64 = 10.0;

/// One sine of a wave: its frequency in radians a second, how far it goes
/// either way, and where it starts, in radians.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sine {
    pub frequency: f64,
    pub amplitude: f64,
    pub phase: f64,
}

/// A value going about where it rests as the sum of its sines.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Wave {
    to: f64,
    swing: f64,
    sines: [Sine; 3],
    gap: f64,
    start: Instant,
    speed: f64,
}

impl Wave {
    /// Going about `to` from `now`, out to `to + swing` times the sum of
    /// `sines`, at `speed` times their pace: at rest on `to` at an infinite
    /// one. It takes over from `value` within its first few tenths of a
    /// second.
    pub fn new(
        value: f64,
        to: f64,
        swing: f64,
        sines: [Sine; 3],
        now: Instant,
        speed: f64,
    ) -> Self {
        let mut wave = Self {
            to,
            swing,
            sines,
            gap: 0.0,
            start: now,
            speed,
        };
        wave.gap = value - wave.moving(now).0;
        wave
    }

    pub fn value(&self, now: Instant) -> f64 {
        self.moving(now).0
    }

    /// In what it is measured in a second.
    pub fn velocity(&self, now: Instant) -> f64 {
        self.moving(now).1
    }

    /// When it comes to rest: at once at an infinite pace, else never.
    pub fn ends(&self) -> Option<Instant> {
        (!self.speed.is_finite()).then_some(self.start)
    }

    fn moving(&self, now: Instant) -> (f64, f64) {
        if !self.speed.is_finite() {
            return (self.to, 0.0);
        }
        let time = now.saturating_duration_since(self.start).as_secs_f64() * self.speed;
        let (sum, slope) = self.sines.iter().fold((0.0, 0.0), |(sum, slope), sine| {
            let angle = sine.frequency * time + sine.phase;
            (
                sum + sine.amplitude * angle.sin(),
                slope + sine.amplitude * sine.frequency * angle.cos(),
            )
        });
        let left = (-TAKE_OVER * time).exp();
        (
            self.to + self.swing * sum + self.gap * left,
            (self.swing * slope - TAKE_OVER * self.gap * left) * self.speed,
        )
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    const SINES: [Sine; 3] = [
        Sine {
            frequency: 2.0,
            amplitude: 0.5,
            phase: 0.0,
        },
        Sine {
            frequency: 3.0,
            amplitude: 0.25,
            phase: 1.0,
        },
        Sine {
            frequency: 0.0,
            amplitude: 0.0,
            phase: 0.0,
        },
    ];

    fn later(start: Instant, seconds: f64) -> Instant {
        start + Duration::from_secs_f64(seconds)
    }

    fn sum(seconds: f64) -> f64 {
        0.5 * (2.0 * seconds).sin() + 0.25 * (3.0 * seconds + 1.0).sin()
    }

    #[test]
    fn a_wave_goes_about_where_it_rests_as_its_sines_add_up() {
        let start = Instant::now();
        let wave = Wave::new(10.0 + 4.0 * sum(0.0), 10.0, 4.0, SINES, start, 1.0);
        for seconds in [0.0, 0.3, 1.7, 100.0] {
            let value = wave.value(later(start, seconds));
            assert!(
                (value - (10.0 + 4.0 * sum(seconds))).abs() < 1e-6,
                "{value}"
            );
        }
    }

    #[test]
    fn a_wave_takes_over_from_where_the_value_was() {
        let start = Instant::now();
        let wave = Wave::new(0.0, 10.0, 4.0, SINES, start, 1.0);
        assert!(wave.value(start).abs() < 1e-9);
        let settled = wave.value(later(start, 1.0)) - (10.0 + 4.0 * sum(1.0));
        assert!(settled.abs() < 1e-3, "{settled}");
    }

    #[test]
    fn a_wave_at_an_infinite_pace_rests_where_it_goes_about() {
        let start = Instant::now();
        let wave = Wave::new(0.0, 10.0, 4.0, SINES, start, f64::INFINITY);
        assert!((wave.value(later(start, 1.0)) - 10.0).abs() < f64::EPSILON);
        assert_eq!(wave.ends(), Some(start));
        assert_eq!(Wave::new(0.0, 10.0, 4.0, SINES, start, 1.0).ends(), None);
    }
}
