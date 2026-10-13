//! Touchpad gestures: apps zoom with a pinch and go back and forth with a
//! four finger swipe, handed to the window under the pointer. Three fingers
//! belong to the desktop: across, they take the workspaces with them, up or
//! down, the overview, and spread apart or pinched, the window in use into
//! fullscreen and out.

use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

use smithay::{
    backend::input::InputTime,
    input::pointer::{
        GestureHoldBeginEvent, GestureHoldEndEvent, GesturePinchBeginEvent, GesturePinchEndEvent,
        GesturePinchUpdateEvent, GestureSwipeBeginEvent, GestureSwipeEndEvent,
        GestureSwipeUpdateEvent,
    },
    output::Output,
    utils::{Logical, Point, SERIAL_COUNTER},
};

use crate::{animation::Spring, shell::output_area, state::State};

/// How far three fingers go before it is known whether they go across or
/// up and down.
const DECIDING: f64 = 16.0;
const OVERVIEW_TRAVEL: f64 = 300.0;

/// How far three fingers spread apart, or pinch together, before the window
/// in use goes fullscreen, or leaves it.
const SPREAD: f64 = 1.25;
const PINCHED: f64 = 0.8;

/// How far the offset is taken past the ends of the row at most, in
/// workspaces, however far the fingers go.
const RUBBER: f64 = 0.3;
const COAST: Duration = Duration::from_millis(150);
const LATELY: Duration = Duration::from_millis(100);

#[derive(Debug, Default)]
pub(crate) struct Tracker {
    samples: VecDeque<(Instant, f64)>,
}

impl Tracker {
    pub fn seen(&mut self, at: f64, now: Instant) {
        self.samples.push_back((now, at));
        while self
            .samples
            .front()
            .is_some_and(|&(when, _)| now.duration_since(when) > LATELY)
        {
            self.samples.pop_front();
        }
    }

    /// In what it is measured in a second.
    pub fn speed(&self, now: Instant) -> f64 {
        let (Some(&(first, from)), Some(&(last, to))) = (self.samples.front(), self.samples.back())
        else {
            return 0.0;
        };
        let span = last.duration_since(first).as_secs_f64();
        if span < 0.005 || now.duration_since(last) > LATELY {
            return 0.0;
        }
        (to - from) / span
    }
}

#[derive(Debug)]
pub(crate) struct Hold {
    pub output: Output,
    /// Where the row would be, in workspaces, with nothing to stop it at
    /// the ends.
    pub raw: f64,
    /// The workspace shown when they took hold.
    pub start: usize,
    tracker: Tracker,
}

impl Hold {
    pub fn new(output: Output, raw: f64, start: usize) -> Self {
        Self {
            output,
            raw,
            start,
            tracker: Tracker::default(),
        }
    }

    pub fn moved(&mut self, by: f64, now: Instant) {
        self.raw += by;
        self.tracker.seen(self.raw, now);
    }

    /// How fast the row was going as they let go, in workspaces a second.
    pub fn speed(&self, now: Instant) -> f64 {
        self.tracker.speed(now)
    }
}

pub(crate) fn rubber(raw: f64, last: usize) -> f64 {
    let last = last as f64;
    let give = |past: f64| RUBBER * (1.0 - 1.0 / (past / RUBBER + 1.0));
    if raw < 0.0 {
        -give(-raw)
    } else if raw > last {
        last + give(raw - last)
    } else {
        raw
    }
}

