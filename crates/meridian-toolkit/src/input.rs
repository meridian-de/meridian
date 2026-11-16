//! The pointer and fingers on a surface's views: what they hover and
//! press, held long or dragged, what they scroll, and fingers read whole
//! by the views that ask for them.

use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

use meridian_canvas::{Curve, NodeId};
use meridian_motion::{SPRING_LOADING, Spring};

use crate::{
    haptics::Haptic,
    seat::Input,
    surface::Bounds,
    tree::{BAR_REST, Glide, Node, Place, Rest, Scrolled, Shown},
    view::{
        Axis, Cursor, Drag, DragData, DragPhase, DragPreview, DropData, DropEvent, DropPhase,
        Finger, MakesIcon, Modifiers, Phase, Pulled, Swipe, Touch, WindowControl,
    },
};

pub(crate) const LONG_PRESS: Duration = Duration::from_millis(500);

/// How long the pointer rests on a view before its tooltip shows, and
/// how soon after one went the next shows at once, the pointer going
/// along from one view to the next.
pub(crate) const TOOLTIP_WAIT: Duration = Duration::from_millis(500);
const TOOLTIP_BROWSING: Duration = Duration::from_millis(500);

pub(crate) const NEAR: f32 = 8.0;

/// How soon after a click on what moves a window another makes a double
/// click, as the default of the `gtk-double-click-time` setting; and
/// after a tap, another tap.
const DOUBLE_CLICK: Duration = Duration::from_millis(400);
const DOUBLE_TAP_REACH: f32 = 48.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum WindowAsk {
    Move,
    Control(WindowControl),
    Menu(f32, f32),
    PullShut,
    PullOpen(Pulled),
    LaunchFrom([f32; 4]),
}

/// How fast a flung scroll view slows, per second.
const DECELERATION: f32 = 4.0;

/// How fast pages are let go of at least, in pages a second, to turn on
/// to the next page instead of snapping back to the nearest.
const TURNING: f32 = 0.4;

const NOTCH: f32 = 15.0;

/// How far back a finger's way is read for how fast it went as it lifts.
const RECENT: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, PartialEq)]
enum Held {
    Touch,
    Gesture {
        dragging: bool,
        done: bool,
        long: Option<Instant>,
        held_long: bool,
    },
    Lifted(Rc<Cell<bool>>),
    Scroll {
        scroll: NodeId,
        axis: Axis,
        took: f32,
        offset: f32,
        recent: Vec<(Instant, f32)>,
    },
    Thumb {
        scroll: NodeId,
        axis: Axis,
        took: f32,
        offset: f32,
    },
}

#[derive(Debug)]
struct Press {
    by: Finger,
    target: NodeId,
    from: (f32, f32),
    at: (f32, f32),
    held: Held,
    since: Instant,
    felt: Option<Haptic>,
    keys: Modifiers,
}

#[derive(Debug)]
struct Springing {
    view: NodeId,
    opens: Option<Instant>,
    carried: DragData,
}

#[derive(Debug, Default)]
pub(crate) struct Fingers {
    pointer: Option<(f32, f32)>,
    presses: Vec<Press>,
    taking: Option<NodeId>,
    springing: Option<Springing>,
    wheeled: Option<(NodeId, Vec<(Instant, f32)>)>,
    notched: (f32, f32),
    browsing: Option<Instant>,
    rests: bool,
    clicked: Option<(Instant, (f32, f32))>,
    tapped: Option<(NodeId, Instant, (f32, f32))>,
    pub(crate) asks: Vec<WindowAsk>,
    pub(crate) felt: Vec<Haptic>,
    pub(crate) pressed: Pressed,
}

#[derive(Debug, Default)]
pub(crate) struct Pressed {
    pub(crate) opened: Vec<NodeId>,
    pub(crate) picked: bool,
}

impl Pressed {
    pub(crate) fn add(&mut self, other: Self) {
        self.opened.extend(other.opened);
        self.picked |= other.picked;
    }
}

pub(crate) struct Lift<M> {
    pub(crate) carried: DropData,
    pub(crate) thrown_away: bool,
    pub(crate) icon: MakesIcon<M>,
    pub(crate) lifting: DragPreview,
    pub(crate) ended: Option<M>,
    pub(crate) refused: Option<M>,
    pub(crate) turned_down: Rc<Cell<bool>>,
}

fn along(axis: Axis, (x, y): (f32, f32)) -> f32 {
    match axis {
        Axis::Across => x,
        Axis::Down => y,
    }
}

impl Fingers {
    pub(crate) fn cursor<M>(&self, root: &Node<M>) -> Option<Cursor> {
        let pressed = self
            .presses
            .iter()
            .find(|press| press.by == Finger::Pointer)
            .map(|press| press.from);
        Some(cursor(root, pressed.or(self.pointer)?))
    }

    pub(crate) fn take<M: Clone>(
        &mut self,
        root: &mut Node<M>,
        input: &Input,
        at: Instant,
        now: Instant,
        told: &mut Vec<M>,
        lifts: &mut Vec<Lift<M>>,
    ) -> Option<Instant> {
        let long = self.respond(root, input, at, now, told, lifts);
        long.into_iter().chain(self.rest(root, input, now)).min()
    }

    pub(crate) fn rest<M>(
        &mut self,
        root: &mut Node<M>,
        input: &Input,
        now: Instant,
    ) -> Option<Instant> {
        let pressed = match *input {
            // Moved while held, as what is dragged goes over others.
            Input::Moved {
                by: Finger::Pointer,
                ..
            } => self.presses.iter().any(|press| press.by == Finger::Pointer),
            // What it rests on can have moved out from under it.
            Input::Left
            | Input::Scroll { .. }
            | Input::ScrollEnded
            | Input::Up {
                by: Finger::Pointer,
            } => false,
            Input::Down {
                by: Finger::Pointer,
                ..
            } => true,
            _ => return None,
        };
        let scrolled = matches!(input, Input::Scroll { .. } | Input::ScrollEnded);
        if self.rests {
            let (showed, rests) = left_tooltips(root, Frame::SURFACE, self.pointer);
            self.rests = rests;
            if showed && !scrolled {
                self.browsing = Some(now + TOOLTIP_BROWSING);
            }
        } else {
            debug_assert!(!resting_in(root), "a view rests unknown to its surface");
        }
        let browsing = self.browsing.is_some_and(|until| now < until);
        let resting = Resting {
            at: self.pointer?,
            pressed,
            now,
            since: if browsing {
                now.checked_sub(TOOLTIP_WAIT).unwrap_or(now)
            } else {
                now
            },
        };
        rested(root, Frame::SURFACE, &resting, &mut self.rests)
    }

    pub(crate) fn rests(&self) -> bool {
        self.rests
    }

    fn respond<M: Clone>(
        &mut self,
        root: &mut Node<M>,
        input: &Input,
        at: Instant,
        now: Instant,
        told: &mut Vec<M>,
        lifts: &mut Vec<Lift<M>>,
    ) -> Option<Instant> {
        match *input {
            Input::Moved { by, x, y } => {
                if by == Finger::Pointer {
                    self.pointer = Some((x, y));
                    pointed(root, Frame::SURFACE, self.pointer, told);
                }
                for press in self.presses.iter_mut().filter(|press| press.by == by) {
                    press.at = (x, y);
                    match moved(root, press, at, now, told, &mut self.felt) {
                        Some(Away::Lift(lift)) => lifts.push(lift),
                        Some(Away::Window) => self.asks.push(WindowAsk::Move),
                        Some(Away::Layer) => self.asks.push(WindowAsk::PullShut),
                        Some(Away::Opens(pulled)) => self.asks.push(WindowAsk::PullOpen(pulled)),
                        None => {}
                    }
                }
            }
            Input::Left => {
                // Held, the pointer leaves only as something else takes it,
                // as the compositor does for its drag, and the button will not
                // be heard letting go.
                let (lost, kept) = std::mem::take(&mut self.presses)
                    .into_iter()
                    .partition(|press| press.by == Finger::Pointer);
                self.presses = kept;
                for press in lost {
                    ended(root, &press, true, at, now, told, &mut self.felt);
                }
                self.pointer = None;
                self.notched = (0.0, 0.0);
                pointed(root, Frame::SURFACE, None, told);
                self.let_go_of_pages(root, at, now);
            }
            Input::ScrollEnded => self.let_go_of_pages(root, at, now),
            Input::Down { by, x, y, keys } => {
                if by == Finger::Pointer {
                    self.pointer = Some((x, y));
                }
                self.presses.retain(|press| press.by != by);
                stop_glides(root, Frame::SURFACE, (x, y), now);
                let (target, held) = (by == Finger::Pointer)
                    .then(|| take_thumb(root, (x, y)))
                    .flatten()
                    .or_else(|| reading_fingers(root, (x, y)).map(|target| (target, Held::Touch)))
                    .or_else(|| gesture(root, (x, y), now))?;
                let mut press = Press {
                    by,
                    target,
                    from: (x, y),
                    at: (x, y),
                    held,
                    since: at,
                    felt: None,
                    keys,
                };
                if press.held == Held::Touch {
                    touched(root, &press, Phase::Down, told);
                    felt_touch(root, &mut press, Phase::Down, &mut self.felt);
                }
                let long = match press.held {
                    Held::Gesture { long, .. } => long,
                    _ => None,
                };
                self.presses.push(press);
                return long;
            }
            Input::Up { by } => self.let_go(root, by, at, now, told),
            Input::Cancelled => {
                let (cancelled, kept) = std::mem::take(&mut self.presses)
                    .into_iter()
                    .partition(|press| press.by != Finger::Pointer);
                self.presses = kept;
                for press in cancelled {
                    ended(root, &press, true, at, now, told, &mut self.felt);
                }
            }
            Input::Scroll { dx, dy, notches } => {
                self.scroll(root, (dx, dy), notches, at, now, told);
            }
            // The focus takes the keyboard, what input methods compose and
            // what is pasted; the views taking it, what is carried.
            Input::Secondary { .. }
            | Input::SecondaryUp { .. }
            | Input::Middle { .. }
            | Input::DragData(_)
            | Input::Focused(_)
            | Input::Key(_)
            | Input::Typing(_)
            | Input::Composed { .. }
            | Input::Pasted(_) => {}
        }
        None
    }

    fn let_go<M: Clone>(
        &mut self,
        root: &mut Node<M>,
        by: Finger,
        at: Instant,
        now: Instant,
        told: &mut Vec<M>,
    ) {
        let Some(index) = self.presses.iter().position(|press| press.by == by) else {
            return;
        };
        let press = self.presses.remove(index);
        if let Held::Lifted(turned_down) = &press.held {
            turned_down.set(true);
        }
        self.ask_of_window(root, &press, now);
        self.double_tap(root, &press, at, told);
        let pressed = ended(root, &press, false, at, now, told, &mut self.felt);
        self.pressed.add(pressed);
    }

    fn ask_of_window<M>(&mut self, root: &Node<M>, press: &Press, now: Instant) {
        let Held::Gesture {
            dragging: false,
            done: false,
            ..
        } = press.held
        else {
            return;
        };
        let Some((node, frame)) = find(root, press.target, Frame::SURFACE) else {
            return;
        };
        if !frame.covers(node, press.at) {
            return;
        }
        if node.handlers.press.is_some() || node.handlers.finger_press.is_some() {
            self.asks.push(WindowAsk::LaunchFrom(icon_in(node, frame)));
        }
        if let Some(control) = node.handlers.window {
            self.asks.push(WindowAsk::Control(control));
        } else if node.handlers.moves_window && !node.handlers.pressable() {
            let again = self.clicked.take().is_some_and(|(when, (x, y))| {
                now.saturating_duration_since(when) <= DOUBLE_CLICK
                    && f32::hypot(press.at.0 - x, press.at.1 - y) <= NEAR
            });
            if again {
                self.asks.push(WindowAsk::Control(WindowControl::Maximize));
            } else {
                self.clicked = Some((now, press.at));
            }
        }
    }

    fn double_tap<M: Clone>(
        &mut self,
        root: &Node<M>,
        press: &Press,
        at: Instant,
        told: &mut Vec<M>,
    ) {
        let last = self.tapped.take();
        let alone = self.presses.iter().all(|other| other.by == Finger::Pointer);
        let tap = matches!(press.by, Finger::Touch(_))
            && alone
            && matches!(
                press.held,
                Held::Gesture {
                    dragging: false,
                    done: false,
                    ..
                }
            )
            && f32::hypot(press.at.0 - press.from.0, press.at.1 - press.from.1) <= NEAR
            && at.saturating_duration_since(press.since) < LONG_PRESS;
        let Some(tapped) = find(root, press.target, Frame::SURFACE)
            .filter(|(node, frame)| tap && frame.covers(node, press.at))
            .and_then(|(node, _)| node.handlers.double_tap.as_ref())
        else {
            return;
        };
        let again = last.is_some_and(|(target, lifted, (x, y))| {
            target == press.target
                && press
                    .since
                    .checked_duration_since(lifted)
                    .is_some_and(|between| between <= DOUBLE_CLICK)
                && f32::hypot(press.at.0 - x, press.at.1 - y) <= DOUBLE_TAP_REACH
        });
        if again {
            told.push(tapped.clone());
        } else {
            self.tapped = Some((press.target, at, press.at));
        }
    }

    pub(crate) fn secondary_on_window<M>(&mut self, root: &Node<M>, at: (f32, f32)) {
        let handle = deepest(root, Frame::SURFACE, at, &|node| {
            node.handlers.moves_window || node.handlers.secondary.is_some()
        })
        .and_then(|id| find(root, id, Frame::SURFACE));
        if handle.is_some_and(|(node, _)| node.handlers.secondary.is_none()) {
            self.asks.push(WindowAsk::Menu(at.0, at.1));
        }
    }

