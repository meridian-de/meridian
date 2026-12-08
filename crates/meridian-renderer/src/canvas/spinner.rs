//! A spinner: a faint ring and an arc going round it clockwise, a turn
//! every 1.2 seconds, its start sweeping ahead and its end catching up,
//! each eased, every 2.65 half-turns.

use std::{
    f64::consts::{PI, TAU},
    time::{Duration, Instant},
};

use meridian_canvas::Spinner;

use super::{OutputElement, Painting, Spot, model::Pace, premultiplied, transform::Placing};
use crate::{
    geometry::{Physical, Rectangle},
    gpu::programs::spinner,
    rounded::unit_space,
    scene::{Draw, Element, Id},
};

/// The largest radius, in logical pixels.
const LARGEST: f64 = 32.0;
const TURN: Duration = Duration::from_millis(1200);
const START: f64 = PI * 0.35;
const SHORTEST: f64 = PI * 0.015;
const LONGEST: f64 = PI * 0.9;
const RESTING_ARC: [f32; 2] = [START as f32, (START + PI * 0.5) as f32];
const RESTING: f64 = PI * 0.9;
const EXTENDING: f64 = PI * 1.1;
const CONTRACTING: f64 = PI * 1.35;
const OVERLAPPING: f64 = PI * 0.7;
/// The turns after which the arc is back where it started, as many as
/// fit a whole number of its cycles.
const TURNS: u32 = 53;

const CYCLE: f64 = RESTING + EXTENDING + CONTRACTING - OVERLAPPING;

fn eased(t: f64) -> f64 {
    -((PI * t).cos() - 1.0) / 2.0
}

fn start_of_arc(turned: f64) -> f64 {
    let along = turned % CYCLE;
    let t = if along > EXTENDING {
        1.0
    } else {
        eased(along / EXTENDING)
    };
    SHORTEST + (LONGEST - SHORTEST) * t - along * LONGEST / CYCLE
}

fn end_of_arc(turned: f64) -> f64 {
    let along = turned % CYCLE;
    let t = if along < EXTENDING - OVERLAPPING {
        0.0
    } else if along > CYCLE - RESTING {
        1.0
    } else {
        eased((along - EXTENDING + OVERLAPPING) / CONTRACTING)
    };
    (LONGEST - SHORTEST) * t - along * LONGEST / CYCLE
}

/// Accumulated spin progress so changing motion speed does not jump the arc.
#[derive(Debug, Clone, Copy)]
pub struct SpinnerClock {
    elapsed: f64,
    at: Instant,
}

impl SpinnerClock {
    pub fn start(now: Instant) -> Self {
        Self {
            elapsed: 0.0,
            at: now,
        }
    }

    pub fn advance(&mut self, now: Instant, pace: Pace) {
        self.elapsed = self.elapsed_at(now, pace);
        self.at = now;
    }

    pub fn elapsed_at(self, now: Instant, pace: Pace) -> f64 {
        if !moves(pace) {
            return self.elapsed;
        }
        let lap = (TURN * TURNS).as_secs_f64();
        let delta = now.saturating_duration_since(self.at).as_secs_f64() * pace.speed;
        (self.elapsed + delta) % lap
    }
}

pub(super) fn moves(pace: Pace) -> bool {
    !pace.reduced && pace.speed.is_finite() && pace.speed > 0.0
}

fn arc_at(elapsed: f64, pace: Pace) -> [f32; 2] {
    if !moves(pace) {
        return RESTING_ARC;
    }
    let lap = (TURN * TURNS).as_secs_f64();
    let turned = (elapsed % lap) / TURN.as_secs_f64() * TAU;
    let at = |ahead: f64| (turned + ahead + START).rem_euclid(TAU) as f32;
    [at(end_of_arc(turned)), at(start_of_arc(turned))]
}

