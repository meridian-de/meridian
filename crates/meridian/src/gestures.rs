//! Touchpad gestures: apps zoom with a pinch and go back and forth with a
//! four finger swipe, handed to the window under the pointer. Three fingers
//! belong to the desktop: across, they take the workspaces with them, up or
//! down, the overview, up from the overview, the app grid, up over the
//! Control Center over a Mobile display, that shut, and spread apart or
//! pinched, the window in use into fullscreen and out.

use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

use crate::{
    animation::Spring,
    geometry::{Logical, Point},
    layer_pull,
    outputs::Output,
    seat::events::InputTime,
    shell::output_area,
    state::State,
};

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
pub(crate) const COAST: Duration = Duration::from_millis(150);
const LATELY: Duration = Duration::from_millis(100);
/// How much of what the fingers did last their speed is taken over: a
/// 24th of a second, five reports of a touchscreen at 120 Hz.
const LATEST: Duration = Duration::from_micros(41_667);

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

    /// In what it is measured in a second, as fast as it went across the
    /// last [`LATEST`] of samples: a finger speeding up or slowing down just
    /// before it lifts is taken as it went then, not at the mean of the
    /// whole while kept.
    pub fn speed(&self, now: Instant) -> f64 {
        let Some(&(last, to)) = self.samples.back() else {
            return 0.0;
        };
        // The earliest sample within that time of the last, or the one
        // before the last where it has none.
        let within = self
            .samples
            .iter()
            .find(|&&(when, _)| last.duration_since(when) <= LATEST)
            .filter(|&&(when, _)| when < last)
            .or_else(|| self.samples.iter().rev().nth(1));
        let Some(&(first, from)) = within else {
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
    decided: Point<f64, Logical>,
    along: Option<Along>,
    travel: f64,
    progress: Tracker,
    hold: Option<Hold>,
    /// Made on the display itself rather than a touchpad, so that the app
    /// grid and the Control Center keep under the fingers.
    on_screen: bool,
    pub(crate) homing: Option<crate::mobile::homing::Homing>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Along {
    Workspaces,
    Opening,
    Closing,
    Grid,
    Center,
    Home,
    Launch,
    Nothing,
}

#[derive(Debug, Default)]
pub(crate) struct Pinch {
    done: bool,
}

impl State {
    fn swiped(&mut self, gesture: Gesture, time: InputTime) -> bool {
        match gesture {
            Gesture::PinchBegin { fingers: 3 }
                if !self.locked() && !self.desktop_out_of_reach() =>
            {
                self.pinch = Some(Pinch::default());
            }
            Gesture::PinchUpdate { scale, .. } if self.pinch.is_some() => self.pinched(scale),
            Gesture::PinchEnd { .. } if self.pinch.is_some() => self.pinch = None,
            Gesture::SwipeBegin { fingers: 3 }
                if !self.locked()
                    && (!self.desktop_out_of_reach()
                        || self.grid_open().is_some()
                        || self.center_open().is_some()
                        || self.search_over_mobile()) =>
            {
                self.slide_search_shut();
                self.swipe = Some(Swipe::default());
            }
            Gesture::SwipeUpdate { delta } if self.swipe.is_some() => {
                self.swipe_moved(delta, time.instant());
            }
            Gesture::SwipeEnd { cancelled } if self.swipe.is_some() => {
                self.swipe_ended(cancelled, time.instant());
            }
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

    fn swipe_moved(&mut self, delta: Point<f64, Logical>, seen: Instant) {
        let overview = self.overview_active();
        let grid = self.grid_open();
        let center = self.center_open();
        let output = grid.clone().or_else(|| self.current_output());
        let mobile = output.is_some() && output == self.mobile_output();
        let launching = mobile && output.as_ref().is_some_and(|output| self.launching(output));
        let Some(swipe) = self.swipe.as_mut() else {
            return;
        };
        swipe.total += delta;
        let (total, on_screen) = (swipe.total, swipe.on_screen);
        let (along, by) = match swipe.along {
            Some(along) => (along, delta.x),
            // A finger on the display has been told apart from a tap and
            // given its way already.
            None if !on_screen && total.x.hypot(total.y) < DECIDING => return,
            None if total.x.hypot(total.y) <= 0.0 => return,
            None => {
                // Taken from where it was told apart, along the way it went.
                let slop = if on_screen {
                    crate::touch_gestures::DECIDING
                } else {
                    DECIDING
                };
                let share = (slop / total.x.hypot(total.y)).min(1.0);
                let decided = Point::from((total.x * share, total.y * share));
                swipe.decided = decided;
                swipe.travel = OVERVIEW_TRAVEL;
                let along = if center.is_some() {
                    if -total.y > total.x.abs() {
                        Along::Center
                    } else {
                        Along::Nothing
                    }
                } else if grid.is_some() {
                    if total.y > total.x.abs() {
                        Along::Grid
                    } else {
                        Along::Nothing
                    }
                } else if total.x.abs() > total.y.abs() {
                    Along::Workspaces
                } else if overview && total.y > 0.0 {
                    Along::Closing
                } else if launching && total.y < 0.0 && !overview {
                    Along::Launch
                } else if overview && mobile {
                    Along::Home
                } else if overview {
                    Along::Grid
                } else if total.y < 0.0 {
                    Along::Opening
                } else {
                    Along::Nothing
                };
                swipe.along = Some(along);
                if along == Along::Launch
                    && let Some(output) = &output
                {
                    self.send_launches_home(output);
                }
                if along == Along::Grid
                    && let Some(output) = output
                {
                    self.grid_pull_begin(output);
                }
                if along == Along::Center
                    && let Some(center) = center
                {
                    self.center_pull_begin(center);
                }
                if along == Along::Home {
                    self.overview_let_go(false, 0.0);
                    self.go_home();
                }
                (along, total.x - decided.x)
            }
        };
        let Some(decided) = self.swipe.as_ref().map(|swipe| swipe.decided) else {
            return;
        };
        let total = total - decided;
        match along {
            Along::Workspaces if overview => self.overview_row_move(-by),
            Along::Workspaces => self.swipe_desktop_row(-by, seen),
            Along::Opening | Along::Closing => self.swipe_overview(along, total, on_screen, seen),
            Along::Grid | Along::Center if on_screen => self.layer_pull_follow(total.y, seen),
            Along::Grid => self.layer_pull_hold(-total.y / layer_pull::TRAVEL, seen),
            Along::Center => self.layer_pull_hold(total.y / layer_pull::TRAVEL, seen),
            Along::Home | Along::Launch | Along::Nothing => {}
        }
    }

    fn swipe_overview(
        &mut self,
        along: Along,
        total: Point<f64, Logical>,
        on_screen: bool,
        seen: Instant,
    ) {
        if along == Along::Opening && !self.overview_active() {
            self.open_overview_held();
            if on_screen {
                self.start_homing(seen);
            }
            // The app under the finger goes as far as the finger
            // does, up to its card in the switcher.
            let travel = self.switcher_travel();
            if let (Some(swipe), Some(travel)) = (self.swipe.as_mut(), travel) {
                swipe.travel = travel;
            }
        }
        let Some(swipe) = self.swipe.as_mut() else {
            return;
        };
        let (travel, rise) = (swipe.travel, -swipe.total.y);
        let progress = if along == Along::Opening {
            -total.y / travel
        } else {
            1.0 - total.y / travel
        };
        // Followed past the ends too, so that fingers still moving
        // there are seen to be.
        swipe.progress.seen(progress, seen);
        let up = swipe.progress.speed(seen) * travel / 1000.0;
        self.overview_hold(progress.clamp(0.0, 1.0));
        self.homing_moved(total, rise, travel, up, seen);
    }

    fn swipe_desktop_row(&mut self, by: f64, seen: Instant) {
        let now = Instant::now();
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
        hold.moved(by / width, seen);
        row.hold(rubber(hold.raw, last), reduced);
    }

    pub(crate) fn swipe_home(&mut self, seen: Instant) -> bool {
        // On a Mobile display, where its let go says.
        if self
            .swipe
            .as_ref()
            .is_some_and(|swipe| swipe.homing.is_some())
        {
            return false;
        }
        let moving = self.swipe.as_ref().is_some_and(|swipe| {
            let speed = swipe.progress.speed(seen) * swipe.travel;
            swipe.along == Some(Along::Opening) && speed * LATELY.as_secs_f64() > crate::touch::NEAR
        });
        if !moving {
            return false;
        }
        self.swipe = None;
        self.overview_let_go(false, 0.0);
        self.go_home();
        true
    }

    fn swipe_ended(&mut self, cancelled: bool, seen: Instant) {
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
                    self.swipe_desktop_let_go(&hold, cancelled, seen);
                }
            }
            Some(Along::Grid | Along::Center) => self.layer_pull_let_go(cancelled, seen),
            Some(Along::Opening | Along::Closing) => {
                let speed = if cancelled {
                    0.0
                } else {
                    swipe.progress.speed(seen)
                };
                let at = self
                    .shell
                    .overview
                    .as_ref()
                    .map_or(0.0, |overview| overview.progress(now));
                match swipe.homing {
                    Some(homing) => {
                        use crate::mobile::homing::FLUNG;
                        let up = speed * swipe.travel / 1000.0;
                        let home = !cancelled
                            && up > -FLUNG
                            && (homing.past || (!homing.rests && (up >= FLUNG || at >= 0.5)));
                        if home {
                            self.overview_let_go(false, 0.0);
                            self.go_home();
                        } else if homing.rests {
                            self.overview_let_go(true, speed);
                        } else {
                            self.overview_let_go(false, speed);
                        }
                    }
                    None => {
                        self.overview_let_go(at + speed * COAST.as_secs_f64() > 0.5, speed);
                    }
                }
            }
            _ => {}
        }
    }

    fn swipe_desktop_let_go(&mut self, hold: &Hold, cancelled: bool, seen: Instant) {
        let now = Instant::now();
        let speed = self.shell.desktop.animations.pace();
        let name = hold.output.name();
        let Some(row) = self.shell.workspaces.row_mut(&name) else {
            return;
        };
        let velocity = if cancelled { 0.0 } else { hold.speed(seen) };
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
            if self.mobile_output().as_ref() == Some(&hold.output) {
                self.hold_order();
            }
        }
        self.repoint(InputTime::now());
    }

    pub(crate) fn swipe_begin_on_screen(&mut self, time: InputTime) {
        self.gesture(Gesture::SwipeBegin { fingers: 3 }, time);
        if let Some(swipe) = self.swipe.as_mut() {
            swipe.on_screen = true;
        }
    }

    pub(crate) fn gesture(&mut self, gesture: Gesture, time: InputTime) {
        self.seat_used();
        if self.swiped(gesture, time) {
            return;
        }
        self.send_gesture(gesture, time);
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

    /// A tracker fed `speed(ms)` pixels a second every 8 ms for 100 ms.
    fn tracked(speed: impl Fn(f64) -> f64) -> (Tracker, Instant) {
        let start = Instant::now();
        let mut tracker = Tracker::default();
        let mut at = 0.0;
        let mut now = start;
        for step in 0..=12u32 {
            let ms = f64::from(step) * 8.0;
            if step > 0 {
                at += speed(ms) * 0.008;
            }
            now = start + Duration::from_millis(u64::from(step) * 8);
            tracker.seen(at, now);
        }
        (tracker, now)
    }

    #[test]
    fn a_steady_finger_is_as_fast_as_it_goes() {
        let (tracker, now) = tracked(|_| 1200.0);
        assert!((tracker.speed(now) - 1200.0).abs() < 1.0);
    }

    #[test]
    fn a_finger_slowing_before_it_lifts_is_as_fast_as_it_goes_at_the_end() {
        let (tracker, now) = tracked(|ms| if ms <= 70.0 { 2000.0 } else { 500.0 });
        let speed = tracker.speed(now);
        assert!(speed < 1000.0, "{speed}");
        let (tracker, now) = tracked(|ms| if ms <= 70.0 { 500.0 } else { 2000.0 });
        let speed = tracker.speed(now);
        assert!(speed > 1500.0, "{speed}");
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