    pub(crate) fn carried<M>(
        &mut self,
        root: &Node<M>,
        carry: &DropEvent,
        now: Instant,
        told: &mut Vec<M>,
    ) -> bool {
        let resting = match carry.phase {
            DropPhase::Over => deepest(root, Frame::SURFACE, (carry.x, carry.y), &|node| {
                node.handlers.spring_loaded.is_some()
            }),
            DropPhase::Left | DropPhase::Dropped(_) => None,
        };
        self.springing = resting.map(|view| match self.springing.take() {
            Some(springing) if springing.view == view => Springing {
                carried: carry.carried.clone(),
                ..springing
            },
            _ => Springing {
                view,
                opens: Some(now + SPRING_LOADING),
                carried: carry.carried.clone(),
            },
        });
        let under = deepest(root, Frame::SURFACE, (carry.x, carry.y), &|node| {
            node.handlers.carried.is_some()
        });
        let tell = |id: NodeId, phase: DropPhase| {
            let (node, _) = find(root, id, Frame::SURFACE)?;
            node.handlers.carried.as_ref().and_then(|carried| {
                carried(DropEvent {
                    carried: carry.carried.clone(),
                    phase,
                    x: carry.x,
                    y: carry.y,
                })
            })
        };
        let taking = self.taking.take();
        let stays = taking.filter(|&taking| Some(taking) == under);
        let left = match carry.phase {
            DropPhase::Over | DropPhase::Dropped(_) => taking.filter(|_| stays.is_none()),
            DropPhase::Left => taking,
        };
        if let Some(left) = left {
            told.extend(tell(left, DropPhase::Left));
        }
        match &carry.phase {
            DropPhase::Over => {
                let taken = under.and_then(|id| tell(id, DropPhase::Over).map(|told| (id, told)));
                self.taking = taken.as_ref().map(|(id, _)| *id);
                told.extend(taken.map(|(_, taken)| taken));
            }
            // Only where it was taken.
            DropPhase::Dropped(text) => {
                told.extend(stays.and_then(|id| tell(id, DropPhase::Dropped(text.clone()))));
            }
            DropPhase::Left => {}
        }
        self.taking.is_some()
    }

    fn scroll<M>(
        &mut self,
        root: &mut Node<M>,
        (dx, dy): (f32, f32),
        notches: bool,
        at: Instant,
        now: Instant,
        told: &mut Vec<M>,
    ) {
        let Some(pointer) = self.pointer else {
            return;
        };
        if let Some(turned) = turned(root, pointer) {
            let (dx, dy) = if notches {
                (dx, dy)
            } else {
                self.notched.0 += dx / NOTCH;
                self.notched.1 += dy / NOTCH;
                let whole = (self.notched.0.trunc(), self.notched.1.trunc());
                self.notched = (self.notched.0 - whole.0, self.notched.1 - whole.1);
                whole
            };
            if dx != 0.0 || dy != 0.0 {
                told.push(turned(dx, dy));
            }
            return;
        }
        if let Some((id, offset)) = wheel(root, pointer, (dx, dy), notches, now) {
            let (_, recent) = self.wheeled.get_or_insert_with(|| (id, Vec::new()));
            recent.retain(|(when, _)| at.saturating_duration_since(*when) <= RECENT);
            // As a finger moving the other way.
            recent.push((at, -offset));
        }
    }

    fn let_go_of_pages<M>(&mut self, root: &mut Node<M>, at: Instant, now: Instant) {
        if let Some((id, recent)) = self.wheeled.take() {
            rest(root, id, speed(&recent, at), now);
        }
    }

    pub(crate) fn tick<M: Clone>(
        &mut self,
        root: &mut Node<M>,
        now: Instant,
        told: &mut Vec<M>,
    ) -> Option<Instant> {
        for press in &mut self.presses {
            let Held::Gesture {
                done,
                long,
                held_long,
                ..
            } = &mut press.held
            else {
                continue;
            };
            if long.is_some_and(|long| long <= now) {
                *long = None;
                *held_long = true;
                if let Some(holder) = holder(root, press.target)
                    && let Some((node, _)) = find(root, holder, Frame::SURFACE)
                    && let Some(long_press) = &node.handlers.long_press
                    && (press.by != Finger::Pointer || !node.handlers.held_by_fingers)
                {
                    *done = true;
                    told.push(long_press.clone());
                    self.felt.push(Haptic::Press);
                }
            }
        }
        if let Some(springing) = &mut self.springing
            && springing.opens.is_some_and(|opens| opens <= now)
        {
            springing.opens = None;
            if let Some((node, _)) = find(root, springing.view, Frame::SURFACE)
                && let Some(rested) = &node.handlers.spring_loaded
            {
                told.extend(rested(&springing.carried));
            }
        }
        self.presses
            .iter()
            .filter_map(|press| match press.held {
                Held::Gesture { long, .. } => long,
                _ => None,
            })
            .chain(self.rests.then(|| rested_long(root, now)).flatten())
            .chain(
                self.springing
                    .as_ref()
                    .and_then(|springing| springing.opens),
            )
            .chain(self.bars(root, now))
            .min()
    }

    fn bars<M>(&self, root: &mut Node<M>, now: Instant) -> Option<Instant> {
        let over = self
            .pointer
            .and_then(|pointer| bar_at(root, pointer, false));
        rest_bars(root, over, now)
    }

    pub(crate) fn mark<M>(&self, root: &mut Node<M>) {
        mark(root, Frame::SURFACE, self.pointer, &self.presses, false);
    }
}

pub(crate) fn drawn_at<M>(node: &Node<M>) -> Place {
    let (x, y) = node
        .look
        .drawn_at
        .map_or((node.place.x, node.place.y), |at| (at.x, at.y));
    Place {
        x: x + node.look.offset.x,
        y: y + node.look.offset.y,
        ..node.place
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Frame {
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) scale: f32,
    pub(crate) top: Option<f32>,
}

impl Frame {
    pub(crate) const SURFACE: Self = Self {
        x: 0.0,
        y: 0.0,
        scale: 1.0,
        top: None,
    };

    pub(crate) fn of<M>(self, node: &Node<M>) -> Self {
        let place = drawn_at(node);
        let scale = node.look.scale;
        let (x, y) = (
            place.x + place.width * (1.0 - scale) / 2.0,
            place.y + place.height * (1.0 - scale) / 2.0,
        );
        let mut y = self.y + y * self.scale;
        if let (Some(sticky), Some(top)) = (node.stuck, self.top) {
            let highest = top + sticky.top * self.scale;
            if y < highest {
                y = highest.min(self.y + sticky.until * self.scale).max(y);
            }
        }
        Self {
            x: self.x + x * self.scale,
            y,
            scale: self.scale * scale,
            top: self.top,
        }
    }

    pub(crate) fn within<M>(self, node: &Node<M>) -> Self {
        let (dx, dy) = unlaid(node);
        let top = match node.shown {
            Shown::Scroll(_) => Some(self.y),
            _ => self.top,
        };
        Self {
            x: self.x - dx * self.scale,
            y: self.y - dy * self.scale,
            top,
            ..self
        }
    }

    pub(crate) fn local(self, (x, y): (f32, f32)) -> Option<(f32, f32)> {
        (self.scale > 0.0).then(|| ((x - self.x) / self.scale, (y - self.y) / self.scale))
    }

    fn covers<M>(self, node: &Node<M>, at: (f32, f32)) -> bool {
        let reach = node.handlers.reach;
        self.local(at).is_some_and(|(x, y)| {
            x >= -reach.left
                && y >= -reach.top
                && x < node.place.width + reach.right
                && y < node.place.height + reach.bottom
        })
    }

    fn may_hold<M>(self, node: &Node<M>, at: (f32, f32)) -> bool {
        node.handlers.spills || self.covers(node, at)
    }
}

fn icon_in<M>(node: &Node<M>, frame: Frame) -> [f32; 4] {
    fn first<M>(node: &Node<M>, frame: Frame) -> Option<[f32; 4]> {
        match &node.shown {
            // Drawn at its size in the middle of its place, as `draw` has it.
            Shown::Icon(icon) => {
                let [x, y, width, height] = drawn_over(node, frame);
                let size = icon.size * frame.scale;
                return Some([
                    x + ((width - size) / 2.0).floor(),
                    y + ((height - size) / 2.0).floor(),
                    size,
                    size,
                ]);
            }
            Shown::Picture(_) => return Some(drawn_over(node, frame)),
            _ => {}
        }
        let inner = frame.within(node);
        node.children
            .iter()
            .filter(|child| node.shown.shows(child))
            .find_map(|child| first(child, inner.of(child)))
    }
    first(node, frame).unwrap_or_else(|| drawn_over(node, frame))
}

fn drawn_over<M>(node: &Node<M>, frame: Frame) -> [f32; 4] {
    [
        frame.x,
        frame.y,
        node.place.width * frame.scale,
        node.place.height * frame.scale,
    ]
}

pub(crate) fn unlaid<M>(node: &Node<M>) -> (f32, f32) {
    let Shown::Scroll(scrolled) = &node.shown else {
        return (0.0, 0.0);
    };
    // Layout moves it by whole pixels too.
    let moved = scrolled.offset.round() - scrolled.laid;
    match scrolled.axis {
        Axis::Across => (moved, 0.0),
        Axis::Down => (0.0, moved),
    }
}

pub(crate) fn solid<M>(node: &Node<M>, parent: Frame, found: &mut Vec<Bounds>) {
    let frame = parent.of(node);
    if node.handlers.solid {
        let (left, top) = (frame.x.floor(), frame.y.floor());
        let (right, bottom) = (
            (frame.x + node.place.width * frame.scale).ceil(),
            (frame.y + node.place.height * frame.scale).ceil(),
        );
        #[expect(
            clippy::cast_possible_truncation,
            reason = "places on a surface are well within i32"
        )]
        found.push((
            left as i32,
            top as i32,
            (right - left) as i32,
            (bottom - top) as i32,
        ));
        return;
    }
    let inner = frame.within(node);
    for child in node.children.iter().filter(|child| node.shown.shows(child)) {
        solid(child, inner, found);
    }
}

pub(crate) fn id_of<M>(node: &Node<M>) -> Option<NodeId> {
    node.sent.group.as_ref().map(|(id, _)| *id)
}

pub(crate) fn find<M>(node: &Node<M>, id: NodeId, parent: Frame) -> Option<(&Node<M>, Frame)> {
    let frame = parent.of(node);
    if id_of(node) == Some(id) {
        return Some((node, frame));
    }
    let inner = frame.within(node);
    node.children
        .iter()
        .find_map(|child| find(child, id, inner))
}

fn scrolled<M>(node: &mut Node<M>, id: NodeId) -> Option<&mut Scrolled> {
    if id_of(node) == Some(id) {
        return match &mut node.shown {
            Shown::Scroll(scrolled) => Some(scrolled),
            _ => None,
        };
    }
    node.children
        .iter_mut()
        .find_map(|child| scrolled(child, id))
}

fn scroller<M>(node: &Node<M>, id: NodeId) -> Option<(NodeId, Axis)> {
    let inner = node.children.iter().find_map(|child| scroller(child, id));
    if inner.is_some() {
        return inner;
    }
    let holds = id_of(node) == Some(id)
        || node
            .children
            .iter()
            .any(|child| find(child, id, Frame::SURFACE).is_some());
    match &node.shown {
        Shown::Scroll(scrolled) if holds => id_of(node).map(|own| (own, scrolled.axis)),
        _ => None,
    }
}

fn holder<M>(node: &Node<M>, id: NodeId) -> Option<NodeId> {
    let inner = node.children.iter().find_map(|child| holder(child, id));
    if inner.is_some() {
        return inner;
    }
    let holds = id_of(node) == Some(id)
        || node
            .children
            .iter()
            .any(|child| find(child, id, Frame::SURFACE).is_some());
    id_of(node).filter(|_| holds && node.handlers.long_press.is_some())
}

fn dragger<M>(node: &Node<M>, id: NodeId, handle: Option<NodeId>) -> Option<NodeId> {
    let inner = node
        .children
        .iter()
        .find_map(|child| dragger(child, id, handle));
    if inner.is_some() {
        return inner;
    }
    let holds = id_of(node) == Some(id)
        || node
            .children
            .iter()
            .any(|child| find(child, id, Frame::SURFACE).is_some());
    id_of(node).filter(|_| {
        holds
            && ((node.handlers.drag.is_some() && handled(node, handle))
                || node.handlers.carries.is_some()
                || node.handlers.moves_window)
    })
}

fn handle_under<M>(root: &Node<M>, at: (f32, f32)) -> Option<NodeId> {
    deepest(root, Frame::SURFACE, at, &|node| node.handlers.drag_handle)
}

fn handled<M>(node: &Node<M>, handle: Option<NodeId>) -> bool {
    !node.handlers.dragged_by_handle
        || handle.is_some_and(|handle| {
            id_of(node) == Some(handle)
                || node
                    .children
                    .iter()
                    .any(|child| find(child, handle, Frame::SURFACE).is_some())
        })
}

enum Away<M> {
    Lift(Lift<M>),
    Window,
    Layer,
    Opens(Pulled),
}

fn reading_fingers<M>(root: &Node<M>, at: (f32, f32)) -> Option<NodeId> {
    let touched = touchable(root, Frame::SURFACE, at)?;
    let topmost = deepest(root, Frame::SURFACE, at, &|node| {
        node.handlers.gestures() || node.handlers.touch.is_some()
    })?;
    find(root, touched, Frame::SURFACE)
        .is_some_and(|(node, frame)| find(node, topmost, frame).is_some())
        .then_some(touched)
}

fn touchable<M>(node: &Node<M>, parent: Frame, at: (f32, f32)) -> Option<NodeId> {
    let frame = parent.of(node);
    if !frame.may_hold(node, at) || node.handlers.insensitive {
        return None;
    }
    if node.handlers.touch.is_some() && frame.covers(node, at) {
        return id_of(node);
    }
    let inner = frame.within(node);
    topmost_first(node).find_map(|child| touchable(child, inner, at))
}

fn topmost_first<M>(node: &Node<M>) -> impl Iterator<Item = &Node<M>> {
    let shown = || node.children.iter().filter(|child| node.shown.shows(child));
    let sticky = shown().filter(|child| child.stuck.is_some());
    sticky.chain(shown().rev().filter(|child| child.stuck.is_none()))
}

