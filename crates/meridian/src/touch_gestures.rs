//! Touchscreen gestures. A finger landing on an edge is held back from what
//! is under it until it is known whether it swipes in: from the top it opens
//! the Control Center; from the bottom it shows the dock, the overview or
//! home, the window in front following it; in tablet mode, from a side it
//! goes back. Two fingers rising together from the bottom show the dock. Three fingers or more are the touchpad's three-finger swipe and
//! pinch: the overview up and down, the workspaces across, the window in
//! use into fullscreen spread apart and out of it pinched. Anything else
//! reaches what is under the fingers as it would without them.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use glib::prelude::*;
use smithay::{
    backend::input::{ButtonState, InputTime},
    backend::renderer::element::Id,
    input::keyboard::Keysym,
    output::Output,
    reexports::calloop::timer::{TimeoutAction, Timer},
    utils::{Logical, Point, Rectangle},
};
use tracing::warn;

use crate::{
    animation::Kind,
    control::{Event, KeyAction},
    gestures::Gesture,
    keyboard::KeyOrigin,
    render::CardIds,
    shell::output_area,
    state::State,
    window::WindowId,
};

const BAND: f64 = 20.0;
/// How far a finger on an edge goes before it is known what it does.
const DECIDING: f64 = 24.0;
/// How far three fingers go together, or spread apart or pinch together,
/// before it is known whether they swipe or pinch: whichever they did more.
const FINGERS_DECIDING: f64 = 16.0;
const RESTING: Duration = Duration::from_millis(300);
const DOCK_ZONE: f64 = 120.0;
const STILL: f64 = 6.0;
const PAUSE: Duration = Duration::from_millis(300);
const SHRINKING: f64 = 1.5;
const SMALLEST: f64 = 0.3;
pub(crate) const BACK: f64 = 64.0;
const CONTROL_CENTER: f64 = 48.0;
/// How far two fingers rise from the bottom, and how long after landing,
/// for the dock to show.
const DOCK_RISE: f64 = 32.0;
const DOCK_HOLD: Duration = Duration::from_millis(250);
const TOGETHER: Duration = Duration::from_millis(250);
const HANDLE_SHOWN: Duration = Duration::from_secs(3);
const HANDLE_WIDTH: f64 = 120.0;
const HANDLE_HEIGHT: f64 = 5.0;
const HANDLE_MARGIN: f64 = 8.0;
/// The back arrow's round card, and how far in from the edge it comes.
pub(crate) const ARROW_SIZE: f64 = 48.0;
const ARROW_MARGIN: f64 = 12.0;
const BTN_SIDE: u32 = 0x113;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Edge {
    Top,
    Bottom,
    Left,
    Right,
}

impl Edge {
    fn of(area: Rectangle<f64, Logical>, at: Point<f64, Logical>) -> Option<Self> {
        let distances = [
            (at.y - area.loc.y, Self::Top),
            (area.loc.y + area.size.h - at.y, Self::Bottom),
            (at.x - area.loc.x, Self::Left),
            (area.loc.x + area.size.w - at.x, Self::Right),
        ];
        distances
            .into_iter()
            .filter(|&(distance, _)| (0.0..BAND).contains(&distance))
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, edge)| edge)
    }

    fn travel(self, from: Point<f64, Logical>, to: Point<f64, Logical>) -> (f64, f64) {
        let moved = to - from;
        match self {
            Self::Top => (moved.y, moved.x),
            Self::Bottom => (-moved.y, moved.x),
            Self::Left => (moved.x, moved.y),
            Self::Right => (-moved.x, moved.y),
        }
    }
}

#[derive(Debug)]
pub(crate) enum TouchGesture {
    Resting {
        finger: u32,
        edge: Edge,
        start: Point<f64, Logical>,
        at: Point<f64, Logical>,
        down: Instant,
        time: InputTime,
    },
    Swiping {
        finger: u32,
        edge: Edge,
        start: Point<f64, Logical>,
        at: Point<f64, Logical>,
        done: bool,
    },
    Rising {
        finger: u32,
        start: Point<f64, Logical>,
        at: Point<f64, Logical>,
        still: (Point<f64, Logical>, Instant),
        window: Option<WindowId>,
        overview: bool,
        dock: bool,
    },
    Dock {
        start: HashMap<u32, Point<f64, Logical>>,
        down: Instant,
        risen: bool,
        shown: bool,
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
            | Self::Swiping { finger, .. }
            | Self::Rising { finger, .. } => *finger == id,
            Self::Dock { start, .. } => start.contains_key(&id),
            Self::Fingers { .. } => places.contains_key(&id),
        }
    }
}

