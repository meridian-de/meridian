//! Touchscreen gestures. A finger landing on the edge the dock is along is
//! held back from what is under it until it is known whether it swipes
//! away from it: away, it brings the dock out a few moments, the dock
//! coming with it. One down
//! from the top edge opens the Control Center, on a Mobile display coming
//! with it, or over a fullscreen window, which hides the bar, brings the
//! bar in first, coming down with it. Three
//! fingers or more are the touchpad's three-finger swipe and pinch: the
//! overview up and down, the workspaces across, the window in use into
//! fullscreen spread apart and out of it pinched. With the bottom edge's
//! gestures on, one finger from the bottom edge swipes as three do, up past
//! the dock or along the edge, for a hand that holds the device. Anything
//! else reaches what is under the fingers as it would without them.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use calloop::timer::{TimeoutAction, Timer};
use glib::prelude::*;
use tracing::warn;
use wayland_protocols_wlr::layer_shell::v1::server::zwlr_layer_surface_v1::Anchor;

use crate::{
    bar_reveal::bar_height,
    control::Event,
    geometry::{Logical, Point, Rectangle},
    gestures::Gesture,
    layers::{DOCK, Layer, layer_geometry, map_of, stacked},
    on_screen_keyboard,
    outputs::Output,
    seat::events::InputTime,
    shell::output_area,
    state::State,
    stream_workspaces::STREAM_FINGERS,
};

const BAND: f64 = 20.0;
/// How far a finger on the edge goes before it is known what it does:
/// past how far a tap may stray.
pub(crate) const DECIDING: f64 = 12.0;
/// How far three fingers go together, or spread apart or pinch together,
/// before it is known whether they swipe or pinch: whichever they did more.
const FINGERS_DECIDING: f64 = 16.0;
const RESTING: std::time::Duration = std::time::Duration::from_millis(300);
/// How far from its edge a finger brings the dock before the dock comes
/// out on its own.
const DOCK_ZONE: f64 = 120.0;
const EDGE_ARMED: Duration = Duration::from_secs(3);

fn on_edge(area: Rectangle<f64, Logical>, edge: Edge, at: Point<f64, Logical>) -> bool {
    let from_edge = match edge {
        Edge::Bottom => area.loc.y + area.size.h - at.y,
        Edge::Top => at.y - area.loc.y,
        Edge::Left => at.x - area.loc.x,
        Edge::Right => area.loc.x + area.size.w - at.x,
    };
    (0.0..BAND).contains(&from_edge)
}