pub(crate) fn snap(raw: f64, speed: f64, start: usize, last: usize) -> usize {
    let coasted = raw + speed * COAST.as_secs_f64();
    let nearest = coasted.round().max(0.0) as usize;
    nearest.clamp(start.saturating_sub(1), start + 1).min(last)
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum Gesture {
    SwipeBegin {
        fingers: u32,
    },
    SwipeUpdate {
        delta: Point<f64, Logical>,
    },
    SwipeEnd {
        cancelled: bool,
    },
    PinchBegin {
        fingers: u32,
    },
    /// `scale` since the pinch began, `rotation` in degrees clockwise since
    /// the last update.
    PinchUpdate {
        delta: Point<f64, Logical>,
        scale: f64,
        rotation: f64,
    },
    PinchEnd {
        cancelled: bool,
    },
    HoldBegin {
        fingers: u32,
    },
    HoldEnd {
        cancelled: bool,
    },
}

#[derive(Debug, Default)]
pub(crate) struct Swipe {
    total: Point<f64, Logical>,
    along: Option<Along>,
    progress: Tracker,
    hold: Option<Hold>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Along {
    Workspaces,
    Opening,
    Closing,
    Nothing,
}

#[derive(Debug, Default)]
pub(crate) struct Pinch {
    done: bool,
}

impl State {
    fn swiped(&mut self, gesture: Gesture) -> bool {
        match gesture {
            Gesture::PinchBegin { fingers: 3 }
                if !self.locked() && !self.desktop_out_of_reach() =>
            {
                self.pinch = Some(Pinch::default());
            }
            Gesture::PinchUpdate { scale, .. } if self.pinch.is_some() => self.pinched(scale),
            Gesture::PinchEnd { .. } if self.pinch.is_some() => self.pinch = None,
            Gesture::SwipeBegin { fingers: 3 }
                if !self.locked() && !self.desktop_out_of_reach() =>
            {
                self.swipe = Some(Swipe::default());
            }
            Gesture::SwipeUpdate { delta } if self.swipe.is_some() => self.swipe_moved(delta),
            Gesture::SwipeEnd { cancelled } if self.swipe.is_some() => self.swipe_ended(cancelled),
            _ => return false,
        }
        true
    }

    fn pinched(&mut self, scale: f64) {
        let fullscreen = if scale >= SPREAD {
            true
        } else if scale <= PINCHED {
            false
        } else {
            return;
        };
        if let Some(pinch) = self.pinch.as_mut().filter(|pinch| !pinch.done) {
            pinch.done = true;
        } else {
            return;
        }
        if let Some(id) = self.focused()
            && self
                .shell
                .window(id)
                .is_some_and(|window| window.fullscreen() != fullscreen)
        {
            self.set_fullscreen(id, fullscreen);
        }
    }

    fn swipe_moved(&mut self, delta: Point<f64, Logical>) {
        let now = Instant::now();
        let overview = self.overview_active();
        let Some(swipe) = self.swipe.as_mut() else {
            return;
        };
        swipe.total += delta;
        let total = swipe.total;
        let (along, by) = match swipe.along {
            Some(along) => (along, delta.x),
            None if total.x.hypot(total.y) < DECIDING => return,
            None => {
                let along = if total.x.abs() > total.y.abs() {
                    Along::Workspaces
                } else if overview && total.y > 0.0 {
                    Along::Closing
                } else if !overview && total.y < 0.0 {
                    Along::Opening
                } else {
                    Along::Nothing
                };
                swipe.along = Some(along);
                (along, total.x)
            }
        };
        match along {
            Along::Workspaces if overview => self.overview_row_move(-by),
            Along::Workspaces => self.swipe_desktop_row(-by, now),
            Along::Opening | Along::Closing => {
                if along == Along::Opening && !self.overview_active() {
                    self.open_overview_held();
                }
                let progress = if along == Along::Opening {
                    -total.y / OVERVIEW_TRAVEL
                } else {
                    1.0 - total.y / OVERVIEW_TRAVEL
                }
                .clamp(0.0, 1.0);
                if let Some(swipe) = self.swipe.as_mut() {
                    swipe.progress.seen(progress, now);
                }
                self.overview_hold(progress);
            }
            Along::Nothing => {}
        }
    }

    fn swipe_desktop_row(&mut self, by: f64, now: Instant) {
        let reduced = self.shell.desktop.animations.reduced;
        let Some(output) = self.current_output() else {
            return;
        };
        let width = f64::from(output_area(&output).size.w.max(1));
        let Some(row) = self.shell.workspaces.row_mut(&output.name()) else {
            return;
        };
        let (last, active) = (row.count().saturating_sub(1), row.active_index());
        let Some(swipe) = self.swipe.as_mut() else {
            return;
        };
        let hold = swipe.hold.get_or_insert_with(|| {
            Hold::new(output, row.position(now).unwrap_or(active as f64), active)
        });
        hold.moved(by / width, now);
        row.hold(rubber(hold.raw, last), reduced);
    }

    fn swipe_ended(&mut self, cancelled: bool) {
        let now = Instant::now();
        let Some(swipe) = self.swipe.take() else {
            return;
        };
        match swipe.along {
            Some(Along::Workspaces) if self.overview_active() => {
                self.overview_row_release(cancelled);
            }
            Some(Along::Workspaces) => {
                if let Some(hold) = swipe.hold {
                    self.swipe_desktop_let_go(&hold, cancelled, now);
                }
            }
            Some(Along::Opening | Along::Closing) => {
                let speed = if cancelled {
                    0.0
                } else {
                    swipe.progress.speed(now)
                };
                let at = self
                    .shell
                    .overview
                    .as_ref()
                    .map_or(0.0, |overview| overview.progress(now));
                self.overview_let_go(at + speed * COAST.as_secs_f64() > 0.5, speed);
            }
            _ => {}
        }
    }

    fn swipe_desktop_let_go(&mut self, hold: &Hold, cancelled: bool, now: Instant) {
        let speed = self.shell.desktop.animations.pace();
        let name = hold.output.name();
        let Some(row) = self.shell.workspaces.row_mut(&name) else {
            return;
        };
        let velocity = if cancelled { 0.0 } else { hold.speed(now) };
        let target = snap(
            hold.raw,
            velocity,
            hold.start,
            row.count().saturating_sub(1),
        );
        let moved = target != hold.start;
        row.let_go(target, velocity, Spring::SMOOTH.at_speed(speed), now);
        self.tidy_workspaces();
        if moved {
            self.focus(self.front_on(&name));
        }
        self.repoint(InputTime::now());
    }

    pub(crate) fn gesture(&mut self, gesture: Gesture, time: InputTime) {
        self.seat_used();
        if self.swiped(gesture) {
            return;
        }
        let pointer = self.seat.get_pointer().expect("the seat has a pointer");
        let serial = SERIAL_COUNTER.next_serial();
        match gesture {
            Gesture::SwipeBegin { fingers } => pointer.gesture_swipe_begin(
                self,
                &GestureSwipeBeginEvent {
                    serial,
                    time,
                    fingers,
                },
            ),
            Gesture::SwipeUpdate { delta } => {
                pointer.gesture_swipe_update(self, &GestureSwipeUpdateEvent { time, delta });
            }
            Gesture::SwipeEnd { cancelled } => pointer.gesture_swipe_end(
                self,
                &GestureSwipeEndEvent {
                    serial,
                    time,
                    cancelled,
                },
            ),
            Gesture::PinchBegin { fingers } => pointer.gesture_pinch_begin(
                self,
                &GesturePinchBeginEvent {
                    serial,
                    time,
                    fingers,
                },
            ),
            Gesture::PinchUpdate {
                delta,
                scale,
                rotation,
            } => pointer.gesture_pinch_update(
                self,
                &GesturePinchUpdateEvent {
                    time,
                    delta,
                    scale,
                    rotation,
                },
            ),
            Gesture::PinchEnd { cancelled } => pointer.gesture_pinch_end(
                self,
                &GesturePinchEndEvent {
                    serial,
                    time,
                    cancelled,
                },
            ),
            Gesture::HoldBegin { fingers } => pointer.gesture_hold_begin(
                self,
                &GestureHoldBeginEvent {
                    serial,
                    time,
                    fingers,
                },
            ),
            Gesture::HoldEnd { cancelled } => pointer.gesture_hold_end(
                self,
                &GestureHoldEndEvent {
                    serial,
                    time,
                    cancelled,
                },
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_let_go_settles_on_the_nearest_workspace() {
        assert_eq!(snap(0.3, 0.0, 0, 4), 0);
        assert_eq!(snap(0.6, 0.0, 0, 4), 1);
        assert_eq!(snap(2.4, 0.0, 2, 4), 2);
        assert_eq!(snap(1.7, 0.0, 2, 4), 2);
    }

    #[test]
    fn a_flick_takes_the_row_further_than_it_got() {
        assert_eq!(snap(0.2, 3.0, 0, 4), 1);
        assert_eq!(snap(0.8, -3.0, 0, 4), 0);
        assert_eq!(snap(0.2, 1.0, 0, 4), 0);
    }

    #[test]
    fn a_row_goes_no_more_than_one_workspace_a_time_and_stays_in_the_row() {
        assert_eq!(snap(0.9, 30.0, 0, 5), 1);
        assert_eq!(snap(-0.4, 0.0, 0, 5), 0);
        assert_eq!(snap(4.9, 0.0, 4, 4), 4);
        assert_eq!(snap(0.9, 30.0, 0, 0), 0);
    }

    #[test]
    fn past_the_ends_the_row_gives_less_and_less() {
        assert!((rubber(1.5, 3) - 1.5).abs() < 1e-9);
        let (near, far) = (rubber(-0.1, 3), rubber(-5.0, 3));
        assert!(near < 0.0 && near > -0.1, "{near}");
        assert!(far < near && far > -RUBBER, "{far}");
        assert!(rubber(3.0 + 5.0, 3) < 3.0 + RUBBER);
        assert!(rubber(3.2, 3) > 3.0);
    }
}