#[derive(Debug)]
pub(crate) struct BackArrow {
    pub output: Output,
    /// Left or right.
    pub edge: Edge,
    /// Where the finger is, along the side.
    pub y: f64,
    /// How far in the finger went.
    pub reach: f64,
    pub card: CardIds,
    pub icon: Id,
}

impl BackArrow {
    fn new(output: Output, edge: Edge, y: f64) -> Self {
        Self {
            output,
            edge,
            y,
            reach: 0.0,
            card: CardIds::new(),
            icon: Id::new(),
        }
    }

    /// How far it is drawn in, from none to whole.
    pub fn shown(&self) -> f64 {
        (self.reach / BACK).clamp(0.0, 1.0)
    }

    /// Where its card is in the layout: in from beyond the edge, as far as
    /// it is shown, beside the finger.
    pub fn frame(&self) -> Rectangle<f64, Logical> {
        let area = output_area(&self.output).to_f64();
        let travel = ARROW_SIZE + ARROW_MARGIN;
        let x = match self.edge {
            Edge::Right => area.loc.x + area.size.w - self.shown() * travel,
            _ => area.loc.x - ARROW_SIZE + self.shown() * travel,
        };
        let y =
            (self.y - ARROW_SIZE / 2.0).clamp(area.loc.y, area.loc.y + area.size.h - ARROW_SIZE);
        Rectangle::new((x, y).into(), (ARROW_SIZE, ARROW_SIZE).into())
    }
}

#[derive(Debug)]
pub(crate) struct BottomHandle {
    pub output: Output,
    shown: Instant,
    pub id: Id,
}

impl BottomHandle {
    /// Where it is in the layout: in the middle of the display's bottom.
    pub fn frame(&self) -> Rectangle<f64, Logical> {
        let area = output_area(&self.output).to_f64();
        Rectangle::new(
            (
                area.loc.x + (area.size.w - HANDLE_WIDTH) / 2.0,
                area.loc.y + area.size.h - HANDLE_MARGIN - HANDLE_HEIGHT,
            )
                .into(),
            (HANDLE_WIDTH, HANDLE_HEIGHT).into(),
        )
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
        let now = Instant::now();
        let on_bottom = self.edge_at(at) == Some(Edge::Bottom);
        match &mut self.touch_gesture {
            Some(fingers @ TouchGesture::Fingers { .. }) => {
                fingers.recount(&self.finger_places);
                return true;
            }
            Some(
                TouchGesture::Swiping { .. }
                | TouchGesture::Rising { .. }
                | TouchGesture::Dock { .. },
            ) => return true,
            Some(TouchGesture::Resting {
                finger,
                edge: Edge::Bottom,
                start,
                down,
                ..
            }) if now.duration_since(*down) < TOGETHER && on_bottom => {
                let start = HashMap::from([(*finger, *start), (id, at)]);
                self.touch_gesture = Some(TouchGesture::Dock {
                    start,
                    down: now,
                    risen: false,
                    shown: false,
                });
                return true;
            }
            Some(TouchGesture::Resting { .. }) => self.release_resting(),
            None => {}
        }
        if self.finger_places.len() >= 3 && !self.locked() && !self.desktop_out_of_reach() {
            self.withdraw_touches();
            self.touch_gesture = Some(TouchGesture::fingers(&self.finger_places));
            return true;
        }
        if self.finger_places.len() > 1 {
            return false;
        }
        let Some(edge) = self.edge_at(at) else {
            return false;
        };
        self.touch_gesture = Some(TouchGesture::Resting {
            finger: id,
            edge,
            start: at,
            at,
            down: now,
            time,
        });
        let timer = self.loop_handle.insert_source(
            Timer::from_duration(RESTING),
            move |_, (), state: &mut State| {
                if matches!(
                    state.touch_gesture,
                    Some(TouchGesture::Resting { finger, down, .. })
                        if finger == id && down == now
                ) {
                    state.release_resting();
                }
                TimeoutAction::Drop
            },
        );
        if let Err(error) = timer {
            warn!("a finger resting on an edge is not timed: {error}");
        }
        true
    }