pub(crate) fn pressed_within<M>(node: &Node<M>, parent: Frame, at: (f32, f32), told: &mut Vec<M>) {
    let frame = parent.of(node);
    if !frame.may_hold(node, at) || node.handlers.insensitive {
        return;
    }
    if let Some(pressed) = node
        .handlers
        .press_within
        .as_ref()
        .filter(|_| frame.covers(node, at))
    {
        told.push(pressed(at.0, at.1));
    }
    let inner = frame.within(node);
    for child in node.children.iter().filter(|child| node.shown.shows(child)) {
        pressed_within(child, inner, at, told);
    }
}

fn linked<M>(root: &Node<M>, at: (f32, f32)) -> Option<NodeId> {
    let id = deepest(root, Frame::SURFACE, at, &|node| {
        node.handlers.gestures() || node.handlers.link.is_some()
    })?;
    let (node, frame) = find(root, id, Frame::SURFACE)?;
    link_under(node, frame, at).map(|_| id)
}

fn link_under<M>(node: &Node<M>, frame: Frame, at: (f32, f32)) -> Option<usize> {
    let (Shown::Label(text), Some((x, y))) = (&node.shown, frame.local(at)) else {
        return None;
    };
    node.handlers.link.as_ref()?;
    let (left, top) = text.origin(node.place.width, node.place.height, node.layout.align[0])?;
    text.link_at((x - left, y - top))
}

fn cursor<M>(root: &Node<M>, at: (f32, f32)) -> Cursor {
    let Some(id) = deepest(root, Frame::SURFACE, at, &|node| {
        node.handlers.cursor.is_some() || matches!(node.shown, Shown::Entry(_))
    }) else {
        return Cursor::Default;
    };
    find(root, id, Frame::SURFACE)
        .and_then(|(node, _)| node.handlers.cursor)
        .unwrap_or(Cursor::Text)
}

fn pressable<M>(root: &Node<M>, at: (f32, f32)) -> Option<NodeId> {
    deepest(root, Frame::SURFACE, at, &|node| node.handlers.gestures())
}

pub(crate) fn secondary<M>(root: &Node<M>, x: f32, y: f32) -> Option<M> {
    let id = deepest(root, Frame::SURFACE, (x, y), &|node| {
        node.handlers.secondary.is_some()
    })?;
    let (node, _) = find(root, id, Frame::SURFACE)?;
    node.handlers
        .secondary
        .as_ref()
        .map(|pressed| pressed(x, y))
}

pub(crate) fn other_menu<M: Clone>(
    root: &Node<M>,
    at: (f32, f32),
    open: &[NodeId],
) -> Option<(Option<NodeId>, M)> {
    let id = pressable(root, at)?;
    let (node, _) = find(root, id, Frame::SURFACE)?;
    let drawn_as = node.sent.group.as_ref().map(|(group, _)| *group);
    if !node.handlers.opens_menu || drawn_as.is_some_and(|group| open.contains(&group)) {
        return None;
    }
    Some((drawn_as, node.handlers.press.clone()?))
}

pub(crate) fn drawn_as<M>(root: &Node<M>, at: (f32, f32)) -> Option<NodeId> {
    let id = pressable(root, at)?;
    let (node, _) = find(root, id, Frame::SURFACE)?;
    node.sent.group.as_ref().map(|(group, _)| *group)
}

pub(crate) fn middle<M: Clone>(root: &Node<M>, at: (f32, f32)) -> Option<M> {
    let id = deepest(root, Frame::SURFACE, at, &|node| {
        node.handlers.middle.is_some()
    })?;
    let (node, _) = find(root, id, Frame::SURFACE)?;
    node.handlers.middle.clone()
}

fn turned<M>(root: &Node<M>, at: (f32, f32)) -> Option<Rc<dyn Fn(f32, f32) -> M>> {
    let id = deepest(root, Frame::SURFACE, at, &|node| {
        node.handlers.wheel.is_some() || matches!(node.shown, Shown::Scroll(_))
    })?;
    let (node, _) = find(root, id, Frame::SURFACE)?;
    node.handlers.wheel.clone()
}

fn press_target<M>(root: &Node<M>, at: (f32, f32)) -> Option<NodeId> {
    let scrolled = scrollable(root, at);
    let Some(pressed) = pressable(root, at) else {
        return scrolled;
    };
    let inside = scrolled.filter(|&scrolled| {
        find(root, pressed, Frame::SURFACE)
            .is_some_and(|(node, frame)| find(node, scrolled, frame).is_some())
    });
    Some(inside.unwrap_or(pressed))
}

fn backdrop<M>(root: &Node<M>, at: (f32, f32)) -> Option<NodeId> {
    let text = deepest(root, Frame::SURFACE, at, &|node| {
        node.handlers.cursor.is_some()
            || node.look.focus_within
            || matches!(node.shown, Shown::Entry(_))
    });
    id_of(root).filter(|_| root.handlers.backdrop && text.is_none())
}

fn gesture<M>(root: &Node<M>, at: (f32, f32), now: Instant) -> Option<(NodeId, Held)> {
    let target = linked(root, at)
        .or_else(|| press_target(root, at))
        .or_else(|| backdrop(root, at))?;
    let (node, _) = find(root, target, Frame::SURFACE)?;
    let long = (node.handlers.carries.is_some() || holder(root, target).is_some())
        .then_some(now + LONG_PRESS);
    let held = Held::Gesture {
        dragging: false,
        done: false,
        long,
        held_long: false,
    };
    Some((target, held))
}

fn take_thumb<M>(root: &mut Node<M>, at: (f32, f32)) -> Option<(NodeId, Held)> {
    let scroll = bar_at(root, at, true)?;
    let scrolled = scrolled(root, scroll)?;
    scrolled.bar.held = true;
    let held = Held::Thumb {
        scroll,
        axis: scrolled.axis,
        took: along(scrolled.axis, at),
        offset: scrolled.offset,
    };
    Some((scroll, held))
}

fn bar_at<M>(root: &Node<M>, at: (f32, f32), thumb: bool) -> Option<NodeId> {
    fn search<M>(node: &Node<M>, parent: Frame, at: (f32, f32), thumb: bool) -> Hit {
        let frame = parent.of(node);
        if !frame.may_hold(node, at) || node.handlers.insensitive || node.handlers.inert {
            return Hit::Missed;
        }
        let covers = frame.covers(node, at);
        // The bar is drawn over what the view scrolls.
        if let Shown::Scroll(scrolled) = &node.shown
            && covers
            && let Some(local) = frame.local(at)
            && scrolled.on_bar((node.place.width, node.place.height), local, thumb)
            && let Some(id) = id_of(node)
        {
            return Hit::Found(id);
        }
        let inner = frame.within(node);
        let under = node
            .children
            .iter()
            .filter(|child| node.shown.shows(child))
            .rev()
            .map(|child| search(child, inner, at, thumb))
            .find(|hit| !matches!(hit, Hit::Missed))
            .unwrap_or(Hit::Missed);
        match under {
            Hit::Missed if covers && (node.handlers.gestures() || node.handlers.solid) => {
                Hit::Blocked
            }
            under => under,
        }
    }
    let Hit::Found(id) = search(root, Frame::SURFACE, at, thumb) else {
        return None;
    };
    find(root, id, Frame::SURFACE)
        .is_some_and(|(node, _)| matches!(node.shown, Shown::Scroll(_)))
        .then_some(id)
}

fn scrollable<M>(root: &Node<M>, at: (f32, f32)) -> Option<NodeId> {
    deepest(root, Frame::SURFACE, at, &|node| {
        matches!(node.shown, Shown::Scroll(_))
    })
}

pub(crate) fn deepest<M>(
    node: &Node<M>,
    parent: Frame,
    at: (f32, f32),
    wanted: &dyn Fn(&Node<M>) -> bool,
) -> Option<NodeId> {
    match hit(node, parent, at, wanted) {
        Hit::Found(id) => Some(id),
        Hit::Blocked | Hit::Missed => None,
    }
}

enum Hit {
    Found(NodeId),
    Blocked,
    Missed,
}

fn hit<M>(node: &Node<M>, parent: Frame, at: (f32, f32), wanted: &dyn Fn(&Node<M>) -> bool) -> Hit {
    let frame = parent.of(node);
    if !frame.may_hold(node, at) || node.handlers.insensitive || node.handlers.inert {
        return Hit::Missed;
    }
    let covers = frame.covers(node, at);
    let inner = frame.within(node);
    let under = topmost_first(node)
        .map(|child| hit(child, inner, at, wanted))
        .find(|hit| !matches!(hit, Hit::Missed))
        .unwrap_or(Hit::Missed);
    match (under, id_of(node).filter(|_| covers && wanted(node))) {
        (Hit::Found(id), _) | (_, Some(id)) => Hit::Found(id),
        (Hit::Blocked, None) => Hit::Blocked,
        (Hit::Missed, None) if node.handlers.solid => Hit::Blocked,
        (Hit::Missed, None) => Hit::Missed,
    }
}

fn stop_glides<M>(node: &mut Node<M>, parent: Frame, at: (f32, f32), now: Instant) {
    let frame = parent.of(node);
    if !frame.may_hold(node, at) {
        return;
    }
    // Pages turning go on to their page, but for what moves them.
    if let Shown::Scroll(scrolled) = &mut node.shown
        && scrolled.paged.is_none()
        && let Some(glide) = scrolled.glide.take()
    {
        scrolled.offset = glide.at(now);
    }
    let inner = frame.within(node);
    for child in &mut node.children {
        stop_glides(child, inner, at, now);
    }
}

fn wheel<M>(
    root: &mut Node<M>,
    at: (f32, f32),
    (dx, dy): (f32, f32),
    notches: bool,
    now: Instant,
) -> Option<(NodeId, f32)> {
    let id = scrollable(root, at)?;
    let shown = shown_of(root, id);
    let scrolled = scrolled(root, id)?;
    scrolled.bar.until = Some(now + BAR_REST);
    // A wheel turning only up and down scrolls what scrolls across, too.
    let by = if scrolled.axis == Axis::Across && dx != 0.0 {
        dx
    } else {
        dy
    };
    if let Some(paged) = &mut scrolled.paged {
        if !notches {
            paged.held = true;
            scrolled.stop(now);
            scrolled.offset = (scrolled.offset + by).clamp(0.0, scrolled.most);
            return Some((id, scrolled.offset));
        }
        // A wheel turning by less than notches turns once it made one.
        paged.notched += by;
        let turned = paged.notched.trunc();
        paged.notched -= turned;
        if turned != 0.0 {
            let last = (scrolled.most / shown.max(1.0)).round();
            let to = (paged.page as f32 + turned.signum()).clamp(0.0, last);
            paged.page = whole_page(to);
            scrolled.glide_to(to * shown, None, now);
        }
        return None;
    }
    let by = if notches {
        by * shown.powf(2.0 / 3.0)
    } else {
        by
    };
    let from = scrolled
        .glide
        .map_or(scrolled.offset, |glide| glide.at(now));
    let to = (scrolled.offset + by).clamp(0.0, scrolled.most);
    if notches {
        scrolled.glide = Some(Glide {
            from,
            to,
            velocity: None,
            curve: Curve::Spring {
                response: Spring::QUICK.response as f32,
            },
            since: now,
            cookie: None,
        });
    } else {
        // A touchpad's own motion is smooth already.
        scrolled.glide = None;
    }
    scrolled.offset = to;
    None
}

fn shown_of<M>(root: &Node<M>, id: NodeId) -> f32 {
    find(root, id, Frame::SURFACE).map_or(0.0, |(node, _)| match &node.shown {
        Shown::Scroll(scrolled) => along(scrolled.axis, (node.place.width, node.place.height)),
        _ => 0.0,
    })
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a page's index, whole and never below 0"
)]
fn whole_page(page: f32) -> usize {
    page.max(0.0) as usize
}

fn touched<M>(root: &Node<M>, press: &Press, phase: Phase, told: &mut Vec<M>) {
    if let Some((node, touch)) = touch_of(root, press, phase)
        && let Some(touched) = &node.handlers.touch
    {
        told.extend(touched(touch));
    }
}

fn felt_touch<M>(root: &Node<M>, press: &mut Press, phase: Phase, felt: &mut Vec<Haptic>) {
    let Some((node, touch)) = touch_of(root, press, phase) else {
        return;
    };
    let Some(feels) = &node.handlers.touch_feel else {
        return;
    };
    let feel = feels(&touch);
    if feel.is_some() && feel != press.felt {
        felt.extend(feel);
    }
    press.felt = feel;
}

fn touch_of<'a, M>(root: &'a Node<M>, press: &Press, phase: Phase) -> Option<(&'a Node<M>, Touch)> {
    let (node, frame) = find(root, press.target, Frame::SURFACE)?;
    let (x, y) = frame.local(press.at)?;
    let touch = Touch {
        finger: press.by,
        phase,
        x,
        y,
        width: node.place.width,
        height: node.place.height,
    };
    Some((node, touch))
}

fn dragged<M>(node: &Node<M>, press: &Press, phase: DragPhase, told: &mut Vec<M>) {
    if let Some(drag) = &node.handlers.drag {
        told.push(drag(Drag {
            finger: press.by,
            phase,
            dx: press.at.0 - press.from.0,
            dy: press.at.1 - press.from.1,
            x: press.at.0,
            y: press.at.1,
        }));
    }
}

fn scrolls<M>(root: &mut Node<M>, press: &mut Press, at: Instant) -> bool {
    match &mut press.held {
        Held::Scroll {
            scroll,
            axis,
            took,
            offset,
            recent,
        } => {
            let along = along(*axis, press.at);
            recent.retain(|(when, _)| at.saturating_duration_since(*when) <= RECENT);
            recent.push((at, along));
            if let Some(scrolled) = scrolled(root, *scroll) {
                scrolled.offset = (*offset - (along - *took)).clamp(0.0, scrolled.most);
            }
            true
        }
        &mut Held::Thumb {
            scroll,
            axis,
            took,
            offset,
        } => {
            let shown = shown_of(root, scroll);
            if let Some(scrolled) = scrolled(root, scroll) {
                let ratio = scrolled.thumb_ratio(shown);
                if ratio > 0.0 {
                    let by = (along(axis, press.at) - took) / ratio;
                    scrolled.offset = (offset + by).clamp(0.0, scrolled.most);
                }
            }
            true
        }
        _ => false,
    }
}

