//! A line too long for its room slides to its end and back, waiting a
//! while at each end, for as long as it is too long.

use std::{
    f64::consts::PI,
    time::{Duration, Instant},
};

/// A value going between where it rests and as far again as its span.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sweep {
    from: f64,
    to: f64,
    span: f64,
    start: Instant,
    travel: Duration,
    wait: Duration,
}

impl Sweep {
    /// Sweeping between `to` and `to + span` from `now`, waiting `wait`
    /// seconds at each end and crossing in `travel`, at `speed` times that
    /// pace: at rest on `to` at once at an infinite one. The first wait is
    /// spent coming from `value` to `to`.
    pub fn new(
        value: f64,
        to: f64,
        span: f64,
        (travel, wait): (f64, f64),
        now: Instant,
        speed: f64,
    ) -> Self {
        let paced = |seconds: f64| Duration::from_secs_f64(seconds.max(0.0) / speed.max(0.01));
        Self {
            from: value,
            to,
            span,
            start: now,
            travel: paced(travel),
            wait: paced(wait),
        }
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
        self.travel.is_zero().then_some(self.start)
    }

    fn moving(&self, now: Instant) -> (f64, f64) {
        let (travel, wait) = (self.travel.as_secs_f64(), self.wait.as_secs_f64());
        if travel <= 0.0 {
            return (self.to, 0.0);
        }
        let elapsed = now.saturating_duration_since(self.start).as_secs_f64();
        if elapsed < wait {
            let (eased, slope) = eased(elapsed / wait);
            let gap = self.to - self.from;
            return (self.from + gap * eased, gap * slope / wait);
        }
        let into = elapsed % (2.0 * (wait + travel));
        let (share, pace) = if into < wait {
            (0.0, 0.0)
        } else if into < wait + travel {
            ((into - wait) / travel, 1.0 / travel)
        } else if into < 2.0 * wait + travel {
            (1.0, 0.0)
        } else {
            (1.0 - (into - 2.0 * wait - travel) / travel, -1.0 / travel)
        };
        let (eased, slope) = eased(share);
        (self.to + self.span * eased, self.span * slope * pace)
    }
}

fn eased(share: f64) -> (f64, f64) {
    (
        0.5 - 0.5 * (share * PI).cos(),
        0.5 * PI * (share * PI).sin(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn later(start: Instant, seconds: f64) -> Instant {
        start + Duration::from_secs_f64(seconds)
    }

    #[test]
    fn a_sweep_waits_at_each_end_and_crosses_between_them_over_and_over() {
        let start = Instant::now();
        let sweep = Sweep::new(0.0, 0.0, -40.0, (2.0, 1.0), start, 1.0);
        for (seconds, at) in [
            (0.5, 0.0),
            (2.0, -20.0),
            (3.5, -40.0),
            (5.0, -20.0),
            (6.5, 0.0),
            (8.0, -20.0),
        ] {
            let value = sweep.value(later(start, seconds));
            assert!((value - at).abs() < 1e-6, "{value} at {seconds} s");
        }
        assert!(sweep.velocity(later(start, 3.5)).abs() < 1e-9);
        assert!((sweep.velocity(later(start, 2.0)) + 40.0 * PI / 4.0).abs() < 1e-6);
    }

    #[test]
    fn a_sweep_comes_to_where_it_rests_over_its_first_wait() {
        let start = Instant::now();
        let sweep = Sweep::new(-12.0, 0.0, -40.0, (2.0, 1.0), start, 1.0);
        assert!((sweep.value(start) + 12.0).abs() < 1e-9);
        assert!((sweep.value(later(start, 0.5)) + 6.0).abs() < 1e-6);
        assert!(sweep.value(later(start, 1.0)).abs() < 1e-6);
    }

    #[test]
    fn a_sweep_at_an_infinite_pace_rests_where_it_starts_from() {
        let start = Instant::now();
        let sweep = Sweep::new(-12.0, 0.0, -40.0, (2.0, 1.0), start, f64::INFINITY);
        assert!(sweep.value(later(start, 3.0)).abs() < f64::EPSILON);
        assert_eq!(sweep.ends(), Some(start));
        let going = Sweep::new(-12.0, 0.0, -40.0, (2.0, 1.0), start, 1.0);
        assert_eq!(going.ends(), None);
    }
}
