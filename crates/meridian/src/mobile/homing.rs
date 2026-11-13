//! A finger taking a Mobile display's app switcher open: while it moves on,
//! the app under it shrinks with it alone, on its way home; once it rests,
//! the rest of the switcher comes in. Let go far up the display, home
//! shows, rested or not; let go resting, the switcher stays open; let go
//! moving up, or past halfway without going back down, home shows; else
//! the app comes back. Whether it rests is told by its speed, as both
//! phone systems tell it.

use std::time::{Duration, Instant};

use calloop::timer::{TimeoutAction, Timer};
use tracing::warn;

use crate::{
    geometry::{Logical, Point},
    shell::output_area,
    state::State,
};

const RESTING: f64 = 0.0285;
/// The first time, a finger slowed down to under this speed, and to less
/// than `SLOWING` of the speed before, rests.
const SLOWED: f64 = 0.285;
const SLOWING: f64 = 0.6;
const MOVING_ON: f64 = 1.4;
/// Unmoved this long, a finger rests. A touchscreen tells nothing while a
/// finger stays put, so this stands for the two speeds under `RESTING` a
/// still finger told over and over gives: its speed is taken over the last
/// 1/24 s, and a report of a 120 Hz screen after that.
const UNMOVED: Duration = Duration::from_millis(50);
/// Let go going up at least this fast, a finger that is not resting goes
/// home.
pub(crate) const FLUNG: f64 = 0.5;
const HOME_LINE: f64 = 0.6;

#[derive(Debug)]
pub(crate) struct Homing {
    started: Instant,
    moved: Instant,
    speed: Option<f64>,
    pub(crate) rests: bool,
    rested: bool,
    line: f64,
    pub(crate) past: bool,
}

impl Homing {
    fn new(now: Instant, line: f64) -> Self {
        Self {
            started: now,
            moved: now,
            speed: None,
            rests: false,
            rested: false,
            line,
            past: false,
        }
    }

    fn shows(&self) -> bool {
        self.rests && !self.past
    }

    fn moved(&mut self, speed: f64, now: Instant) -> bool {
        self.moved = now;
        let Some(before) = self.speed.replace(speed) else {
            return self.rests;
        };
        let (fast, was) = (speed.abs(), before.abs());
        self.rests = if self.rests {
            fast < MOVING_ON || was < MOVING_ON
        } else if speed.signum() != before.signum() {
            false
        } else {
            (fast < RESTING && was < RESTING)
                || (!self.rested && fast < was * SLOWING && fast < SLOWED)
        };
        self.rested |= self.rests;
        self.rests
    }

    fn unmoved(&mut self, now: Instant) -> bool {
        if !self.rests && now >= self.moved + UNMOVED {
            self.rests = true;
            self.rested = true;
            return true;
        }
        false
    }
}

impl State {
    pub(crate) fn start_homing(&mut self, now: Instant) {
        let Some(output) = self.current_output().filter(|output| {
            self.shell
                .overview
                .as_ref()
                .is_some_and(|overview| overview.switcher(output))
        }) else {
            return;
        };
        let line = HOME_LINE * f64::from(output_area(&output).size.h);
        let Some(swipe) = self.swipe.as_mut() else {
            return;
        };
        swipe.homing = Some(Homing::new(now, line));
        self.overview_others(false, None);
        let timer = self.loop_handle.insert_source(
            Timer::from_deadline(now + UNMOVED),
            move |_, (), state: &mut State| match state.homing_unmoved(now) {
                Some(next) => TimeoutAction::ToInstant(next),
                None => TimeoutAction::Drop,
            },
        );
        if let Err(error) = timer {
            warn!("a finger resting as it takes the switcher open is not timed: {error}");
        }
    }

    pub(crate) fn homing_moved(
        &mut self,
        by: Point<f64, Logical>,
        rise: f64,
        travel: f64,
        speed: f64,
        seen: Instant,
    ) {
        let now = Instant::now();
        let Some(homing) = self.swipe.as_mut().and_then(|swipe| swipe.homing.as_mut()) else {
            return;
        };
        let before = homing.shows();
        homing.moved(speed, seen);
        homing.past = rise >= homing.line;
        let shows = homing.shows();
        self.overview_carry(
            Point::from((by.x, (by.y + travel).min(0.0))),
            (-by.y - travel).max(0.0),
        );
        if shows != before {
            self.overview_others(shows, Some(now));
        }
    }

    /// The finger that started taking the switcher open at `started` has
    /// not moved since a while: it rests. When to look again, while it is
    /// on.
    fn homing_unmoved(&mut self, started: Instant) -> Option<Instant> {
        let now = Instant::now();
        let homing = self
            .swipe
            .as_mut()
            .and_then(|swipe| swipe.homing.as_mut())
            .filter(|homing| homing.started == started)?;
        let due = homing.moved + UNMOVED;
        let next = if due > now { due } else { now + UNMOVED };
        if homing.unmoved(now) && homing.shows() {
            self.overview_others(true, Some(now));
        }
        Some(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn a_finger_slowing_down_rests_and_only_moving_fast_again_moves_on() {
        let start = Instant::now();
        let mut homing = Homing::new(start, 600.0);
        assert!(!homing.moved(2.0, start + 8 * MS));
        assert!(!homing.moved(1.5, start + 16 * MS), "still fast");
        assert!(homing.moved(0.2, start + 24 * MS), "slowed down sharply");
        assert!(
            homing.moved(1.0, start + 32 * MS),
            "not fast enough to move on"
        );
        assert!(homing.moved(1.6, start + 40 * MS), "fast once");
        assert!(!homing.moved(1.8, start + 48 * MS), "fast twice");
        assert!(
            !homing.moved(0.2, start + 56 * MS),
            "slowing sharply rests only the first time"
        );
        assert!(!homing.moved(0.02, start + 64 * MS), "slow once");
        assert!(homing.moved(0.01, start + 72 * MS), "slow twice");
    }

    #[test]
    fn a_finger_turning_back_does_not_rest_by_it() {
        let start = Instant::now();
        let mut homing = Homing::new(start, 600.0);
        homing.moved(0.02, start + 8 * MS);
        assert!(!homing.moved(-0.01, start + 16 * MS));
    }

    #[test]
    fn a_finger_unmoved_a_while_rests() {
        let start = Instant::now();
        let mut homing = Homing::new(start, 600.0);
        homing.moved(2.0, start + 8 * MS);
        assert!(!homing.unmoved(start + 7 * MS + UNMOVED));
        assert!(homing.unmoved(start + 8 * MS + UNMOVED));
        assert!(homing.rests);
    }
}