fn moved<M>(
    root: &mut Node<M>,
    press: &mut Press,
    at: Instant,
    now: Instant,
    told: &mut Vec<M>,
    felt: &mut Vec<Haptic>,
) -> Option<Away<M>> {
    if press.held == Held::Touch {
        touched(root, press, Phase::Moved, told);
        felt_touch(root, press, Phase::Moved, felt);
        return None;
    }
    if scrolls(root, press, at) {
        return None;
    }
    let far = f32::hypot(press.at.0 - press.from.0, press.at.1 - press.from.1) > NEAR;
    if far
        && matches!(
            press.held,
            Held::Gesture {
                dragging: false,
                ..
            }
        )
        && let Some(outer) = dragger(root, press.target, handle_under(root, press.from))
    {
        press.target = outer;
    }
    let shuts = far && shuts(root, press);
    let opens = far.then(|| opens(root, press)).flatten();
    let (node, frame) = find(root, press.target, Frame::SURFACE)?;
    let Held::Gesture {
        dragging,
        long,
        held_long,
        ..
    } = &mut press.held
    else {
        return None;
    };
    // A finger lifts what a view carries once held long, moving what
    // scrolls before that, as the pointer does at once.
    let moves_window = node.handlers.moves_window || node.handlers.backdrop;
    let draggable = if node.handlers.carries.is_some() {
        press.by == Finger::Pointer || *held_long
    } else {
        drags(root, node, press.from, press.at) || moves_window
    };
    let list_moves_window = list_moves_window(root, node, press.by, press.from);
    if *dragging {
        dragged(node, press, DragPhase::Moved, told);
    } else if far {
        *long = None;
        if shuts && !draggable {
            press.held = Held::Lifted(Rc::new(Cell::new(false)));
            return Some(Away::Layer);
        }
        if let Some(pulled) = opens.filter(|_| !draggable) {
            press.held = Held::Lifted(Rc::new(Cell::new(false)));
            return Some(Away::Opens(pulled));
        }
        if draggable && node.handlers.drag.is_none() && moves_window {
            // The compositor has the press from here on.
            press.held = Held::Lifted(Rc::new(Cell::new(false)));
            return Some(Away::Window);
        }
        if draggable {
            *dragging = true;
            dragged(node, press, DragPhase::Began, told);
            if let Some(carries) = &node.handlers.carries {
                let (mut ended, mut refused) = (Vec::new(), Vec::new());
                dragged(node, press, DragPhase::Ended, &mut ended);
                dragged(node, press, DragPhase::Refused, &mut refused);
                let turned_down = Rc::new(Cell::new(false));
                let lift = Lift {
                    carried: carries.carried.clone(),
                    thrown_away: carries.thrown_away,
                    icon: Rc::clone(&carries.icon),
                    lifting: DragPreview {
                        taken: false,
                        from: frame.local(press.from).unwrap_or_default(),
                        size: (node.place.width, node.place.height),
                    },
                    ended: ended.pop(),
                    refused: refused.pop(),
                    turned_down: Rc::clone(&turned_down),
                };
                press.held = Held::Lifted(turned_down);
                return Some(Away::Lift(lift));
            }
        } else if !scroll_with(root, press, at, now) && list_moves_window {
            press.held = Held::Lifted(Rc::new(Cell::new(false)));
            return Some(Away::Window);
        }
    }
    None
}

/// Whether a press of `by` come down `from` there on the list `node`, with
/// nothing under it taking it, moves the window: the pointer scrolls no
/// list by dragging it, so on a window it moves the window as the rest of
/// its backdrop does.
fn list_moves_window<M>(root: &Node<M>, node: &Node<M>, by: Finger, from: (f32, f32)) -> bool {
    by == Finger::Pointer
        && root.handlers.backdrop
        && matches!(node.shown, Shown::Scroll(_))
        && pressable(root, from).is_none()
}

fn scroll_with<M>(root: &mut Node<M>, press: &mut Press, at: Instant, now: Instant) -> bool {
    let Some((scroll, axis)) = scroller(root, press.target) else {
        return false;
    };
    let Some(scrolled) = scrolled(root, scroll).filter(|scrolled| dragged_by(scrolled, press.by))
    else {
        return false;
    };
    if let Some(paged) = &mut scrolled.paged {
        paged.held = true;
        scrolled.stop(now);
    }
    let offset = scrolled.offset;
    let took = along(axis, press.at);
    press.held = Held::Scroll {
        scroll,
        axis,
        took,
        offset,
        recent: vec![(at, took)],
    };
    true
}

fn shuts<M>(root: &Node<M>, press: &Press) -> bool {
    let beginning = matches!(
        press.held,
        Held::Gesture {
            dragging: false,
            ..
        }
    );
    if !beginning || press.by == Finger::Pointer {
        return false;
    }
    let Some(swipe) = deepest(root, Frame::SURFACE, press.from, &|node| {
        node.handlers.shut_by.is_some()
    })
    .and_then(|id| find(root, id, Frame::SURFACE))
    .and_then(|(node, _)| node.handlers.shut_by) else {
        return false;
    };
    let (dx, dy) = (press.at.0 - press.from.0, press.at.1 - press.from.1);
    let along = if swipe == Swipe::Down { dy } else { -dy };
    if along <= dx.abs() {
        return false;
    }
    let scrolls_on = scroller(root, press.target)
        .filter(|&(_, axis)| axis == Axis::Down)
        .and_then(|(scroll, _)| find(root, scroll, Frame::SURFACE))
        .is_some_and(|(node, _)| match &node.shown {
            Shown::Scroll(scrolled) if swipe == Swipe::Down => scrolled.offset > 0.0,
            Shown::Scroll(scrolled) => scrolled.offset < scrolled.most,
            _ => false,
        });
    !scrolls_on
}

fn opens<M>(root: &Node<M>, press: &Press) -> Option<Pulled> {
    let beginning = matches!(
        press.held,
        Held::Gesture {
            dragging: false,
            ..
        }
    );
    if !beginning || press.by == Finger::Pointer {
        return None;
    }
    let id = deepest(root, Frame::SURFACE, press.from, &|node| {
        !node.handlers.opens.is_empty()
    })?;
    let (node, _) = find(root, id, Frame::SURFACE)?;
    let (dx, dy) = (press.at.0 - press.from.0, press.at.1 - press.from.1);
    node.handlers
        .opens
        .iter()
        .find(|&&(swipe, _)| {
            let along = if swipe == Swipe::Down { dy } else { -dy };
            along > dx.abs()
        })
        .map(|&(_, pulled)| pulled)
}

fn dragged_by(scrolled: &Scrolled, finger: Finger) -> bool {
    if scrolled.paged.is_some() {
        scrolled.most > 0.0
    } else {
        matches!(finger, Finger::Touch(_))
    }
}

fn drags<M>(root: &Node<M>, node: &Node<M>, from: (f32, f32), to: (f32, f32)) -> bool {
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    node.handlers.drag.is_some()
        && handled(node, handle_under(root, from))
        && node.handlers.drag_along.is_none_or(|axis| match axis {
            Axis::Across => dx.abs() >= dy.abs(),
            Axis::Down => dy.abs() > dx.abs(),
        })
}

fn speed(recent: &[(Instant, f32)], now: Instant) -> f32 {
    let (Some(first), Some(last)) = (recent.first(), recent.last()) else {
        return 0.0;
    };
    let lately = now.saturating_duration_since(last.0) <= RECENT;
    let took = last.0.saturating_duration_since(first.0).as_secs_f32();
    if !lately || took <= 0.0 {
        return 0.0;
    }
    -(last.1 - first.1) / took
}

fn fling<M>(root: &mut Node<M>, scroll: NodeId, speed: f32, now: Instant) {
    let Some(scrolled) = scrolled(root, scroll) else {
        return;
    };
    let to = (scrolled.offset + speed / DECELERATION).clamp(0.0, scrolled.most);
    if to.to_bits() == scrolled.offset.to_bits() {
        return;
    }
    scrolled.glide = Some(Glide {
        from: scrolled.offset,
        to,
        velocity: None,
        curve: Curve::Decay { rate: DECELERATION },
        since: now,
        cookie: None,
    });
    scrolled.offset = to;
}

fn rest<M>(root: &mut Node<M>, id: NodeId, speed: f32, now: Instant) {
    let shown = shown_of(root, id).max(1.0);
    let Some(scrolled) = scrolled(root, id) else {
        return;
    };
    let (at, last) = (scrolled.offset / shown, (scrolled.most / shown).round());
    let Some(paged) = &mut scrolled.paged else {
        return;
    };
    paged.held = false;
    let rested = paged.page as f32;
    let flung = speed / shown;
    let to = if flung >= TURNING {
        at.floor() + 1.0
    } else if flung <= -TURNING {
        at.ceil() - 1.0
    } else {
        at.round()
    };
    let to = to.clamp(rested - 1.0, rested + 1.0).clamp(0.0, last);
    paged.page = whole_page(to);
    scrolled.glide_to(to * shown, Some(speed), now);
}

fn ended<M: Clone>(
    root: &mut Node<M>,
    press: &Press,
    cancelled: bool,
    at: Instant,
    now: Instant,
    told: &mut Vec<M>,
    felt: &mut Vec<Haptic>,
) -> Pressed {
    let mut pressed = Pressed::default();
    if let Held::Thumb { scroll, .. } = press.held {
        if let Some(scrolled) = scrolled(root, scroll) {
            scrolled.bar.held = false;
            scrolled.bar.until = Some(now + BAR_REST);
        }
        return pressed;
    }
    if let Held::Scroll { scroll, recent, .. } = &press.held {
        let speed = if cancelled { 0.0 } else { speed(recent, at) };
        if scrolled(root, *scroll).is_some_and(|scrolled| scrolled.paged.is_some()) {
            rest(root, *scroll, speed, now);
        } else if speed != 0.0 {
            fling(root, *scroll, speed, now);
        }
        return pressed;
    }
    let Some((node, frame)) = find(root, press.target, Frame::SURFACE) else {
        return pressed;
    };
    match press.held {
        Held::Touch => {
            let phase = if cancelled {
                Phase::Cancelled
            } else {
                Phase::Up
            };
            touched(root, press, phase, told);
        }
        Held::Gesture { dragging: true, .. } => dragged(node, press, DragPhase::Ended, told),
        Held::Gesture { done: false, .. } if !cancelled && frame.covers(node, press.at) => {
            let telling = told.len();
            let near = f32::hypot(press.at.0 - press.from.0, press.at.1 - press.from.1) <= NEAR;
            told.extend(node.handlers.tap.as_ref().filter(|_| near).cloned());
            let by_finger = node
                .handlers
                .finger_press
                .as_ref()
                .filter(|_| matches!(press.by, Finger::Touch(_)));
            let with_keys = node
                .handlers
                .press_with
                .as_ref()
                .filter(|_| by_finger.is_none());
            match (&node.handlers.link, link_under(node, frame, press.at)) {
                (Some(pressed), Some(link)) => told.push(pressed(link)),
                _ => match with_keys {
                    Some(pressed) => told.push(pressed(press.keys)),
                    None => told.extend(by_finger.or(node.handlers.press.as_ref()).cloned()),
                },
            }
            if node.handlers.opens_popover {
                pressed.opened.push(press.target);
            }
            if told.len() > telling {
                felt.extend(node.handlers.feel);
                pressed.picked = true;
                picked_within(root, press.target, told);
            }
        }
        Held::Gesture { .. } | Held::Lifted(_) | Held::Scroll { .. } | Held::Thumb { .. } => {}
    }
    pressed
}

fn picked_within<M: Clone>(node: &Node<M>, target: NodeId, told: &mut Vec<M>) -> bool {
    let holds = id_of(node) == Some(target)
        || node
            .children
            .iter()
            .any(|child| picked_within(child, target, told));
    if holds {
        told.extend(node.handlers.picked.clone());
    }
    holds
}

fn pointed<M>(node: &Node<M>, parent: Frame, pointer: Option<(f32, f32)>, told: &mut Vec<M>) {
    let frame = parent.of(node);
    if let Some(follows) = &node.handlers.pointer {
        match pointer.filter(|&at| frame.covers(node, at)) {
            Some(at) => told.push(follows(Some(at))),
            None if node.touched.hovered => told.push(follows(None)),
            None => {}
        }
    }
    let inner = frame.within(node);
    for child in &node.children {
        pointed(child, inner, pointer, told);
    }
}

fn left_tooltips<M>(
    node: &mut Node<M>,
    parent: Frame,
    pointer: Option<(f32, f32)>,
) -> (bool, bool) {
    let frame = parent.of(node);
    let mut showed = false;
    if node.handlers.tooltip.is_some() && !pointer.is_some_and(|at| frame.covers(node, at)) {
        showed = node.tooltip.take().is_some();
        node.rest = None;
    }
    let mut rests = node.rest.is_some() || node.tooltip.is_some();
    let inner = frame.within(node);
    for child in &mut node.children {
        let (child_showed, child_rests) = left_tooltips(child, inner, pointer);
        showed |= child_showed;
        rests |= child_rests;
    }
    node.sum();
    (showed, rests)
}

fn resting_in<M>(node: &Node<M>) -> bool {
    node.rest.is_some() || node.tooltip.is_some() || node.children.iter().any(resting_in)
}

struct Resting {
    at: (f32, f32),
    pressed: bool,
    now: Instant,
    since: Instant,
}

fn rested<M>(
    node: &mut Node<M>,
    parent: Frame,
    resting: &Resting,
    rests: &mut bool,
) -> Option<Instant> {
    let frame = parent.of(node);
    if !frame.may_hold(node, resting.at) {
        return None;
    }
    let mut due = None;
    if node.handlers.tooltip.is_some() && frame.covers(node, resting.at) {
        if resting.pressed {
            node.rest = Some(Rest::Pressed);
        } else if node.rest.is_none() {
            node.rest = Some(Rest::Since(resting.since));
            due = Some((resting.since + TOOLTIP_WAIT).max(resting.now));
        }
        *rests = true;
    }
    let inner = frame.within(node);
    node.children
        .iter_mut()
        .filter_map(|child| rested(child, inner, resting, rests))
        .chain(due)
        .min()
}

