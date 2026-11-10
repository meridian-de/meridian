//! Fingers on a phone's or a tablet's dark screen: none reaches a client
//! or lights the screen by itself, as a touch in a pocket would, and two
//! taps close together in time and place light it where Double Tap to Wake
//! is on and nothing is near the screen.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use crate::{
    geometry::{Logical, Point},
    seat::events::InputTime,
    state::State,
};

/// How soon after one tap the next makes a double tap, and how close it
/// lands, as the toolkit's double tap; how long a finger rests and how far
/// it goes and still taps.
const DOUBLE_TAP: Duration = Duration::from_millis(400);
const REACH: f64 = 48.0;
const TAP_LONGEST: Duration = Duration::from_millis(500);
const NEAR: f64 = 8.0;

#[derive(Debug, Default)]
pub struct DarkTaps {
    fingers: HashMap<u32, Down>,
    tapped: Option<(Point<f64, Logical>, Instant)>,
}

#[derive(Debug)]
struct Down {
    from: Point<f64, Logical>,
    since: Instant,
    strayed: bool,
}

impl State {
    pub(crate) fn dark_touch_down(
        &mut self,
        id: u32,
        at: Point<f64, Logical>,
        time: InputTime,
    ) -> bool {
        if !self.shell.desktop.behaviour.handheld || !self.displays_dark() {
            return false;
        }
        let down = Down {
            from: at,
            since: time.instant(),
            strayed: false,
        };
        self.dark_taps.fingers.insert(id, down);
        true
    }

    pub(crate) fn dark_touch_moved(&mut self, id: u32, at: Point<f64, Logical>) -> bool {
        let Some(down) = self.dark_taps.fingers.get_mut(&id) else {
            return false;
        };
        down.strayed |= (at.x - down.from.x).hypot(at.y - down.from.y) > NEAR;
        true
    }

    pub(crate) fn dark_touch_up(&mut self, id: u32, time: InputTime) -> bool {
        let Some(down) = self.dark_taps.fingers.remove(&id) else {
            return false;
        };
        let lifted = time.instant();
        let tapped = std::mem::take(&mut self.dark_taps.tapped);
        let tap = !down.strayed
            && self.dark_taps.fingers.is_empty()
            && lifted.saturating_duration_since(down.since) < TAP_LONGEST;
        if !tap {
            return true;
        }
        let again = tapped.is_some_and(|(at, when)| {
            down.since
                .checked_duration_since(when)
                .is_some_and(|between| between <= DOUBLE_TAP)
                && (at.x - down.from.x).hypot(at.y - down.from.y) <= REACH
        });
        if !again {
            self.dark_taps.tapped = Some((down.from, lifted));
        } else if self.shell.desktop.behaviour.double_tap_to_wake
            && self.displays_dark()
            && !self.proximity.near
        {
            self.seat_used();
        }
        true
    }

    pub(crate) fn dark_touch_cancelled(&mut self, id: u32) -> bool {
        self.dark_taps.fingers.remove(&id).is_some()
    }

    pub(crate) fn darkness_changed(&mut self) {
        self.dark_taps = DarkTaps::default();
        if self.displays_dark() {
            self.cancel_touches();
            self.touch_gesture = None;
        }
    }
}