fn away_from(edge: Edge, start: Point<f64, Logical>, at: Point<f64, Logical>) -> (f64, f64) {
    match edge {
        Edge::Bottom => (start.y - at.y, at.x - start.x),
        Edge::Top => (at.y - start.y, at.x - start.x),
        Edge::Left => (at.x - start.x, at.y - start.y),
        Edge::Right => (start.x - at.x, at.y - start.y),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Edge {
    Bottom,
    Top,
    Left,
    Right,
}

#[derive(Debug)]
pub(crate) enum TouchGesture {
    Resting {
        finger: u32,
        edge: Edge,
        keys: bool,
        start: Point<f64, Logical>,
        at: Point<f64, Logical>,
        down: Instant,
        time: InputTime,
    },
    Keys {
        finger: u32,
        output: Output,
    },
    Rising {
        finger: u32,
        edge: Edge,
        start: Point<f64, Logical>,
        dock: bool,
    },
    Lowering {
        finger: u32,
        start: Point<f64, Logical>,
        output: Output,
        height: f64,
    },
    Pulling {
        finger: u32,
        start: Point<f64, Logical>,
    },
    Spent {
        finger: u32,
    },
    Standing {
        finger: u32,
        at: Point<f64, Logical>,
    },
    Fingers {
        middle: Point<f64, Logical>,
        moved: Point<f64, Logical>,
        spread: f64,
        scale: f64,
        doing: Option<Doing>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Doing {
    Swipe,
    Pinch,
}

impl TouchGesture {
    fn holds(&self, id: u32, places: &HashMap<u32, Point<f64, Logical>>) -> bool {
        match self {
            Self::Resting { finger, .. }
            | Self::Rising { finger, .. }
            | Self::Lowering { finger, .. }
            | Self::Pulling { finger, .. }
            | Self::Keys { finger, .. }
            | Self::Spent { finger }
            | Self::Standing { finger, .. } => *finger == id,
            Self::Fingers { .. } => places.contains_key(&id),
        }
    }
}

fn middle(places: &HashMap<u32, Point<f64, Logical>>) -> Point<f64, Logical> {
    let count = places.len().max(1) as f64;
    let sum = places
        .values()
        .fold(Point::from((0.0, 0.0)), |sum, &at| sum + at);
    Point::from((sum.x / count, sum.y / count))
}

fn spread(places: &HashMap<u32, Point<f64, Logical>>) -> f64 {
    let middle = middle(places);
    let sum: f64 = places
        .values()
        .map(|at| (at.x - middle.x).hypot(at.y - middle.y))
        .sum();
    (sum / places.len().max(1) as f64).max(1.0)
}

impl TouchGesture {
    fn fingers(places: &HashMap<u32, Point<f64, Logical>>) -> Self {
        Self::Fingers {
            middle: middle(places),
            moved: Point::from((0.0, 0.0)),
            spread: spread(places),
            scale: 1.0,
            doing: None,
        }
    }

    fn recount(&mut self, places: &HashMap<u32, Point<f64, Logical>>) {
        if let Self::Fingers {
            middle: from,
            spread: apart,
            scale,
            ..
        } = self
        {
            *from = middle(places);
            *apart = spread(places) / *scale;
        }
    }
}

impl State {
    pub(crate) fn touch_gesture_down(
        &mut self,
        id: u32,
        at: Point<f64, Logical>,
        time: InputTime,
    ) -> bool {
        match &mut self.touch_gesture {
            Some(fingers @ TouchGesture::Fingers { .. }) => {
                fingers.recount(&self.finger_places);
                return true;
            }
            Some(
                TouchGesture::Rising { .. }
                | TouchGesture::Lowering { .. }
                | TouchGesture::Pulling { .. }
                | TouchGesture::Keys { .. }
                | TouchGesture::Spent { .. }
                | TouchGesture::Standing { .. },
            ) => return true,
            Some(TouchGesture::Resting { .. }) => self.release_resting(),
            None => {}
        }
        // Over a stream with every finger, five take the gestures of three
        // back from the other machine.
        let whole = self.touch_is_whole();
        let fingers = if whole { STREAM_FINGERS } else { 3 };
        if self.finger_places.len() >= fingers && !self.locked() && !self.desktop_out_of_reach() {
            self.withdraw_touches();
            self.touch_gesture = Some(TouchGesture::fingers(&self.finger_places));
            return true;
        }
        if whole || self.finger_places.len() > 1 {
            return false;
        }
        if self.arm_edge_at(at) {
            return false;
        }
        let (edge, keys) = if let Some(edge) = self.dock_edge_swipes_at(at) {
            (edge, false)
        } else if self.bottom_stands_in_at(at) {
            (Edge::Bottom, false)
        } else if self.top_swipes_at(at) {
            (Edge::Top, false)
        } else if let Some(edge) = self.keys_pull_at(at) {
            (edge, true)
        } else {
            return false;
        };
        let down = Instant::now();
        self.touch_gesture = Some(TouchGesture::Resting {
            finger: id,
            edge,
            keys,
            start: at,
            at,
            down,
            time,
        });
        let timer = self.loop_handle.insert_source(
            Timer::from_duration(RESTING),
            move |_, (), state: &mut State| {
                if matches!(
                    state.touch_gesture,
                    Some(TouchGesture::Resting { finger, down: landed, .. })
                        if finger == id && landed == down
                ) {
                    state.release_resting();
                }
                TimeoutAction::Drop
            },
        );
        if let Err(error) = timer {
            warn!("a finger resting on the edge is not timed: {error}");
        }
        true
    }

    fn dock_edge_swipes_at(&self, at: Point<f64, Logical>) -> Option<Edge> {
        if self.locked() || self.over_desktop() {
            return None;
        }
        let output = self.output_at(at)?;
        let edge = dock_edge(&output);
        (self.mobile_output().as_ref() != Some(&output)
            && !self.covers(&output)
            && !self.keys_at(&output, at)
            && on_edge(output_area(&output).to_f64(), edge, at))
        .then_some(edge)
    }

    fn bottom_stands_in_at(&self, at: Point<f64, Logical>) -> bool {
        let over = self.over_desktop();
        let out_of_reach =
            self.exclusive_layer().is_some() || self.shell.workspaces.scratchpad().is_some();
        if !self.shell.desktop.behaviour.bottom_edge_gestures
            || self.locked()
            || (out_of_reach && !over && !self.search_over_mobile())
        {
            return false;
        }
        self.output_at(at).is_some_and(|output| {
            (over || !self.covers(&output))
                && !self.keys_at(&output, at)
                && on_edge(output_area(&output).to_f64(), Edge::Bottom, at)
        })
    }

    /// Over a fullscreen app on the Mobile display, a finger landing on its
    /// bottom edge with the edge's gestures on, or on a side edge that pulls
    /// the on-screen keys in, goes to the app, so that a game is not left
    /// by accident, and leaves the edges to the next finger a while: true
    /// when it did.
    fn arm_edge_at(&mut self, at: Point<f64, Logical>) -> bool {
        if self.locked() {
            return false;
        }
        let Some(output) = self
            .output_at(at)
            .filter(|output| self.mobile_output().as_ref() == Some(output))
        else {
            return false;
        };
        let area = output_area(&output).to_f64();
        let bottom =
            self.shell.desktop.behaviour.bottom_edge_gestures && on_edge(area, Edge::Bottom, at);
        let side = self.keys_pullable()
            && [Edge::Left, Edge::Right]
                .into_iter()
                .any(|edge| on_edge(area, edge, at));
        let now = Instant::now();
        let armed =
            (bottom || side) && self.shell.fullscreen_in_front(&output) && !self.edge_armed(now);
        if armed {
            self.shell.edge_armed = Some(now + EDGE_ARMED);
        }
        armed
    }

    fn edge_armed(&self, now: Instant) -> bool {
        self.shell.edge_armed.is_some_and(|until| now < until)
    }

    fn keys_pullable(&self) -> bool {
        !self.shell.on_screen_keyboard.up() && self.keyboard_layer().is_some()
    }

    fn keys_pull_at(&self, at: Point<f64, Logical>) -> Option<Edge> {
        if !self.keys_pullable() {
            return None;
        }
        let output = self.output_at(at)?;
        let area = output_area(&output).to_f64();
        let edge = [Edge::Left, Edge::Right]
            .into_iter()
            .find(|&edge| on_edge(area, edge, at))?;
        (self.locked() || self.over_desktop() || !self.covers(&output)).then_some(edge)
    }

    fn covers(&self, output: &Output) -> bool {
        if self.edge_armed(Instant::now()) && self.mobile_output().as_ref() == Some(output) {
            return false;
        }
        self.front_on(&output.name())
            .and_then(|id| self.shell.window(id))
            .is_some_and(|window| window.covers(output))
    }

    fn keys_at(&self, output: &Output, at: Point<f64, Logical>) -> bool {
        if self.mobile_output().as_ref() == Some(output)
            && on_edge(output_area(output).to_f64(), Edge::Bottom, at)
        {
            return false;
        }
        let within = at - output.current_location().to_f64();
        self.shell.on_screen_keyboard.up()
            && stacked(&map_of(output), Layer::Overlay)
                .iter()
                .filter(|layer| layer.namespace() == on_screen_keyboard::NAMESPACE)
                .filter_map(layer_geometry)
                .any(|area| area.to_f64().contains(within))
    }

    fn dock_rises_at(&self, start: Point<f64, Logical>) -> bool {
        !self.over_desktop()
            && self.output_at(start).is_some_and(|output| {
                dock_edge(&output) == Edge::Bottom && self.mobile_output() != Some(output)
            })
    }

    fn over_desktop(&self) -> bool {
        self.overview_active() || self.center_open().is_some()
    }

    fn stands_in(&self) -> bool {
        self.shell.desktop.behaviour.bottom_edge_gestures
    }

    fn stand_in(
        &mut self,
        finger: u32,
        from: Point<f64, Logical>,
        at: Point<f64, Logical>,
        time: InputTime,
    ) {
        self.release_menus(time);
        self.touch_gesture = Some(TouchGesture::Standing { finger, at });
        self.swipe_begin_on_screen(time);
        self.gesture(Gesture::SwipeUpdate { delta: at - from }, time);
    }

    fn top_swipes_at(&self, at: Point<f64, Logical>) -> bool {
        if self.locked() || self.overview_active() {
            return false;
        }
        self.output_at(at).is_some_and(|output| {
            let area = output_area(&output).to_f64();
            // The bar of a Mobile display takes no finger: a pull down
            // from anywhere on it opens the Control Center.
            let bar = if self.mobile_output().as_ref() == Some(&output) {
                f64::from(bar_height(&output))
            } else {
                0.0
            };
            on_edge(area, Edge::Top, at) || at.y - area.loc.y < bar
        })
    }

    fn release_resting(&mut self) {
        let Some(TouchGesture::Resting {
            finger,
            start,
            at,
            time,
            ..
        }) = self.touch_gesture.take()
        else {
            return;
        };
        self.deliver_down(finger, start, time);
        if at != start {
            self.deliver_moved(finger, at, time);
        }
        self.touch_frame();
    }

    pub(crate) fn touch_gesture_moved(
        &mut self,
        id: u32,
        at: Point<f64, Logical>,
        time: InputTime,
    ) -> bool {
        let Some(gesture) = &self.touch_gesture else {
            return false;
        };
        if !gesture.holds(id, &self.finger_places) {
            return false;
        }
        match self.touch_gesture.as_mut() {
            Some(TouchGesture::Fingers {
                middle: from,
                moved,
                spread: apart,
                scale,
                doing,
            }) => {
                let now = middle(&self.finger_places);
                let delta = now - *from;
                *from = now;
                *moved += delta;
                *scale = spread(&self.finger_places) / *apart;
                let (moved, scale, was) = (*moved, *scale, *doing);
                let (went, pinched) = (moved.x.hypot(moved.y), (*apart * (scale - 1.0)).abs());
                if was.is_none() && went.max(pinched) >= FINGERS_DECIDING {
                    *doing = Some(if pinched > went {
                        Doing::Pinch
                    } else {
                        Doing::Swipe
                    });
                }
                let doing = *doing;
                self.fingers_moved(was, doing, delta, moved, scale, time);
            }
            Some(TouchGesture::Resting {
                finger,
                edge,
                keys,
                start,
                at: last,
                ..
            }) => {
                *last = at;
                let (finger, edge, keys, start) = (*finger, *edge, *keys, *start);
                let (went, along) = away_from(edge, start, at);
                let stands_in = edge == Edge::Bottom && self.stands_in();
                if went >= DECIDING && went > along.abs() {
                    if keys {
                        self.pull_keys(finger, edge, at, time);
                        return true;
                    }
                    if stands_in && !self.dock_rises_at(start) {
                        self.stand_in(finger, start, at, time);
                        return true;
                    }
                    self.release_menus(time);
                    self.touch_gesture = Some(match edge {
                        Edge::Top => self.swiped_down(finger, start),
                        Edge::Bottom | Edge::Left | Edge::Right => TouchGesture::Rising {
                            finger,
                            edge,
                            start,
                            dock: false,
                        },
                    });
                    self.edge_followed(start, at, time);
                } else if stands_in && along.abs() >= DECIDING && went > -DECIDING {
                    self.stand_in(finger, start, at, time);
                } else if along.abs() >= DECIDING || went <= -DECIDING {
                    self.release_resting();
                }
            }
            Some(TouchGesture::Rising { start, .. } | TouchGesture::Lowering { start, .. }) => {
                let start = *start;
                self.edge_followed(start, at, time);
            }
            Some(TouchGesture::Pulling { start, .. }) => {
                let down = at.y - start.y;
                self.layer_pull_follow(down, time.instant());
            }
            Some(TouchGesture::Keys { output, .. }) => {
                let x = at.x - f64::from(output_area(output).loc.x);
                self.keys_pull_follow(x);
            }
            Some(TouchGesture::Standing { at: last, .. }) => {
                let delta = at - *last;
                *last = at;
                self.gesture(Gesture::SwipeUpdate { delta }, time);
            }
            Some(TouchGesture::Spent { .. }) | None => {}
        }
        true
    }

    fn pull_keys(&mut self, finger: u32, edge: Edge, at: Point<f64, Logical>, time: InputTime) {
        let Some(output) = self.output_at(at) else {
            self.touch_gesture = Some(TouchGesture::Spent { finger });
            return;
        };
        self.release_menus(time);
        let x = at.x - f64::from(output_area(&output).loc.x);
        self.keys_pull_begin(output.clone(), edge == Edge::Left, x);
        self.touch_gesture = Some(TouchGesture::Keys { finger, output });
    }

    fn swiped_down(&mut self, finger: u32, start: Point<f64, Logical>) -> TouchGesture {
        let output = self.output_at(start);
        if let Some(output) = output.clone().filter(|output| self.bar_covered(output)) {
            let height = f64::from(bar_height(&output));
            TouchGesture::Lowering {
                finger,
                start,
                output,
                height,
            }
        } else if let Some(output) =
            output.filter(|output| self.mobile_output().as_ref() == Some(output))
        {
            self.center_pull_begin(output);
            TouchGesture::Pulling { finger, start }
        } else {
            self.shell_actions.activate("control-center");
            TouchGesture::Spent { finger }
        }
    }

    fn edge_followed(
        &mut self,
        start: Point<f64, Logical>,
        at: Point<f64, Logical>,
        time: InputTime,
    ) {
        if let Some(TouchGesture::Lowering { output, height, .. }) = &self.touch_gesture {
            let (output, down) = (output.clone(), (at.y - start.y) / height.max(1.0));
            self.lower_bar(&output, down);
        } else {
            self.dock_rises(start, at, time);
        }
    }

    fn dock_rises(&mut self, start: Point<f64, Logical>, at: Point<f64, Logical>, time: InputTime) {
        let stands_in = self.stands_in();
        let Some(TouchGesture::Rising {
            finger, dock, edge, ..
        }) = self.touch_gesture.as_mut()
        else {
            return;
        };
        if *dock {
            return;
        }
        let (rise, _) = away_from(*edge, start, at);
        if rise > DOCK_ZONE {
            *dock = true;
            let (finger, edge) = (*finger, *edge);
            self.shell_actions.activate("reveal-dock");
            // Counted from past the dock: from the edge, the overview would
            // jump part of the way open as the dock went out.
            if stands_in && edge == Edge::Bottom {
                let past_dock = Point::from((start.x, start.y - DOCK_ZONE));
                self.stand_in(finger, past_dock, at, time);
            }
        } else {
            self.shell_actions
                .activate_with("dock-risen", Some(rise.max(0.0).to_variant()));
        }
    }

    fn fingers_moved(
        &mut self,
        was: Option<Doing>,
        doing: Option<Doing>,
        delta: Point<f64, Logical>,
        moved: Point<f64, Logical>,
        scale: f64,
        time: InputTime,
    ) {
        match (was, doing) {
            (_, None) => {}
            (None, Some(Doing::Swipe)) => {
                self.swipe_begin_on_screen(time);
                self.gesture(Gesture::SwipeUpdate { delta: moved }, time);
            }
            (Some(_), Some(Doing::Swipe)) => self.gesture(Gesture::SwipeUpdate { delta }, time),
            (was, Some(Doing::Pinch)) => {
                if was.is_none() {
                    self.gesture(Gesture::PinchBegin { fingers: 3 }, time);
                }
                let rotation = 0.0;
                self.gesture(
                    Gesture::PinchUpdate {
                        delta,
                        scale,
                        rotation,
                    },
                    time,
                );
            }
        }
    }

    fn fingers_ended(&mut self, doing: Option<Doing>, cancelled: bool, time: InputTime) {
        match doing {
            Some(Doing::Swipe) => self.gesture(Gesture::SwipeEnd { cancelled }, time),
            Some(Doing::Pinch) => self.gesture(Gesture::PinchEnd { cancelled }, time),
            None => {}
        }
    }

    pub(crate) fn touch_gesture_up(&mut self, id: u32, time: InputTime) -> bool {
        let Some(gesture) = &self.touch_gesture else {
            return false;
        };
        // Lifted, the finger is out of those placed already, so a swipe
        // takes any finger as its own.
        let held = gesture.holds(id, &self.finger_places)
            || matches!(gesture, TouchGesture::Fingers { .. });
        if !held {
            return false;
        }
        match self.touch_gesture.take() {
            Some(mut fingers @ TouchGesture::Fingers { .. }) if !self.finger_places.is_empty() => {
                fingers.recount(&self.finger_places);
                self.touch_gesture = Some(fingers);
            }
            Some(TouchGesture::Fingers { doing, .. }) => self.fingers_ended(doing, false, time),
            Some(resting @ TouchGesture::Resting { .. }) => {
                self.touch_gesture = Some(resting);
                self.release_resting();
                self.deliver_up(id, time);
                self.touch_frame();
            }
            Some(TouchGesture::Rising { dock: false, .. }) => {
                self.shell_actions.activate("reveal-dock");
            }
            Some(TouchGesture::Lowering { .. }) => self.let_go_of_bar(),
            Some(TouchGesture::Pulling { .. }) => self.layer_pull_let_go(false, time.instant()),
            Some(TouchGesture::Keys { .. }) => self.keys_pull_let_go(false),
            Some(TouchGesture::Standing { .. }) => {
                if !self.swipe_home(time.instant()) {
                    self.gesture(Gesture::SwipeEnd { cancelled: false }, time);
                }
            }
            Some(TouchGesture::Rising { dock: true, .. } | TouchGesture::Spent { .. }) | None => {}
        }
        true
    }

    pub(crate) fn touch_gesture_cancelled(&mut self, id: u32) -> bool {
        let held = self
            .touch_gesture
            .as_ref()
            .is_some_and(|gesture| gesture.holds(id, &self.finger_places));
        if !held {
            return false;
        }
        match self.touch_gesture.take() {
            Some(TouchGesture::Fingers { doing, .. }) => {
                self.fingers_ended(doing, true, InputTime::now());
            }
            Some(TouchGesture::Rising { dock: false, .. }) => {
                self.shell_actions.activate("reveal-dock");
            }
            Some(TouchGesture::Lowering { .. }) => self.let_go_of_bar(),
            Some(TouchGesture::Pulling { .. }) => self.layer_pull_let_go(true, Instant::now()),
            Some(TouchGesture::Keys { .. }) => self.keys_pull_let_go(true),
            Some(TouchGesture::Standing { .. }) => {
                self.gesture(Gesture::SwipeEnd { cancelled: true }, InputTime::now());
            }
            _ => {}
        }
        true
    }

    pub(crate) fn go_home(&mut self) {
        if !self.shell.windows.iter().any(|window| window.aside) {
            self.toggle_show_desktop();
        }
        self.subscribers
            .retain_mut(|subscriber| subscriber.tell(&Event::Home));
    }
}

fn dock_edge(output: &Output) -> Edge {
    let map = map_of(output);
    let Some(dock) = map.layers().find(|layer| layer.namespace() == DOCK) else {
        return Edge::Bottom;
    };
    let anchor = dock.asked().anchor;
    match (
        anchor.contains(Anchor::Left),
        anchor.contains(Anchor::Right),
    ) {
        (true, false) => Edge::Left,
        (false, true) => Edge::Right,
        _ => Edge::Bottom,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_finger_is_on_the_top_edge_within_its_band() {
        let area = Rectangle::new((0.0, 100.0).into(), (800.0, 600.0).into());
        assert!(on_edge(area, Edge::Top, (400.0, 105.0).into()));
        assert!(!on_edge(area, Edge::Top, (400.0, 140.0).into()));
        assert!(!on_edge(area, Edge::Top, (400.0, 95.0).into()));
    }

    #[test]
    fn a_finger_is_on_the_bottom_edge_within_its_band() {
        let area = Rectangle::new((0.0, 0.0).into(), (800.0, 600.0).into());
        assert!(on_edge(area, Edge::Bottom, (400.0, 595.0).into()));
        assert!(!on_edge(area, Edge::Bottom, (400.0, 560.0).into()));
        assert!(!on_edge(area, Edge::Bottom, (400.0, 5.0).into()));
    }

    #[test]
    fn a_finger_on_a_side_goes_away_from_it_across() {
        let area = Rectangle::new((100.0, 0.0).into(), (800.0, 600.0).into());
        assert!(on_edge(area, Edge::Left, (105.0, 300.0).into()));
        assert!(on_edge(area, Edge::Right, (895.0, 300.0).into()));
        assert!(!on_edge(area, Edge::Right, (105.0, 300.0).into()));
        let start = (895.0, 300.0).into();
        assert_eq!(
            away_from(Edge::Right, start, (855.0, 310.0).into()),
            (40.0, 10.0)
        );
        assert_eq!(
            away_from(Edge::Left, (105.0, 300.0).into(), (145.0, 290.0).into()),
            (40.0, -10.0)
        );
    }
}