/// Has the bars in `node` take `now`, `over` the one under the pointer:
/// when the first still showing goes. A scroll view moves of its own
/// accord, so only views laid out holding such a view are looked in.
fn rest_bars<M>(node: &mut Node<M>, over: Option<NodeId>, now: Instant) -> Option<Instant> {
    let id = id_of(node);
    let mut due = None;
    if let Shown::Scroll(scrolled) = &mut node.shown {
        let bar = &mut scrolled.bar;
        let hovered = over.is_some() && over == id;
        if bar.hovered && !hovered {
            bar.until = Some(now + BAR_REST);
        }
        bar.hovered = hovered;
        // Shown, it stays until its content has glided where the wheel sent
        // it, and a while after; the glide's end wakes it.
        if scrolled.glide.is_some() && bar.until.is_some() {
            bar.gliding = true;
        } else if std::mem::take(&mut bar.gliding) {
            bar.until = Some(now + BAR_REST);
        }
        if !bar.gliding {
            if bar.until.is_some_and(|until| until <= now) {
                bar.until = None;
            }
            due = bar.until;
        }
    }
    node.children
        .iter_mut()
        .filter(|child| {
            debug_assert!(
                child.restless || !bar_in(child),
                "a scroll bar shows in a view laid out as settled"
            );
            child.restless
        })
        .filter_map(|child| rest_bars(child, over, now))
        .chain(due)
        .min()
}

fn bar_in<M>(node: &Node<M>) -> bool {
    matches!(&node.shown, Shown::Scroll(scrolled) if scrolled.bar.until.is_some()
        || scrolled.bar.hovered
        || scrolled.bar.held
        || scrolled.bar.gliding)
        || node.children.iter().any(bar_in)
}

fn rested_long<M>(node: &mut Node<M>, now: Instant) -> Option<Instant> {
    let mut due = None;
    if let Some(Rest::Since(since)) = node.rest {
        if since + TOOLTIP_WAIT <= now {
            node.rest = Some(Rest::Long);
        } else {
            due = Some(since + TOOLTIP_WAIT);
        }
    }
    node.children
        .iter_mut()
        .filter_map(|child| rested_long(child, now))
        .chain(due)
        .min()
}