    fn edge_at(&self, at: Point<f64, Logical>) -> Option<Edge> {
        if self.locked() {
            return None;
        }
        let output = self.output_at(at)?;
        let edge = Edge::of(output_area(&output).to_f64(), at)?;
        let open = match edge {
            Edge::Top => true,
            Edge::Bottom => !self.overview_active(),
            Edge::Left | Edge::Right => self.swipes_alone(edge),
        };
        open.then_some(edge)
    }

    fn swipes_alone(&self, edge: Edge) -> bool {
        matches!(edge, Edge::Top | Edge::Bottom) || self.tablet_mode() && !self.overview_active()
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
                edge,
                start,
                at: last,
                ..
            }) => {
                *last = at;
                let (edge, start) = (*edge, *start);
                let (inward, along) = edge.travel(start, at);
                let swipes_in = inward >= DECIDING && inward > along.abs();
                if swipes_in && edge == Edge::Bottom && self.bottom_covered(start) {
                    self.show_bottom_handle(start);
                    self.release_resting();
                } else if swipes_in && edge == Edge::Bottom {
                    self.start_rising(id, start, at);
                } else if swipes_in && self.swipes_alone(edge) {
                    self.start_edge_swipe(id, edge, start, at);
                } else if swipes_in || along.abs() >= DECIDING || inward <= -DECIDING {
                    self.release_resting();
                }
            }
            Some(TouchGesture::Swiping { at: last, .. }) => {
                *last = at;
                self.edge_swipe_moved();
            }
            Some(TouchGesture::Rising { at: last, .. }) => {
                *last = at;
                self.rising_moved();
            }
            Some(TouchGesture::Dock { .. }) => self.dock_fingers_moved(),
            None => {}
        }
        true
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
                self.gesture(Gesture::SwipeBegin { fingers: 3 }, time);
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

    fn start_edge_swipe(
        &mut self,
        finger: u32,
        edge: Edge,
        start: Point<f64, Logical>,
        at: Point<f64, Logical>,
    ) {
        if matches!(edge, Edge::Left | Edge::Right)
            && let Some(output) = self.output_at(start)
        {
            self.shell.back_arrow = Some(BackArrow::new(output, edge, at.y));
        }
        self.touch_gesture = Some(TouchGesture::Swiping {
            finger,
            edge,
            start,
            at,
            done: false,
        });
        self.edge_swipe_moved();
    }

    fn bottom_covered(&self, at: Point<f64, Logical>) -> bool {
        let Some(output) = self.output_at(at) else {
            return false;
        };
        let handled = self
            .shell
            .bottom_handle
            .as_ref()
            .is_some_and(|handle| handle.output == output);
        !handled
            && self
                .front_on(&output.name())
                .and_then(|id| self.shell.window(id))
                .is_some_and(|window| window.covers(&output))
    }

    fn show_bottom_handle(&mut self, at: Point<f64, Logical>) {
        let Some(output) = self.output_at(at) else {
            return;
        };
        let shown = Instant::now();
        self.shell.bottom_handle = Some(BottomHandle {
            output,
            shown,
            id: Id::new(),
        });
        let timer = self.loop_handle.insert_source(
            Timer::from_duration(HANDLE_SHOWN),
            move |_, (), state: &mut State| {
                if state
                    .shell
                    .bottom_handle
                    .as_ref()
                    .is_some_and(|handle| handle.shown == shown)
                {
                    state.shell.bottom_handle = None;
                    state.queue_frame();
                }
                TimeoutAction::Drop
            },
        );
        if let Err(error) = timer {
            warn!("the handle at the bottom is not timed: {error}");
        }
        self.queue_frame();
    }

    fn start_rising(&mut self, finger: u32, start: Point<f64, Logical>, at: Point<f64, Logical>) {
        self.shell.bottom_handle = None;
        let window = self
            .output_at(start)
            .and_then(|output| self.front_on(&output.name()));
        self.touch_gesture = Some(TouchGesture::Rising {
            finger,
            start,
            at,
            still: (at, Instant::now()),
            window,
            overview: false,
            dock: false,
        });
        self.rising_moved();
    }

    fn rising_moved(&mut self) {
        let Some(TouchGesture::Rising {
            start,
            at,
            still,
            window,
            overview,
            dock,
            ..
        }) = self.touch_gesture.as_mut()
        else {
            return;
        };
        let (start, at, window, overview) = (*start, *at, *window, *overview);
        let rise = start.y - at.y;
        if !*dock {
            if rise > DOCK_ZONE {
                *dock = true;
                self.shell_actions.activate("reveal-dock");
            } else {
                self.shell_actions
                    .activate_with("dock-risen", Some(rise.max(0.0).to_variant()));
            }
        }
        if overview {
            return;
        }
        let now = Instant::now();
        if (at.x - still.0.x).hypot(at.y - still.0.y) >= STILL {
            *still = (at, now);
            let timer = self.loop_handle.insert_source(
                Timer::from_duration(PAUSE),
                move |_, (), state: &mut State| {
                    state.held_still(now);
                    TimeoutAction::Drop
                },
            );
            if let Err(error) = timer {
                warn!("a finger holding still is not timed: {error}");
            }
        }
        let height = self
            .output_at(start)
            .map_or(1.0, |output| f64::from(output_area(&output).size.h.max(1)));
        let Some(window) = window.and_then(|id| self.shell.window_mut(id)) else {
            return;
        };
        let rest = window.rest_pose();
        let scale = (1.0 - SHRINKING * (start.y - at.y).max(0.0) / height).max(SMALLEST);
        let anchor = Point::from((start.x, rest.frame.loc.y + rest.frame.size.h));
        let mut held = rest;
        held.frame.size = rest.frame.size.upscale(scale);
        held.frame.loc = at - (anchor - rest.frame.loc).upscale(scale);
        window.held = Some(held);
        self.queue_frame();
    }

    fn held_still(&mut self, since: Instant) {
        let Some(TouchGesture::Rising {
            start,
            at,
            still,
            window,
            overview,
            ..
        }) = self.touch_gesture.as_mut()
        else {
            return;
        };
        if still.1 != since || *overview || start.y - at.y <= DOCK_ZONE {
            return;
        }
        *overview = true;
        let window = window.take();
        self.let_go_of_picture(window);
        self.open_overview();
    }

    fn let_go_of_picture(&mut self, window: Option<WindowId>) {
        let Some(id) = window else {
            return;
        };
        let Some((held, sent)) = self
            .shell
            .window(id)
            .and_then(|window| Some((window.held?, window.motion.is_some())))
        else {
            return;
        };
        let motion = if sent {
            None
        } else {
            self.shell.motion(Kind::Restore, held, None)
        };
        if let Some(window) = self.shell.window_mut(id) {
            window.held = None;
            if motion.is_some() {
                window.set_out(motion.as_ref());
            }
        }
        self.queue_frame();
    }

    fn edge_swipe_moved(&mut self) {
        let Some(TouchGesture::Swiping {
            edge,
            start,
            at,
            done,
            ..
        }) = self.touch_gesture.as_mut()
        else {
            return;
        };
        let (inward, _) = edge.travel(*start, *at);
        match edge {
            Edge::Top if !*done && inward >= CONTROL_CENTER => {
                *done = true;
                self.shell_actions.activate("control-center");
            }
            Edge::Left | Edge::Right => {
                let y = at.y;
                if let Some(arrow) = self.shell.back_arrow.as_mut() {
                    arrow.reach = inward.max(0.0);
                    arrow.y = y;
                }
                self.queue_frame();
            }
            Edge::Top | Edge::Bottom => {}
        }
    }

    fn dock_fingers_moved(&mut self) {
        let Some(TouchGesture::Dock {
            start, down, risen, ..
        }) = self.touch_gesture.as_mut()
        else {
            return;
        };
        let rose = start.iter().all(|(id, from)| {
            self.finger_places
                .get(id)
                .is_some_and(|at| from.y - at.y >= DOCK_RISE)
        });
        if !rose || *risen {
            return;
        }
        *risen = true;
        let wait = DOCK_HOLD.saturating_sub(down.elapsed());
        let timer = self.loop_handle.insert_source(
            Timer::from_duration(wait),
            |_, (), state: &mut State| {
                if let Some(TouchGesture::Dock { shown, .. }) = state.touch_gesture.as_mut()
                    && !*shown
                {
                    *shown = true;
                    state.shell_actions.activate("reveal-dock");
                }
                TimeoutAction::Drop
            },
        );
        if let Err(error) = timer {
            warn!("two fingers held are not timed: {error}");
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
            Some(TouchGesture::Swiping {
                edge, start, at, ..
            }) => {
                let (inward, _) = edge.travel(start, at);
                self.shell.back_arrow = None;
                self.queue_frame();
                if matches!(edge, Edge::Left | Edge::Right) && inward >= BACK {
                    self.go_back();
                }
            }
            Some(TouchGesture::Rising {
                start,
                at,
                window,
                overview,
                dock,
                ..
            }) => {
                if !dock {
                    self.shell_actions.activate("reveal-dock");
                }
                if !overview && start.y - at.y > DOCK_ZONE {
                    self.go_home();
                }
                self.let_go_of_picture(window);
            }
            Some(TouchGesture::Dock { mut start, .. }) => {
                start.remove(&id);
                if start.keys().any(|id| self.finger_places.contains_key(id)) {
                    self.touch_gesture = Some(TouchGesture::Dock {
                        start,
                        down: Instant::now(),
                        risen: true,
                        shown: true,
                    });
                }
            }
            None => {}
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
            Some(TouchGesture::Rising { window, dock, .. }) => {
                if !dock {
                    self.shell_actions.activate("reveal-dock");
                }
                self.let_go_of_picture(window);
            }
            _ => {}
        }
        self.shell.back_arrow = None;
        self.queue_frame();
        true
    }

    pub(crate) fn go_home(&mut self) {
        if !self.shell.windows.iter().any(|window| window.aside) {
            self.toggle_show_desktop();
        }
        self.subscribers
            .retain_mut(|subscriber| subscriber.tell(&Event::Home));
    }

    /// What apps take as going back: Escape for a menu or a dialog, which
    /// closes it, and otherwise the mouse's back button over the window.
    pub(crate) fn go_back(&mut self) {
        let grabbed = self
            .seat
            .get_keyboard()
            .is_some_and(|keyboard| keyboard.is_grabbed());
        let focused = self.focused().and_then(|id| self.shell.window(id));
        let dialog = focused.is_some_and(|window| window.parent().is_some());
        let frame = focused.map(crate::window::Window::frame);
        if grabbed || dialog {
            self.inject_keysym(Keysym::Escape, KeyAction::Tap, KeyOrigin::Gesture);
            return;
        }
        let Some(frame) = frame else {
            return;
        };
        let time = InputTime::now();
        self.pointer_moved(crate::window::center(frame).to_f64(), time);
        self.pointer_button(BTN_SIDE, ButtonState::Pressed, time);
        self.pointer_button(BTN_SIDE, ButtonState::Released, time);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area() -> Rectangle<f64, Logical> {
        Rectangle::new((0.0, 0.0).into(), (800.0, 600.0).into())
    }

    #[test]
    fn a_finger_is_on_the_edge_whose_band_it_lands_in() {
        assert_eq!(Edge::of(area(), (400.0, 5.0).into()), Some(Edge::Top));
        assert_eq!(Edge::of(area(), (400.0, 595.0).into()), Some(Edge::Bottom));
        assert_eq!(Edge::of(area(), (3.0, 300.0).into()), Some(Edge::Left));
        assert_eq!(Edge::of(area(), (790.0, 300.0).into()), Some(Edge::Right));
        assert_eq!(Edge::of(area(), (400.0, 300.0).into()), None);
        // In a corner, the nearer edge.
        assert_eq!(Edge::of(area(), (2.0, 10.0).into()), Some(Edge::Left));
    }

    #[test]
    fn travel_is_counted_in_from_the_edge() {
        let (inward, along) = Edge::Bottom.travel((100.0, 590.0).into(), (110.0, 500.0).into());
        assert!((inward - 90.0).abs() < 1e-9 && (along - 10.0).abs() < 1e-9);
        let (inward, _) = Edge::Right.travel((795.0, 0.0).into(), (700.0, 0.0).into());
        assert!((inward - 95.0).abs() < 1e-9);
    }
}