pub(super) fn element(
    id: Id,
    shown: &Spinner,
    clock: SpinnerClock,
    pace: Pace,
    placing: Placing,
    spot: Spot,
    painting: Painting<'_>,
) -> Option<OutputElement> {
    let area = placing.rect(shown.rect);
    let largest = LARGEST * placing.scale.0.min(placing.scale.1);
    let radius = (area.size.w.min(area.size.h) / 2.0).floor().min(largest);
    let width = radius / 4.0;
    if radius <= 0.0 || shown.color[3] <= 0.0 {
        return None;
    }
    let scale = spot.scale.x.min(spot.scale.y);
    let exact = spot.exact(area);
    let centre = (
        (exact.loc.x + exact.size.w / 2.0).round(),
        (exact.loc.y + exact.size.h / 2.0).round(),
    );
    // A pixel past the ring all round, for its blended edge.
    let reach = (radius * scale).ceil() as i32 + 1;
    let geometry = Rectangle::<i32, Physical>::new(
        (centre.0 as i32 - reach, centre.1 as i32 - reach).into(),
        (reach * 2, reach * 2).into(),
    );
    let params = spinner::Params {
        color: premultiplied(shown.color, painting),
        shape_size: [geometry.size.w as f32, geometry.size.h as f32],
        radius: ((radius - width / 2.0) * scale) as f32,
        width: (width * scale) as f32,
        arc: arc_at(clock.elapsed_at(painting.now, pace), pace),
    };
    Some(Element::new(
        id,
        geometry,
        Draw::effect(&spinner::SHADER, &params, unit_space()),
    ))
}

#[cfg(test)]
mod tests {
    use std::{
        f64::consts::TAU,
        time::{Duration, Instant},
    };

    use super::{
        CYCLE, LONGEST, Pace, RESTING_ARC, SHORTEST, SpinnerClock, TURNS, arc_at, end_of_arc,
        moves, start_of_arc,
    };

    #[test]
    fn the_arc_is_never_shorter_or_longer_than_it_may_be() {
        for step in 0..2000 {
            let turned = f64::from(step) * CYCLE / 1000.0;
            let length = start_of_arc(turned) - end_of_arc(turned);
            assert!(
                (SHORTEST - 1e-9..=LONGEST + 1e-9).contains(&length),
                "{length} at {turned}"
            );
        }
    }

    #[test]
    fn the_arc_is_where_it_began_after_its_lap() {
        let lap = f64::from(TURNS) * TAU;
        for (began, lapped) in [
            (start_of_arc(0.0), start_of_arc(lap)),
            (end_of_arc(0.0), end_of_arc(lap)),
        ] {
            assert!((began - lapped).abs() < 1e-6, "{began} and {lapped}");
        }
    }

    #[test]
    fn spinner_respects_pace_speed_and_rests_under_reduced_or_disabled_motion() {
        let assert_arc = |actual: [f32; 2], expected: [f32; 2]| {
            assert!(
                (actual[0] - expected[0]).abs() < 1e-6 && (actual[1] - expected[1]).abs() < 1e-6,
                "{actual:?} != {expected:?}"
            );
        };
        let t0 = Instant::now();
        let half = t0 + Duration::from_millis(300);
        let full = t0 + Duration::from_millis(600);
        let clock = SpinnerClock::start(t0);
        let fast = Pace {
            speed: 2.0,
            reduced: false,
        };
        assert_arc(
            arc_at(clock.elapsed_at(half, fast), fast),
            arc_at(clock.elapsed_at(full, Pace::default()), Pace::default()),
        );
        assert!(moves(fast));

        let reduced = Pace {
            speed: 1.0,
            reduced: true,
        };
        assert!(!moves(reduced));
        assert_arc(
            arc_at(clock.elapsed_at(full, reduced), reduced),
            RESTING_ARC,
        );

        let off = Pace {
            speed: f64::INFINITY,
            reduced: false,
        };
        assert!(!moves(off));
        assert_arc(arc_at(clock.elapsed_at(full, off), off), RESTING_ARC);
    }

    #[test]
    fn changing_spinner_speed_preserves_phase_without_jumping() {
        let t0 = Instant::now();
        let t1 = t0 + Duration::from_millis(400);
        let t2 = t1 + Duration::from_millis(200);
        let normal = Pace::default();
        let fast = Pace {
            speed: 2.0,
            reduced: false,
        };
        let mut clock = SpinnerClock::start(t0);
        let before = arc_at(clock.elapsed_at(t1, normal), normal);
        clock.advance(t1, normal);
        let right_after = arc_at(clock.elapsed_at(t1, fast), fast);
        assert!(
            (before[0] - right_after[0]).abs() < 1e-6 && (before[1] - right_after[1]).abs() < 1e-6,
            "arc jumped on speed change: {before:?} -> {right_after:?}"
        );
        let expected = arc_at(0.8, normal);
        let actual = arc_at(clock.elapsed_at(t2, fast), fast);
        assert!(
            (actual[0] - expected[0]).abs() < 1e-6 && (actual[1] - expected[1]).abs() < 1e-6,
            "{actual:?} != {expected:?}"
        );
    }
}