fn mark<M>(
    node: &mut Node<M>,
    parent: Frame,
    pointer: Option<(f32, f32)>,
    presses: &[Press],
    held: bool,
) -> bool {
    let frame = parent.of(node);
    node.touched.hovered = pointer.is_some_and(|at| frame.covers(node, at));
    node.touched.pressed = id_of(node).is_some_and(|id| {
        presses.iter().any(|press| {
            press.target == id
                && matches!(
                    press.held,
                    Held::Gesture {
                        dragging: false,
                        ..
                    }
                )
                && frame.covers(node, press.at)
        })
    });
    node.touched.held = held
        || id_of(node).is_some_and(|id| {
            presses.iter().any(|press| {
                press.target == id && matches!(press.held, Held::Touch | Held::Gesture { .. })
            })
        });
    let reached = pointer.is_some_and(|at| frame.may_hold(node, at))
        || presses.iter().any(|press| frame.may_hold(node, press.at));
    let mut within = false;
    if reached || node.touched_within || (node.touched.held && node.holds.held_scaled) {
        let inner = frame.within(node);
        for child in &mut node.children {
            within |= mark(child, inner, pointer, presses, node.touched.held);
        }
    }
    node.touched_within = within;
    node.touched.hovered || node.touched.pressed || node.touched.held || within
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::{BAR_REST, Fingers, LONG_PRESS, SPRING_LOADING, TOOLTIP_WAIT, WindowAsk};
    use crate::view::Modifiers;
    use crate::{
        WidgetAccess, WidgetInput, WidgetLayout, WidgetLook, WidgetMotion,
        draw::drawn,
        meridian::Pulls,
        seat::Input,
        tree::Node,
        tree::Shown,
        view::{
            Align, Axis, Cursor, Drag, DragData, DragPhase, DropEvent, DropPhase, Finger, Phase,
            Pulled, Swipe, Touch, View, carousel, empty, label, lazy_grid, row, scroll,
            themed_icon,
        },
    };

    #[derive(Debug, Clone, PartialEq)]
    enum Told {
        Pressed(u8),
        Held,
        Dragged(Drag),
        Touched(Touch),
        Pointed(Option<(f32, f32)>),
        Turned(f32, f32),
    }

    const FINGER: Finger = Finger::Touch(3);

    fn down(x: f32, y: f32) -> Input {
        Input::Down {
            by: FINGER,
            x,
            y,
            keys: Modifiers::default(),
        }
    }

    fn moved(x: f32, y: f32) -> Input {
        Input::Moved { by: FINGER, x, y }
    }

    const UP: Input = Input::Up { by: FINGER };

    struct Surface {
        root: Node<Told>,
        fingers: Fingers,
        now: Instant,
    }

    impl Surface {
        fn new(view: View<Told>) -> Self {
            Self {
                root: drawn(view, 200.0, 100.0),
                fingers: Fingers::default(),
                now: Instant::now(),
            }
        }

        fn take(&mut self, input: &Input) -> Vec<Told> {
            self.lifting(input).0
        }

        fn lifting(&mut self, input: &Input) -> (Vec<Told>, Vec<String>) {
            let (mut told, mut lifts) = (Vec::new(), Vec::new());
            self.fingers.take(
                &mut self.root,
                input,
                self.now,
                self.now,
                &mut told,
                &mut lifts,
            );
            let texts = lifts.into_iter().filter_map(|lift| match lift.carried {
                crate::view::DropData::Text(text) => Some(text),
                crate::view::DropData::Files(_) => None,
            });
            (told, texts.collect())
        }

        fn wait(&mut self, long: std::time::Duration) -> Vec<Told> {
            self.now += long;
            let mut told = Vec::new();
            self.fingers.tick(&mut self.root, self.now, &mut told);
            told
        }

        fn tick(&mut self) -> (Vec<Told>, Option<Instant>) {
            let mut told = Vec::new();
            let next = self.fingers.tick(&mut self.root, self.now, &mut told);
            (told, next)
        }
    }

    fn two() -> View<Told> {
        crate::row![
            empty().min_size(100.0, 100.0).on_press(Told::Pressed(1)),
            empty().min_size(100.0, 100.0).on_press(Told::Pressed(2)),
        ]
        .into()
    }

    fn list() -> View<Told> {
        scroll(
            Axis::Down,
            lazy_grid(1, 100, (200.0, 20.0), |at| {
                empty().on_press(Told::Pressed(u8::try_from(at).unwrap_or(u8::MAX)))
            }),
        )
        .into()
    }

    fn offset(surface: &Surface) -> (f32, bool) {
        match &surface.root.shown {
            Shown::Scroll(scrolled) => (scrolled.offset, scrolled.glide.is_some()),
            _ => unreachable!("a scroll view"),
        }
    }

    fn bar(surface: &Surface) -> crate::tree::Bar {
        match &surface.root.shown {
            Shown::Scroll(scrolled) if scrolled.bar_shows() => scrolled.bar,
            Shown::Scroll(_) => crate::tree::Bar::default(),
            _ => unreachable!("a scroll view"),
        }
    }

    fn pointer_to(x: f32, y: f32) -> Input {
        Input::Moved {
            by: Finger::Pointer,
            x,
            y,
        }
    }

    fn knobs_held(node: &Node<Told>, held: &mut Vec<bool>) {
        if node.look.held_scale.is_some() {
            held.push(node.touched.held);
        }
        for child in &node.children {
            knobs_held(child, held);
        }
    }

    #[test]
    fn a_sliders_knob_is_held_while_a_finger_holds_the_slider_wherever_it_went() {
        let slider =
            crate::controls::slider(0.9, |value, _| Told::Turned(value, 0.0)).min_size(300.0, 0.0);
        let mut surface = Surface::new(crate::row![slider].into());
        let held = |surface: &Surface| {
            let mut held = Vec::new();
            knobs_held(&surface.root, &mut held);
            held
        };
        surface.fingers.mark(&mut surface.root);
        assert_eq!(held(&surface), [false]);
        // Far from the knob, which is at the other end.
        surface.take(&down(20.0, 17.0));
        surface.fingers.mark(&mut surface.root);
        assert_eq!(held(&surface), [true]);
        surface.take(&moved(150.0, 60.0));
        surface.fingers.mark(&mut surface.root);
        assert_eq!(held(&surface), [true], "held off the slider too");
        surface.take(&UP);
        surface.fingers.mark(&mut surface.root);
        assert_eq!(held(&surface), [false]);
    }

    #[test]
    fn what_the_pointer_left_is_no_longer_marked_under_it() {
        let nested = |press: u8| {
            crate::row![empty().min_size(50.0, 50.0).on_press(Told::Pressed(press))]
                .min_size(100.0, 100.0)
        };
        let mut surface = Surface::new(crate::row![nested(1), nested(2)].into());
        let hovered = |surface: &Surface| -> Vec<bool> {
            let sides = &surface.root.children;
            [
                &sides[0],
                &sides[0].children[0],
                &sides[1],
                &sides[1].children[0],
            ]
            .iter()
            .map(|node| node.touched.hovered)
            .collect()
        };
        surface.take(&pointer_to(20.0, 20.0));
        surface.fingers.mark(&mut surface.root);
        assert_eq!(hovered(&surface), [true, true, false, false]);
        surface.take(&pointer_to(170.0, 80.0));
        surface.fingers.mark(&mut surface.root);
        assert_eq!(hovered(&surface), [false, false, true, false]);
        surface.take(&Input::Left);
        surface.fingers.mark(&mut surface.root);
        assert_eq!(hovered(&surface), [false; 4]);
    }

    #[test]
    fn a_scroll_view_s_bar_shows_as_it_scrolls_and_under_the_pointer_and_stays_a_while_after() {
        let mut surface = Surface::new(list());
        assert_eq!(bar(&surface), crate::tree::Bar::default(), "hidden at rest");
        surface.take(&down(100.0, 80.0));
        surface.take(&moved(100.0, 60.0));
        surface.take(&moved(100.0, 20.0));
        assert!(offset(&surface).0 > 0.0, "scrolled by the finger");
        surface.take(&UP);
        surface.tick();
        assert_eq!(
            bar(&surface),
            crate::tree::Bar::default(),
            "none for a finger"
        );
        surface.take(&pointer_to(100.0, 50.0));
        surface.take(&Input::Scroll {
            dx: 0.0,
            dy: 30.0,
            notches: false,
        });
        let (_, next) = surface.tick();
        assert!(bar(&surface).until.is_some(), "shown as it scrolls");
        assert_eq!(next, Some(surface.now + BAR_REST));
        surface.wait(BAR_REST);
        assert_eq!(
            bar(&surface),
            crate::tree::Bar::default(),
            "gone a while after"
        );

        surface.take(&pointer_to(195.0, 50.0));
        surface.tick();
        assert!(
            bar(&surface).hovered,
            "wide under the pointer near its edge"
        );
        surface.take(&pointer_to(100.0, 50.0));
        surface.tick();
        let left = bar(&surface);
        assert!(!left.hovered && left.until.is_some(), "{left:?}");
        surface.wait(BAR_REST);
        assert_eq!(bar(&surface), crate::tree::Bar::default());
    }

    #[test]
    fn the_pointer_drags_a_scroll_view_s_thumb_along_its_track_and_presses_beside_it() {
        let mut surface = Surface::new(list());
        // 100 rows of 20 in a view 100 tall: a thumb 32 long goes 38 for
        // 1900, from 15 down.
        surface.take(&pointer_to(196.0, 80.0));
        surface.tick();
        surface.take(&down_pointer(196.0, 80.0));
        let told = surface.take(&Input::Up {
            by: Finger::Pointer,
        });
        assert_eq!(told, [Told::Pressed(4)], "beside the thumb, the row");

        surface.take(&pointer_to(196.0, 20.0));
        surface.tick();
        surface.take(&down_pointer(196.0, 20.0));
        assert!(bar(&surface).held);
        surface.take(&pointer_to(196.0, 39.0));
        let (offset, gliding) = offset(&surface);
        assert!((offset - 950.0).abs() < 0.01 && !gliding, "{offset}");
        let told = surface.take(&Input::Up {
            by: Finger::Pointer,
        });
        assert_eq!(told, [], "the thumb presses nothing");
        assert!(!bar(&surface).held && bar(&surface).until.is_some());
    }

    fn down_pointer(x: f32, y: f32) -> Input {
        Input::Down {
            by: Finger::Pointer,
            x,
            y,
            keys: Modifiers::default(),
        }
    }

    #[test]
    fn a_press_tells_the_modifiers_held_as_it_came_down() {
        let mut surface = Surface::new(
            empty()
                .min_size(200.0, 100.0)
                .on_press_with(|keys| Told::Pressed(u8::from(keys.control))),
        );
        let control = Modifiers {
            control: true,
            ..Modifiers::default()
        };
        for (keys, pressed) in [(control, 1), (Modifiers::default(), 0)] {
            surface.take(&Input::Down {
                by: Finger::Pointer,
                x: 50.0,
                y: 50.0,
                keys,
            });
            let told = surface.take(&Input::Up {
                by: Finger::Pointer,
            });
            assert_eq!(told, [Told::Pressed(pressed)]);
        }
    }

    fn clicked(surface: &mut Surface, x: f32, y: f32) -> Vec<Told> {
        surface.take(&Input::Moved {
            by: Finger::Pointer,
            x,
            y,
        });
        surface.take(&Input::Down {
            by: Finger::Pointer,
            x,
            y,
            keys: Modifiers::default(),
        });
        surface.take(&Input::Up {
            by: Finger::Pointer,
        })
    }

    #[test]
    fn a_finger_down_over_a_layer_shut_by_it_is_handed_over_once_its_list_scrolls_no_further() {
        let mut surface = Surface::new(list().shut_by(Swipe::Down));
        let drag = |surface: &mut Surface, (x, from): (f32, f32), (to_x, to): (f32, f32)| {
            surface.take(&down(x, from));
            surface.take(&moved(f32::midpoint(x, to_x), f32::midpoint(from, to)));
            surface.take(&moved(to_x, to));
            surface.take(&UP);
            std::mem::take(&mut surface.fingers.asks)
        };
        assert_eq!(drag(&mut surface, (100.0, 90.0), (100.0, 10.0)), []);
        assert!(offset(&surface).0 > 0.0, "the list not scrolled down");
        assert_eq!(
            drag(&mut surface, (100.0, 10.0), (100.0, 50.0)),
            [],
            "handed over off the top of the list"
        );
        let mut top = Surface::new(list().shut_by(Swipe::Down));
        assert_eq!(
            drag(&mut top, (100.0, 20.0), (190.0, 40.0)),
            [],
            "handed over going across"
        );
        assert_eq!(
            drag(&mut top, (100.0, 20.0), (100.0, 80.0)),
            [WindowAsk::PullShut]
        );
        assert!(offset(&top).0.abs() < f32::EPSILON, "the list moved");
    }

    #[test]
    fn a_finger_going_the_way_a_view_opens_a_layer_by_is_handed_over_for_it() {
        let home = || {
            empty()
                .opens_by(Swipe::Up, Pulled::Search)
                .opens_by(Swipe::Down, Pulled::ControlCenter)
        };
        let drag = |(x, from): (f32, f32), (to_x, to): (f32, f32)| {
            let mut surface = Surface::new(home());
            surface.take(&down(x, from));
            surface.take(&moved(f32::midpoint(x, to_x), f32::midpoint(from, to)));
            surface.take(&moved(to_x, to));
            surface.take(&UP);
            std::mem::take(&mut surface.fingers.asks)
        };
        assert_eq!(
            drag((100.0, 90.0), (100.0, 10.0)),
            [WindowAsk::PullOpen(Pulled::Search)]
        );
        assert_eq!(
            drag((100.0, 10.0), (100.0, 90.0)),
            [WindowAsk::PullOpen(Pulled::ControlCenter)]
        );
        assert_eq!(
            drag((20.0, 50.0), (180.0, 40.0)),
            [],
            "handed over going across"
        );
    }

    #[test]
    fn a_view_tapped_starts_what_it_starts_from_its_icon() {
        let tile = || {
            crate::column![themed_icon(["app".to_owned()], 24.0), label("App")]
                .align(Align::Start, Align::Start)
                .on_press(Told::Pressed(1))
        };
        let mut surface = Surface::new(crate::row![empty().min_size(20.0, 40.0), tile()].into());
        assert_eq!(clicked(&mut surface, 30.0, 10.0), [Told::Pressed(1)]);
        assert_eq!(
            surface.fingers.asks,
            [WindowAsk::LaunchFrom([22.0, 0.0, 24.0, 24.0])]
        );
        let mut still =
            Surface::new(crate::row![empty().min_size(20.0, 40.0), label("Text")].into());
        clicked(&mut still, 30.0, 10.0);
        assert_eq!(still.fingers.asks, [], "asked for a view that does nothing");
    }

    #[test]
    fn a_view_drawn_past_one_that_spills_takes_presses_and_past_one_that_does_not_none() {
        let beside = || {
            empty()
                .min_size(50.0, 100.0)
                .align(Align::Start, Align::Start)
                .offset(100.0, 0.0)
                .on_press(Told::Pressed(1))
        };
        let mut kept = Surface::new(
            crate::row![
                crate::overlay![beside()].min_size(50.0, 100.0),
                empty().min_size(150.0, 100.0),
            ]
            .into(),
        );
        assert_eq!(clicked(&mut kept, 120.0, 50.0), []);
        let mut spilling = Surface::new(
            crate::row![
                crate::overlay![beside()]
                    .min_size(50.0, 100.0)
                    .input_overflow(),
                empty().min_size(150.0, 100.0),
            ]
            .into(),
        );
        assert_eq!(clicked(&mut spilling, 120.0, 50.0), [Told::Pressed(1)]);
    }

    #[test]
    fn a_tooltip_goes_as_the_wheel_turns_its_view_away_from_a_pointer_at_rest() {
        let tile = || {
            empty()
                .min_size(100.0, 100.0)
                .on_press(Told::Pressed(1))
                .tooltip("tile")
        };
        let mut surface = Surface::new(carousel(Axis::Across, [tile(), tile()]).into());
        surface.take(&Input::Moved {
            by: Finger::Pointer,
            x: 50.0,
            y: 50.0,
        });
        surface.wait(TOOLTIP_WAIT);
        let first = &surface.root.children[0].children[0];
        assert_eq!(first.rest, Some(crate::tree::Rest::Long));
        surface.take(&Input::Scroll {
            dx: 0.0,
            dy: 1.0,
            notches: true,
        });
        let first = &surface.root.children[0].children[0];
        assert_eq!(first.rest, None);
        // The next is at rest under it from there, its tooltip not at once.
        let second = &surface.root.children[0].children[1];
        assert!(matches!(second.rest, Some(crate::tree::Rest::Since(_))));
    }

    #[test]
    fn pages_held_by_the_pointer_come_to_rest_when_it_is_taken_away() {
        let mut surface = Surface::new(
            carousel(
                Axis::Across,
                [
                    empty().min_size(100.0, 100.0),
                    empty().min_size(100.0, 100.0),
                ],
            )
            .into(),
        );
        surface.take(&down_pointer(180.0, 50.0));
        surface.take(&Input::Moved {
            by: Finger::Pointer,
            x: 150.0,
            y: 50.0,
        });
        surface.take(&Input::Moved {
            by: Finger::Pointer,
            x: 100.0,
            y: 50.0,
        });
        surface.take(&Input::Left);
        let (offset, gliding) = offset(&surface);
        assert!(gliding, "left where the pointer had them");
        assert!(
            offset.rem_euclid(200.0).abs() < 0.5,
            "between pages: {offset}"
        );
    }

    #[test]
    fn a_view_reading_fingers_drawn_past_one_that_spills_reads_them() {
        let mut surface = Surface::new(
            crate::row![
                crate::overlay![
                    empty()
                        .min_size(50.0, 100.0)
                        .align(Align::Start, Align::Start)
                        .offset(100.0, 0.0)
                        .on_touch(|touch| Some(Told::Touched(touch)))
                ]
                .min_size(50.0, 100.0)
                .input_overflow(),
                empty().min_size(150.0, 100.0),
            ]
            .into(),
        );
        let told = surface.take(&Input::Down {
            by: Finger::Touch(1),
            x: 120.0,
            y: 50.0,
            keys: Modifiers::default(),
        });
        assert_eq!(told.len(), 1, "{told:?}");
    }

    #[test]
    fn what_is_inert_lets_a_press_through_to_what_is_under_it() {
        let mut surface = Surface::new(crate::overlay![
            empty().min_size(100.0, 100.0).on_press(Told::Pressed(1)),
            empty()
                .min_size(100.0, 100.0)
                .on_press(Told::Pressed(2))
                .inert(),
        ]);
        assert_eq!(clicked(&mut surface, 50.0, 50.0), [Told::Pressed(1)]);
    }

    #[test]
    fn pages_with_no_other_to_turn_to_leave_a_click_that_slips_to_what_it_is_on() {
        let mut surface = Surface::new(
            carousel(
                Axis::Across,
                [empty().min_size(100.0, 100.0).on_press(Told::Pressed(1))],
            )
            .into(),
        );
        surface.take(&Input::Moved {
            by: Finger::Pointer,
            x: 20.0,
            y: 50.0,
        });
        surface.take(&Input::Down {
            by: Finger::Pointer,
            x: 20.0,
            y: 50.0,
            keys: Modifiers::default(),
        });
        surface.take(&Input::Moved {
            by: Finger::Pointer,
            x: 60.0,
            y: 50.0,
        });
        let told = surface.take(&Input::Up {
            by: Finger::Pointer,
        });
        assert_eq!(told, [Told::Pressed(1)]);
    }

    #[test]
    fn the_pointer_looks_as_the_view_under_it_says_and_keeps_that_while_held() {
        let mut surface = Surface::new(
            crate::row![
                empty().min_size(50.0, 100.0).cursor(Cursor::Crosshair),
                empty()
                    .min_size(50.0, 100.0)
                    .cursor(Cursor::Move)
                    .on_drag(Told::Dragged),
                empty().min_size(50.0, 100.0),
            ]
            .cursor(Cursor::Pointer)
            .into(),
        );
        let pointer = |x| Input::Moved {
            by: Finger::Pointer,
            x,
            y: 50.0,
        };
        assert_eq!(surface.fingers.cursor(&surface.root), None);
        let at = |surface: &mut Surface, x| {
            surface.take(&pointer(x));
            surface.fingers.cursor(&surface.root)
        };
        assert_eq!(at(&mut surface, 10.0), Some(Cursor::Crosshair));
        assert_eq!(at(&mut surface, 60.0), Some(Cursor::Move));
        // Saying nothing, as the row it is in says.
        assert_eq!(at(&mut surface, 120.0), Some(Cursor::Pointer));
        at(&mut surface, 60.0);
        surface.take(&Input::Down {
            by: Finger::Pointer,
            x: 60.0,
            y: 50.0,
            keys: Modifiers::default(),
        });
        assert_eq!(
            at(&mut surface, 10.0),
            Some(Cursor::Move),
            "as where it was pressed"
        );
    }

    #[test]
    fn a_press_on_a_solid_view_goes_to_nothing_drawn_under_it() {
        let mut surface = Surface::new(crate::overlay![
            empty().expand().on_press(Told::Pressed(1)),
            crate::overlay![
                empty()
                    .min_size(20.0, 20.0)
                    .on_press(Told::Pressed(2))
                    .align(Align::Start, Align::Start)
            ]
            .min_size(100.0, 100.0)
            .input_region()
            .align(Align::Start, Align::Start),
        ]);
        surface.take(&down(10.0, 10.0));
        assert_eq!(surface.take(&UP), [Told::Pressed(2)], "what is in it");
        surface.take(&down(50.0, 50.0));
        assert_eq!(surface.take(&UP), [], "what is under it");
        surface.take(&down(150.0, 50.0));
        assert_eq!(surface.take(&UP), [Told::Pressed(1)], "beside it");
    }

    #[test]
    fn a_press_on_a_link_tells_the_link_rather_than_the_press_around_it() {
        let address = 5..24;
        let mut surface = Surface::new(
            crate::overlay![
                label("Read https://example.org")
                    .links(vec![address], |link| Told::Pressed(10 + link as u8))
                    .align(Align::Start, Align::Start)
            ]
            .on_press(Told::Pressed(1)),
        );
        let Shown::Label(text) = &surface.root.children[0].shown else {
            unreachable!("a label");
        };
        let spots = &text.shown().expect("its text set").spots;
        let middle = |spot: &meridian_text::Spot| {
            (
                spot.left.midpoint(spot.right),
                spot.top.midpoint(spot.bottom),
            )
        };
        let (word, link) = (middle(&spots[1]), middle(&spots[10]));
        surface.take(&down(word.0, word.1));
        assert_eq!(surface.take(&UP), [Told::Pressed(1)]);
        surface.take(&down(link.0, link.1));
        assert_eq!(surface.take(&UP), [Told::Pressed(10)]);
        // Past the end of its text, the label is what it is in.
        surface.take(&down(190.0, link.1));
        assert_eq!(surface.take(&UP), [Told::Pressed(1)]);
    }

    #[test]
    fn a_view_taking_the_wheel_is_told_whole_notches_a_touchpad_s_counted_as_far() {
        let mut surface = Surface::new(
            crate::row![
                empty().min_size(100.0, 100.0).on_wheel(Told::Turned),
                scroll(Axis::Down, empty().min_size(100.0, 400.0)),
            ]
            .into(),
        );
        let pointer = |x| Input::Moved {
            by: Finger::Pointer,
            x,
            y: 50.0,
        };
        let scrolled = |dy, notches| Input::Scroll {
            dx: 0.0,
            dy,
            notches,
        };
        surface.take(&pointer(50.0));
        assert_eq!(
            surface.take(&scrolled(-1.0, true)),
            [Told::Turned(0.0, -1.0)]
        );
        assert_eq!(surface.take(&scrolled(10.0, false)), []);
        assert_eq!(
            surface.take(&scrolled(25.0, false)),
            [Told::Turned(0.0, 2.0)]
        );
        // A scroll view beside it scrolls as it would anyway.
        surface.take(&pointer(150.0));
        assert_eq!(surface.take(&scrolled(1.0, true)), []);
    }

    #[test]
    fn a_view_drawn_scaled_is_pressed_where_it_is_drawn_and_touched_in_its_own_size() {
        let mut surface = Surface::new(crate::overlay![
            empty().on_press(Told::Pressed(1)),
            empty()
                .min_size(100.0, 100.0)
                .align(Align::End, Align::Start)
                .scale(0.5)
                .on_touch(|touch| Some(Told::Touched(touch))),
        ]);
        // Half as large about its middle, it leaves the room around it to
        // what is under it.
        surface.take(&down(110.0, 10.0));
        assert_eq!(surface.take(&UP), [Told::Pressed(1)]);
        let touched = surface.take(&down(170.0, 70.0));
        assert_eq!(
            touched,
            [Told::Touched(Touch {
                finger: FINGER,
                phase: Phase::Down,
                x: 90.0,
                y: 90.0,
                width: 100.0,
                height: 100.0,
            })]
        );
    }

    #[test]
    fn a_view_following_the_pointer_is_told_where_it_is_until_it_leaves() {
        let pointer = |x, y| Input::Moved {
            by: Finger::Pointer,
            x,
            y,
        };
        let mut surface = Surface::new(
            crate::row![
                empty().min_size(50.0, 100.0),
                empty().min_size(50.0, 100.0).on_pointer(Told::Pointed),
            ]
            .into(),
        );
        assert_eq!(surface.take(&pointer(20.0, 10.0)), []);
        assert_eq!(
            surface.take(&pointer(70.0, 10.0)),
            [Told::Pointed(Some((70.0, 10.0)))]
        );
        surface.fingers.mark(&mut surface.root);
        assert_eq!(surface.take(&pointer(20.0, 10.0)), [Told::Pointed(None)]);
        surface.fingers.mark(&mut surface.root);
        assert_eq!(surface.take(&pointer(30.0, 10.0)), []);
        surface.take(&pointer(80.0, 50.0));
        surface.fingers.mark(&mut surface.root);
        assert_eq!(surface.take(&Input::Left), [Told::Pointed(None)]);
    }

    #[test]
    fn a_finger_moving_on_a_list_scrolls_it_and_presses_nothing() {
        let mut surface = Surface::new(list());
        surface.take(&down(50.0, 50.0));
        surface.take(&moved(50.0, 40.0));
        assert_eq!(offset(&surface), (0.0, false));
        surface.take(&moved(50.0, 20.0));
        assert_eq!(offset(&surface), (20.0, false));
        assert_eq!(surface.take(&UP), []);
        assert_eq!(offset(&surface), (20.0, false));
        assert_eq!(surface.take(&down(50.0, 50.0)), []);
        assert_eq!(surface.take(&UP), [Told::Pressed(3)]);
    }

    #[test]
    fn a_press_goes_to_what_is_drawn_under_it_in_content_starting_down_a_scroll_view() {
        let rows = crate::column![
            empty().min_size(200.0, 40.0).on_press(Told::Pressed(1)),
            empty().min_size(200.0, 40.0).on_press(Told::Pressed(2)),
            empty().min_size(200.0, 400.0),
        ]
        .margin(crate::view::Insets {
            top: 30.0,
            ..crate::view::Insets::default()
        });
        let mut surface = Surface::new(scroll(Axis::Down, rows).into());
        let pressed = |surface: &mut Surface, y| {
            surface.take(&down_pointer(50.0, y));
            surface.take(&Input::Up {
                by: Finger::Pointer,
            })
        };
        // The first row is drawn from 30 down, the second from 70.
        assert_eq!(pressed(&mut surface, 15.0), []);
        assert_eq!(pressed(&mut surface, 90.0), [Told::Pressed(2)]);
    }

    #[test]
    fn a_finger_beside_the_tiles_turns_the_pages_on_a_card_holding_presses() {
        let tile = || empty().min_size(100.0, 40.0).on_press(Told::Pressed(1));
        let mut surface = Surface::new(
            crate::overlay![carousel(
                Axis::Across,
                [
                    crate::column![tile(), empty().min_size(100.0, 60.0)],
                    crate::column![tile(), empty().min_size(100.0, 60.0)],
                ],
            )]
            .absorbs_presses(),
        );
        surface.take(&down(150.0, 80.0));
        surface.take(&moved(130.0, 80.0));
        surface.take(&moved(60.0, 80.0));
        let (offset, _) = match &surface.root.children[0].shown {
            Shown::Scroll(scrolled) => (scrolled.offset, scrolled.glide.is_some()),
            _ => unreachable!("pages"),
        };
        assert!(offset > 50.0, "the pages at {offset}");
        assert_eq!(surface.take(&UP), []);
        // Nor does a press there do anything.
        surface.take(&down(150.0, 80.0));
        assert_eq!(surface.take(&UP), []);
    }

    #[test]
    fn a_finger_across_a_tile_turns_the_pages_it_is_on() {
        let tile = || {
            crate::overlay![
                empty()
                    .min_size(40.0, 40.0)
                    .on_press(Told::Pressed(2))
                    .tooltip("knob")
            ]
            .min_size(100.0, 100.0)
            .press_scale()
            .tooltip("tile")
            .on_press(Told::Pressed(1))
            .on_long_press(Told::Held)
            .on_secondary_press(|_, _| Told::Held)
        };
        let mut surface = Surface::new(
            carousel(
                Axis::Across,
                [crate::row![tile(), tile()], crate::row![tile(), tile()]],
            )
            .into(),
        );
        surface.take(&down(150.0, 50.0));
        surface.take(&moved(130.0, 50.0));
        surface.take(&moved(60.0, 50.0));
        let (offset, _) = offset(&surface);
        assert!(offset > 50.0, "the pages at {offset}");
        assert_eq!(surface.take(&UP), []);
    }

    #[test]
    fn a_view_dragged_only_down_leaves_a_finger_going_across_to_its_row() {
        let mut surface = Surface::new(
            scroll(
                Axis::Across,
                row((0..10).map(|_| {
                    empty()
                        .min_size(100.0, 100.0)
                        .on_drag_along(Axis::Down, Told::Dragged)
                })),
            )
            .into(),
        );
        surface.take(&down(150.0, 50.0));
        surface.take(&moved(130.0, 48.0));
        surface.take(&moved(80.0, 45.0));
        assert_eq!(offset(&surface), (50.0, false));
        surface.take(&UP);
        surface.take(&down(150.0, 50.0));
        let told = surface.take(&moved(145.0, 10.0));
        assert!(
            matches!(told.as_slice(), [Told::Dragged(drag)] if drag.dy < -30.0),
            "{told:?}"
        );
    }

    #[test]
    fn the_pointer_dragging_on_a_list_scrolls_nothing() {
        let mut surface = Surface::new(list());
        let by = Finger::Pointer;
        surface.take(&Input::Down {
            by,
            x: 50.0,
            y: 50.0,
            keys: Modifiers::default(),
        });
        surface.take(&Input::Moved {
            by,
            x: 50.0,
            y: 10.0,
        });
        assert_eq!(offset(&surface), (0.0, false));
        assert_eq!(surface.take(&Input::Up { by }), []);
    }

    #[test]
    fn a_list_let_go_of_moving_flies_on_and_a_finger_stops_it() {
        let mut surface = Surface::new(list());
        surface.take(&down(50.0, 90.0));
        surface.take(&moved(50.0, 80.0));
        surface.now += std::time::Duration::from_millis(50);
        surface.take(&moved(50.0, 30.0));
        surface.take(&UP);
        // 50 pixels in 50 ms, slowing by 4 a second: 250 pixels on.
        let (flown, gliding) = offset(&surface);
        assert!(gliding);
        assert!((flown - 300.0).abs() < 0.01, "{flown}");
        surface.now += std::time::Duration::from_millis(100);
        surface.take(&down(50.0, 50.0));
        let (stopped, gliding) = offset(&surface);
        assert!(!gliding);
        assert!(stopped > 50.0 && stopped < 300.0, "{stopped}");
    }

    #[test]
    fn what_a_drag_carries_resting_on_a_spring_loaded_view_opens_it_once_each_time_it_comes() {
        let mut surface = Surface::new(
            crate::row![
                empty()
                    .min_size(100.0, 100.0)
                    .spring_loaded(|carried| (*carried == DragData::Files).then_some(Told::Held)),
                empty().min_size(100.0, 100.0),
            ]
            .into(),
        );
        let carry = |surface: &mut Surface, x: f32| {
            let mut told = Vec::new();
            let over = DropEvent {
                carried: DragData::Files,
                phase: DropPhase::Over,
                x,
                y: 50.0,
            };
            let taken = surface
                .fingers
                .carried(&surface.root, &over, surface.now, &mut told);
            assert!(!taken && told.is_empty(), "it takes nothing");
        };
        carry(&mut surface, 20.0);
        let opens = surface.now + SPRING_LOADING;
        surface.now += SPRING_LOADING / 2;
        // Moving on it keeps the wait it started.
        carry(&mut surface, 80.0);
        assert_eq!(surface.tick(), (Vec::new(), Some(opens)));
        surface.now = opens;
        assert_eq!(surface.tick(), (vec![Told::Held], None));
        carry(&mut surface, 60.0);
        surface.now += SPRING_LOADING;
        assert_eq!(surface.tick(), (Vec::new(), None), "once");
        // Off it and back, it waits again.
        carry(&mut surface, 150.0);
        carry(&mut surface, 20.0);
        surface.now += SPRING_LOADING;
        assert_eq!(surface.tick().0, [Told::Held]);
    }

    #[test]
    fn the_wheel_scrolls_by_notches_as_gtk_does() {
        let mut surface = Surface::new(list());
        surface.take(&Input::Moved {
            by: Finger::Pointer,
            x: 50.0,
            y: 50.0,
        });
        surface.take(&Input::Scroll {
            dx: 0.0,
            dy: 1.0,
            notches: true,
        });
        let (scrolled, gliding) = offset(&surface);
        assert!(gliding);
        assert!(
            (scrolled - 100.0_f32.powf(2.0 / 3.0)).abs() < 0.01,
            "{scrolled}"
        );
        surface.take(&Input::Scroll {
            dx: 0.0,
            dy: -5.0,
            notches: false,
        });
        let (scrolled, gliding) = offset(&surface);
        assert!(!gliding);
        assert!((scrolled - (100.0_f32.powf(2.0 / 3.0) - 5.0)).abs() < 0.01);
    }

    #[test]
    fn a_view_is_pressed_when_let_go_of_over_it() {
        let mut surface = Surface::new(two());
        assert_eq!(surface.take(&down(150.0, 50.0)), []);
        assert_eq!(surface.take(&moved(160.0, 60.0)), []);
        assert_eq!(surface.take(&UP), [Told::Pressed(2)]);
        surface.take(&down(150.0, 50.0));
        surface.take(&moved(50.0, 50.0));
        assert_eq!(surface.take(&UP), []);
    }

    #[test]
    fn a_view_holding_presses_keeps_them_from_what_it_is_in() {
        let mut surface = Surface::new(
            crate::overlay![
                empty()
                    .min_size(100.0, 100.0)
                    .absorbs_presses()
                    .align(Align::Start, Align::Start)
            ]
            .on_press(Told::Pressed(1)),
        );
        surface.take(&down(50.0, 50.0));
        assert_eq!(surface.take(&UP), []);
        surface.take(&down(150.0, 50.0));
        assert_eq!(surface.take(&UP), [Told::Pressed(1)]);
    }

    #[test]
    fn a_view_told_of_presses_within_hears_each_beside_what_takes_it() {
        let mut surface = Surface::new(
            crate::row![
                empty().min_size(100.0, 100.0).on_press(Told::Pressed(1)),
                empty().min_size(100.0, 100.0),
            ]
            .on_press_within(|x, y| Told::Pointed(Some((x, y))))
            .into(),
        );
        let mut told = Vec::new();
        for at in [(50.0, 50.0), (150.0, 20.0), (250.0, 20.0)] {
            super::pressed_within(&surface.root, super::Frame::SURFACE, at, &mut told);
        }
        assert_eq!(
            told,
            [
                Told::Pointed(Some((50.0, 50.0))),
                Told::Pointed(Some((150.0, 20.0)))
            ]
        );
        surface.take(&down(50.0, 50.0));
        assert_eq!(surface.take(&UP), [Told::Pressed(1)]);
    }

    #[test]
    fn nothing_in_an_insensitive_view_is_pressed_or_touched() {
        let mut surface = Surface::new(
            crate::row![
                crate::row![empty().min_size(100.0, 100.0).on_press(Told::Pressed(1))]
                    .enabled(false),
                empty()
                    .min_size(100.0, 100.0)
                    .on_touch(|touch| Some(Told::Touched(touch)))
                    .enabled(false),
            ]
            .into(),
        );
        surface.take(&down(50.0, 50.0));
        assert_eq!(surface.take(&UP), []);
        surface.take(&down(150.0, 50.0));
        assert_eq!(surface.take(&UP), []);
    }

    #[test]
    fn a_view_held_still_is_held_long_and_not_pressed() {
        let held = || empty().on_press(Told::Pressed(1)).on_long_press(Told::Held);
        let mut surface = Surface::new(held());
        let long = {
            let mut told = Vec::new();
            surface.fingers.take(
                &mut surface.root,
                &down(10.0, 10.0),
                surface.now,
                surface.now,
                &mut told,
                &mut Vec::new(),
            )
        };
        assert_eq!(long, Some(surface.now + LONG_PRESS));
        assert_eq!(surface.wait(LONG_PRESS / 2), []);
        assert_eq!(surface.wait(LONG_PRESS / 2), [Told::Held]);
        assert_eq!(surface.wait(LONG_PRESS), []);
        assert_eq!(surface.take(&UP), []);
    }

    #[test]
    fn a_press_held_long_on_a_view_is_held_long_on_what_it_is_in() {
        let mut surface = Surface::new(
            crate::overlay![empty().on_press(Told::Pressed(1))].on_long_press(Told::Held),
        );
        surface.take(&down(10.0, 10.0));
        assert_eq!(surface.wait(LONG_PRESS), [Told::Held]);
        assert_eq!(surface.take(&UP), []);
        surface.take(&down(10.0, 10.0));
        assert_eq!(surface.take(&UP), [Told::Pressed(1)]);
    }

    #[test]
    fn a_view_woken_before_it_is_held_long_is_woken_again_then() {
        let mut surface =
            Surface::new(empty().on_press(Told::Pressed(1)).on_long_press(Told::Held));
        surface.take(&down(10.0, 10.0));
        let due = surface.now + LONG_PRESS;
        surface.now = due
            .checked_sub(std::time::Duration::from_micros(1))
            .expect("a moment before");
        assert_eq!(surface.tick(), (Vec::new(), Some(due)));
        surface.now = due;
        assert_eq!(surface.tick(), (vec![Told::Held], None));
    }

    #[test]
    fn a_view_held_long_by_fingers_alone_is_pressed_as_the_pointer_lets_go() {
        let mut surface = Surface::new(
            empty()
                .on_press(Told::Pressed(1))
                .on_touch_long_press(Told::Held),
        );
        let by = Finger::Pointer;
        surface.take(&Input::Down {
            by,
            x: 10.0,
            y: 10.0,
            keys: Modifiers::default(),
        });
        assert_eq!(surface.wait(LONG_PRESS), []);
        assert_eq!(surface.take(&Input::Up { by }), [Told::Pressed(1)]);
        surface.take(&down(10.0, 10.0));
        assert_eq!(surface.wait(LONG_PRESS), [Told::Held]);
        assert_eq!(surface.take(&UP), []);
    }

    #[test]
    fn a_finger_moving_away_is_not_held_long() {
        let mut surface =
            Surface::new(empty().on_press(Told::Pressed(1)).on_long_press(Told::Held));
        surface.take(&down(10.0, 10.0));
        surface.take(&moved(30.0, 10.0));
        assert_eq!(surface.wait(LONG_PRESS), []);
        assert_eq!(surface.take(&UP), [Told::Pressed(1)]);
    }

    #[test]
    fn a_view_tells_its_tap_only_let_go_near_where_it_was_pressed() {
        let tapped = || Surface::new(empty().on_tap(Told::Pressed(1)));
        let mut surface = tapped();
        surface.take(&down(10.0, 10.0));
        surface.take(&moved(14.0, 12.0));
        assert_eq!(surface.take(&UP), [Told::Pressed(1)]);
        let mut surface = tapped();
        surface.take(&down(10.0, 10.0));
        surface.take(&moved(10.0, 80.0));
        assert_eq!(surface.take(&UP), [], "a drag let go over it");
    }

    #[test]
    fn a_finger_pressing_a_view_tells_its_finger_press_and_the_pointer_its_press() {
        let mut surface = Surface::new(
            empty()
                .on_press(Told::Pressed(1))
                .on_touch_press(Told::Pressed(2)),
        );
        surface.take(&down(10.0, 10.0));
        assert_eq!(surface.take(&UP), [Told::Pressed(2)]);
        let by = Finger::Pointer;
        surface.take(&Input::Down {
            by,
            x: 10.0,
            y: 10.0,
            keys: Modifiers::default(),
        });
        assert_eq!(surface.take(&Input::Up { by }), [Told::Pressed(1)]);
    }

    fn after_a_tap(second: impl FnOnce(&mut Surface) -> Vec<Told>) -> Vec<Told> {
        let mut surface = Surface::new(empty().on_double_tap(Told::Pressed(1)));
        surface.take(&down(10.0, 10.0));
        assert_eq!(surface.take(&UP), []);
        second(&mut surface)
    }

    #[test]
    fn a_second_tap_soon_and_close_by_is_a_double_tap() {
        let tapped = after_a_tap(|surface| {
            surface.now += std::time::Duration::from_millis(300);
            surface.take(&down(40.0, 30.0));
            let told = surface.take(&UP);
            surface.take(&down(40.0, 30.0));
            assert_eq!(surface.take(&UP), [], "a third tap made another");
            told
        });
        assert_eq!(tapped, [Told::Pressed(1)]);
    }

    #[test]
    fn a_second_tap_late_far_held_or_moved_is_no_double_tap() {
        let late = after_a_tap(|surface| {
            surface.now += std::time::Duration::from_millis(500);
            surface.take(&down(10.0, 10.0));
            surface.take(&UP)
        });
        assert_eq!(late, []);
        let far = after_a_tap(|surface| {
            surface.take(&down(90.0, 10.0));
            surface.take(&UP)
        });
        assert_eq!(far, []);
        let held = after_a_tap(|surface| {
            surface.take(&down(10.0, 10.0));
            surface.now += LONG_PRESS;
            surface.take(&UP)
        });
        assert_eq!(held, []);
        let moved_on = after_a_tap(|surface| {
            surface.take(&down(10.0, 10.0));
            surface.take(&moved(30.0, 10.0));
            surface.take(&UP)
        });
        assert_eq!(moved_on, []);
    }

    #[test]
    fn two_fingers_together_or_the_pointer_make_no_double_tap() {
        let mut surface = Surface::new(empty().on_double_tap(Told::Pressed(1)));
        let other = Finger::Touch(4);
        surface.take(&down(10.0, 10.0));
        surface.take(&Input::Down {
            by: other,
            x: 20.0,
            y: 10.0,
            keys: Modifiers::default(),
        });
        surface.take(&UP);
        assert_eq!(surface.take(&Input::Up { by: other }), []);
        let mut surface = Surface::new(empty().on_double_tap(Told::Pressed(1)));
        for _ in 0..2 {
            surface.take(&down_pointer(10.0, 10.0));
            assert_eq!(
                surface.take(&Input::Up {
                    by: Finger::Pointer
                }),
                []
            );
        }
    }

    #[test]
    fn a_view_dragged_far_enough_is_dragged_and_not_pressed() {
        let mut surface = Surface::new(empty().on_press(Told::Pressed(1)).on_drag(Told::Dragged));
        surface.take(&down(10.0, 10.0));
        assert_eq!(surface.take(&moved(14.0, 10.0)), []);
        let drag = |phase, dx, dy| {
            Told::Dragged(Drag {
                finger: FINGER,
                phase,
                dx,
                dy,
                x: 10.0 + dx,
                y: 10.0 + dy,
            })
        };
        assert_eq!(
            surface.take(&moved(30.0, 10.0)),
            [drag(DragPhase::Began, 20.0, 0.0)]
        );
        assert_eq!(
            surface.take(&moved(30.0, 40.0)),
            [drag(DragPhase::Moved, 20.0, 30.0)]
        );
        assert_eq!(surface.take(&UP), [drag(DragPhase::Ended, 20.0, 30.0)]);
    }

    #[test]
    fn a_view_taking_presses_drawn_over_one_reading_fingers_takes_them() {
        let read = empty().on_touch(|touch| Some(Told::Touched(touch)));
        let mut surface = Surface::new(crate::overlay![
            crate::overlay![read].on_press(Told::Pressed(2)),
            empty()
                .min_size(50.0, 50.0)
                .align(Align::Start, Align::Start)
                .on_press(Told::Pressed(1)),
        ]);
        surface.take(&down(10.0, 10.0));
        assert_eq!(surface.take(&UP), [Told::Pressed(1)]);
        let touched = surface.take(&down(80.0, 80.0));
        assert!(
            matches!(
                touched[..],
                [Told::Touched(Touch {
                    phase: Phase::Down,
                    ..
                })]
            ),
            "{touched:?}"
        );
    }

    #[test]
    fn a_view_reading_fingers_takes_them_ahead_of_what_is_in_it() {
        let read = crate::overlay![empty().min_size(50.0, 50.0).on_press(Told::Pressed(1))]
            .min_size(100.0, 100.0)
            .offset(50.0, 0.0)
            .on_touch(|touch| Some(Told::Touched(touch)));
        let mut surface = Surface::new(crate::row![read, empty()].into());
        let touch = |phase, x, y| {
            Told::Touched(Touch {
                finger: FINGER,
                phase,
                x,
                y,
                width: 100.0,
                height: 100.0,
            })
        };
        assert_eq!(surface.take(&down(20.0, 20.0)), []);
        surface.take(&Input::Cancelled);
        assert_eq!(
            surface.take(&down(60.0, 20.0)),
            [touch(Phase::Down, 10.0, 20.0)]
        );
        assert_eq!(
            surface.take(&moved(190.0, 120.0)),
            [touch(Phase::Moved, 140.0, 120.0)]
        );
        assert_eq!(surface.take(&UP), [touch(Phase::Up, 140.0, 120.0)]);
        surface.take(&down(60.0, 20.0));
        assert_eq!(
            surface.take(&Input::Cancelled),
            [touch(Phase::Cancelled, 10.0, 20.0)]
        );
    }

    fn three_pages() -> View<Told> {
        carousel(
            Axis::Across,
            (1..=3).map(|page| empty().on_press(Told::Pressed(page))),
        )
        .into()
    }

    fn rested(surface: &Surface) -> (f32, usize) {
        match &surface.root.shown {
            Shown::Scroll(scrolled) => (
                scrolled.offset,
                scrolled.paged.map_or(usize::MAX, |paged| paged.page),
            ),
            _ => unreachable!("pages"),
        }
    }

    #[test]
    fn pages_are_each_as_wide_as_the_view() {
        let surface = Surface::new(three_pages());
        let pages = &surface.root.children[0];
        assert_eq!((pages.place.x, pages.place.width), (0.0, 600.0));
        let placed: Vec<(f32, f32)> = pages
            .children
            .iter()
            .map(|page| (page.place.x, page.place.width))
            .collect();
        assert_eq!(placed, [(0.0, 200.0), (200.0, 200.0), (400.0, 200.0)]);
    }

    #[test]
    fn pages_let_go_of_rest_on_the_nearest_or_the_next_the_way_they_were_flung() {
        let mut surface = Surface::new(three_pages());
        surface.take(&down(150.0, 50.0));
        surface.take(&moved(130.0, 50.0));
        surface.take(&moved(90.0, 50.0));
        // From where they were taken, past the threshold.
        assert_eq!(rested(&surface), (40.0, 0));
        // Held still, and let go short of halfway, they come back.
        surface.now += std::time::Duration::from_millis(200);
        assert_eq!(surface.take(&UP), []);
        assert_eq!(rested(&surface), (0.0, 0));

        surface.take(&down(150.0, 50.0));
        surface.take(&moved(130.0, 50.0));
        surface.now += std::time::Duration::from_millis(50);
        surface.take(&moved(110.0, 50.0));
        surface.take(&UP);
        assert_eq!(rested(&surface), (200.0, 1), "flung on");

        // However far and fast, one page at a time.
        surface.take(&down(190.0, 50.0));
        surface.take(&moved(170.0, 50.0));
        surface.now += std::time::Duration::from_millis(10);
        surface.take(&moved(-200.0, 50.0));
        surface.take(&UP);
        assert_eq!(rested(&surface), (400.0, 2));
    }

    #[test]
    fn the_pointer_drags_pages_and_presses_what_is_on_them_held_still() {
        let mut surface = Surface::new(three_pages());
        let by = Finger::Pointer;
        surface.take(&Input::Down {
            by,
            x: 150.0,
            y: 50.0,
            keys: Modifiers::default(),
        });
        surface.take(&Input::Moved {
            by,
            x: 140.0,
            y: 50.0,
        });
        surface.take(&Input::Moved {
            by,
            x: 20.0,
            y: 50.0,
        });
        assert_eq!(surface.take(&Input::Up { by }), []);
        assert_eq!(rested(&surface), (200.0, 1));
        surface.take(&Input::Down {
            by,
            x: 150.0,
            y: 50.0,
            keys: Modifiers::default(),
        });
        assert_eq!(surface.take(&Input::Up { by }), [Told::Pressed(2)]);
    }

    #[test]
    fn the_wheel_turns_pages_a_notch_a_page_and_a_touchpad_as_a_finger() {
        let mut surface = Surface::new(three_pages());
        surface.take(&Input::Moved {
            by: Finger::Pointer,
            x: 50.0,
            y: 50.0,
        });
        let wheel = |dy| Input::Scroll {
            dx: 0.0,
            dy,
            notches: true,
        };
        surface.take(&wheel(1.0));
        assert_eq!(rested(&surface), (200.0, 1));
        surface.take(&wheel(0.5));
        assert_eq!(rested(&surface), (200.0, 1), "turned by half a notch");
        surface.take(&wheel(0.5));
        assert_eq!(rested(&surface), (400.0, 2));
        surface.take(&wheel(1.0));
        assert_eq!(rested(&surface), (400.0, 2), "past the last");

        // A touchpad takes them from where they turned to.
        surface.now += std::time::Duration::from_secs(2);
        surface.take(&Input::Scroll {
            dx: -120.0,
            dy: 0.0,
            notches: false,
        });
        assert_eq!(rested(&surface), (280.0, 2));
        surface.now += std::time::Duration::from_millis(200);
        surface.take(&Input::ScrollEnded);
        assert_eq!(rested(&surface), (200.0, 1));
    }

    #[test]
    fn a_finger_turns_pages_from_what_they_carry_until_held_long_and_then_lifts_it() {
        let carried = || {
            empty().draggable("carried", |_| empty()).on_drag(|drag| {
                Told::Dragged(Drag {
                    dx: 0.0,
                    dy: 0.0,
                    ..drag
                })
            })
        };
        let mut surface = Surface::new(carousel(Axis::Across, [carried(), carried()]).into());
        surface.take(&down(150.0, 50.0));
        surface.take(&moved(130.0, 50.0));
        assert_eq!(surface.lifting(&moved(100.0, 50.0)), (vec![], vec![]));
        assert_eq!(rested(&surface), (30.0, 0));
        surface.take(&UP);
        assert_eq!(rested(&surface), (0.0, 0));

        // On their way back, they go on under a finger landing.
        surface.take(&down(150.0, 50.0));
        assert_eq!(rested(&surface), (0.0, 0));
        surface.wait(LONG_PRESS);
        let (told, lifted) = surface.lifting(&moved(120.0, 50.0));
        assert_eq!(lifted, ["carried"]);
        assert!(
            matches!(
                told[..],
                [Told::Dragged(Drag {
                    phase: DragPhase::Began,
                    ..
                })]
            ),
            "{told:?}"
        );
        assert_eq!(rested(&surface), (0.0, 0));

        surface.take(&Input::Down {
            by: Finger::Pointer,
            x: 150.0,
            y: 50.0,
            keys: Modifiers::default(),
        });
        let (_, lifted) = surface.lifting(&Input::Moved {
            by: Finger::Pointer,
            x: 120.0,
            y: 50.0,
        });
        assert_eq!(lifted, ["carried"], "the pointer lifts at once");
    }

    #[test]
    fn a_drag_let_go_of_on_its_surface_was_turned_down() {
        let carried = empty().draggable("carried", |_| empty()).on_drag(|drag| {
            Told::Dragged(Drag {
                dx: 0.0,
                dy: 0.0,
                ..drag
            })
        });
        let lift = |surface: &mut Surface| {
            surface.take(&Input::Down {
                by: Finger::Pointer,
                x: 50.0,
                y: 50.0,
                keys: Modifiers::default(),
            });
            let (mut told, mut lifts) = (Vec::new(), Vec::new());
            surface.fingers.take(
                &mut surface.root,
                &Input::Moved {
                    by: Finger::Pointer,
                    x: 80.0,
                    y: 50.0,
                },
                surface.now,
                surface.now,
                &mut told,
                &mut lifts,
            );
            lifts.pop().expect("a drag lifted")
        };
        let mut surface = Surface::new(carried);
        let lifted = lift(&mut surface);
        assert!(matches!(
            lifted.refused,
            Some(Told::Dragged(Drag {
                phase: DragPhase::Refused,
                ..
            }))
        ));
        surface.take(&Input::Moved {
            by: Finger::Pointer,
            x: 90.0,
            y: 50.0,
        });
        assert!(!lifted.turned_down.get());
        surface.take(&Input::Up {
            by: Finger::Pointer,
        });
        assert!(lifted.turned_down.get());

        // Once the compositor has the pointer, the press is its own.
        let lifted = lift(&mut surface);
        surface.take(&Input::Left);
        surface.take(&Input::Up {
            by: Finger::Pointer,
        });
        assert!(!lifted.turned_down.get());
    }
}
