//! The pointer and fingers on a surface's views: what they hover and
//! press, held long or dragged, what they scroll, and fingers read whole
//! by the views that ask for them.

use std::time::{Duration, Instant};

use meridian_canvas::{Curve, NodeId};
use meridian_motion::Spring;

use crate::{
    seat::Input,
    surface::Bounds,
    tree::{Glide, Node, Place, Scrolled, Shown},
    view::{Axis, Carry, CarryPhase, Drag, DragPhase, Finger, Phase, Touch, View},
};

pub(crate) const LONG_PRESS: Duration = Duration::from_millis(500);

pub(crate) const NEAR: f32 = 8.0;

/// How fast a flung scroll view slows, per second, as GTK's kinetic
/// scrolling.
const DECELERATION: f32 = 4.0;

/// How far back a finger's way is read for how fast it went as it lifts.
const RECENT: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, PartialEq)]
enum Held {
    Touch,
    Gesture {
        dragging: bool,
        done: bool,
        long: Option<Instant>,
    },
    Lifted,
    Scroll {
        scroll: NodeId,
        axis: Axis,
        took: f32,
        offset: f32,
        recent: Vec<(Instant, f32)>,
    },
}

#[derive(Debug)]
struct Press {
    by: Finger,
    target: NodeId,
    from: (f32, f32),
    at: (f32, f32),
    held: Held,
}

#[derive(Debug, Default)]
pub(crate) struct Fingers {
    pointer: Option<(f32, f32)>,
    presses: Vec<Press>,
    taking: Option<NodeId>,
}

pub(crate) struct Lift<M> {
    pub(crate) text: String,
    pub(crate) icon: View<M>,
    pub(crate) ended: Option<M>,
}

fn along(axis: Axis, (x, y): (f32, f32)) -> f32 {
    match axis {
        Axis::Across => x,
        Axis::Down => y,
    }
}

impl Fingers {
    pub(crate) fn take<M: Clone>(
        &mut self,
        root: &mut Node<M>,
        input: &Input,
        now: Instant,
        told: &mut Vec<M>,
        lifts: &mut Vec<Lift<M>>,
    ) -> Option<Instant> {
        match *input {
            Input::Moved { by, x, y } => {
                if by == Finger::Pointer {
                    self.pointer = Some((x, y));
                }
                for press in self.presses.iter_mut().filter(|press| press.by == by) {
                    press.at = (x, y);
                    lifts.extend(moved(root, press, now, told));
                }
                // The compositor has the pointer or finger for the drag now.
                self.presses.retain(|press| press.held != Held::Lifted);
            }
            Input::Left => self.pointer = None,
            Input::Down { by, x, y } => {
                if by == Finger::Pointer {
                    self.pointer = Some((x, y));
                }
                self.presses.retain(|press| press.by != by);
                stop_glides(root, x, y, now);
                let (target, held) = if let Some(target) = touchable(root, x, y) {
                    (target, Held::Touch)
                } else {
                    let target = pressable(root, x, y).or_else(|| scrollable(root, x, y))?;
                    let (node, _) = find(root, target, (0.0, 0.0))?;
                    let long = node.handlers.long_press.as_ref().map(|_| now + LONG_PRESS);
                    let held = Held::Gesture {
                        dragging: false,
                        done: false,
                        long,
                    };
                    (target, held)
                };
                let press = Press {
                    by,
                    target,
                    from: (x, y),
                    at: (x, y),
                    held,
                };
                if press.held == Held::Touch {
                    touched(root, &press, Phase::Down, told);
                }
                let long = match press.held {
                    Held::Gesture { long, .. } => long,
                    _ => None,
                };
                self.presses.push(press);
                return long;
            }
            Input::Up { by } => {
                if let Some(at) = self.presses.iter().position(|press| press.by == by) {
                    let press = self.presses.remove(at);
                    ended(root, &press, false, now, told);
                }
            }
            Input::Cancelled => {
                let (cancelled, kept) = std::mem::take(&mut self.presses)
                    .into_iter()
                    .partition(|press| press.by != Finger::Pointer);
                self.presses = kept;
                for press in cancelled {
                    ended(root, &press, true, now, told);
                }
            }
            Input::Scroll { dx, dy, notches } => {
                if let Some(pointer) = self.pointer {
                    wheel(root, pointer, (dx, dy), notches, now);
                }
            }
            // The focus takes the keyboard, what input methods compose and
            // what is pasted; the views taking it, what is carried.
            Input::Secondary { .. }
            | Input::Carried(_)
            | Input::Focused(_)
            | Input::Key(_)
            | Input::Typing(_)
            | Input::Composed { .. }
            | Input::Pasted(_) => {}
        }
        None
    }

    pub(crate) fn carried<M>(&mut self, root: &Node<M>, carry: &Carry, told: &mut Vec<M>) -> bool {
        let under = deepest(root, carry.x, carry.y, &|node| {
            node.handlers.carried.is_some()
        });
        let tell = |id: NodeId, phase: CarryPhase| {
            let (node, _) = find(root, id, (0.0, 0.0))?;
            node.handlers.carried.as_ref().and_then(|carried| {
                carried(Carry {
                    phase,
                    x: carry.x,
                    y: carry.y,
                })
            })
        };
        let taking = self.taking.take();
        let stays = taking.filter(|&taking| Some(taking) == under);
        let left = match carry.phase {
            CarryPhase::Over | CarryPhase::Dropped(_) => taking.filter(|_| stays.is_none()),
            CarryPhase::Left => taking,
        };
        if let Some(left) = left {
            told.extend(tell(left, CarryPhase::Left));
        }
        match &carry.phase {
            CarryPhase::Over => {
                let taken = under.and_then(|id| tell(id, CarryPhase::Over).map(|told| (id, told)));
                self.taking = taken.as_ref().map(|(id, _)| *id);
                told.extend(taken.map(|(_, taken)| taken));
            }
            // Only where it was taken.
            CarryPhase::Dropped(text) => {
                told.extend(stays.and_then(|id| tell(id, CarryPhase::Dropped(text.clone()))));
            }
            CarryPhase::Left => {}
        }
        self.taking.is_some()
    }

    pub(crate) fn tick<M: Clone>(&mut self, root: &Node<M>, now: Instant, told: &mut Vec<M>) {
        for press in &mut self.presses {
            let Held::Gesture { done, long, .. } = &mut press.held else {
                continue;
            };
            if long.is_some_and(|long| long <= now) {
                *long = None;
                *done = true;
                if let Some((node, _)) = find(root, press.target, (0.0, 0.0)) {
                    told.extend(node.handlers.long_press.clone());
                }
            }
        }
    }

    pub(crate) fn mark<M>(&self, root: &mut Node<M>) {
        mark(root, (0.0, 0.0), self.pointer, &self.presses);
    }
}

pub(crate) fn drawn_at<M>(node: &Node<M>) -> Place {
    Place {
        x: node.place.x + node.look.offset.x,
        y: node.place.y + node.look.offset.y,
        ..node.place
    }
}

pub(crate) fn unlaid<M>(node: &Node<M>) -> (f32, f32) {
    let (Shown::Scroll(scrolled), Some(content)) = (&node.shown, node.children.first()) else {
        return (0.0, 0.0);
    };
    // Layout moves it by whole pixels too.
    let offset = scrolled.offset.round();
    match scrolled.axis {
        Axis::Across => (content.place.x + offset, 0.0),
        Axis::Down => (0.0, content.place.y + offset),
    }
}

pub(crate) fn solid<M>(node: &Node<M>, origin: (f32, f32), found: &mut Vec<Bounds>) {
    let place = drawn_at(node);
    let corner = (origin.0 + place.x, origin.1 + place.y);
    if node.handlers.solid {
        let (left, top) = (corner.0.floor(), corner.1.floor());
        let (right, bottom) = (
            (corner.0 + place.width).ceil(),
            (corner.1 + place.height).ceil(),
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
    let (dx, dy) = unlaid(node);
    for child in node.children.iter().filter(|child| node.shown.shows(child)) {
        solid(child, (corner.0 - dx, corner.1 - dy), found);
    }
}

pub(crate) fn id_of<M>(node: &Node<M>) -> Option<NodeId> {
    node.sent.group.as_ref().map(|(id, _)| *id)
}

fn find<M>(node: &Node<M>, id: NodeId, origin: (f32, f32)) -> Option<(&Node<M>, (f32, f32))> {
    let place = drawn_at(node);
    let corner = (origin.0 + place.x, origin.1 + place.y);
    if id_of(node) == Some(id) {
        return Some((node, corner));
    }
    let (dx, dy) = unlaid(node);
    let inner = (corner.0 - dx, corner.1 - dy);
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
            .any(|child| find(child, id, (0.0, 0.0)).is_some());
    match &node.shown {
        Shown::Scroll(scrolled) if holds => id_of(node).map(|own| (own, scrolled.axis)),
        _ => None,
    }
}

fn touchable<M>(node: &Node<M>, x: f32, y: f32) -> Option<NodeId> {
    let place = drawn_at(node);
    if !place.contains(x, y) || node.handlers.insensitive {
        return None;
    }
    if node.handlers.touch.is_some() {
        return id_of(node);
    }
    let (dx, dy) = unlaid(node);
    let (x, y) = (x - place.x + dx, y - place.y + dy);
    node.children
        .iter()
        .filter(|child| node.shown.shows(child))
        .rev()
        .find_map(|child| touchable(child, x, y))
}

fn pressable<M>(node: &Node<M>, x: f32, y: f32) -> Option<NodeId> {
    deepest(node, x, y, &|node| node.handlers.gestures())
}

pub(crate) fn secondary<M>(root: &Node<M>, x: f32, y: f32) -> Option<M> {
    let id = deepest(root, x, y, &|node| node.handlers.secondary.is_some())?;
    let (node, _) = find(root, id, (0.0, 0.0))?;
    node.handlers
        .secondary
        .as_ref()
        .map(|pressed| pressed(x, y))
}

fn scrollable<M>(node: &Node<M>, x: f32, y: f32) -> Option<NodeId> {
    deepest(node, x, y, &|node| matches!(node.shown, Shown::Scroll(_)))
}

pub(crate) fn deepest<M>(
    node: &Node<M>,
    x: f32,
    y: f32,
    wanted: &dyn Fn(&Node<M>) -> bool,
) -> Option<NodeId> {
    let place = drawn_at(node);
    if !place.contains(x, y) || node.handlers.insensitive {
        return None;
    }
    let (dx, dy) = unlaid(node);
    let (x, y) = (x - place.x + dx, y - place.y + dy);
    node.children
        .iter()
        .filter(|child| node.shown.shows(child))
        .rev()
        .find_map(|child| deepest(child, x, y, wanted))
        .or_else(|| id_of(node).filter(|_| wanted(node)))
}

fn stop_glides<M>(node: &mut Node<M>, x: f32, y: f32, now: Instant) {
    let place = drawn_at(node);
    if !place.contains(x, y) {
        return;
    }
    if let Shown::Scroll(scrolled) = &mut node.shown
        && let Some(glide) = scrolled.glide.take()
    {
        scrolled.offset = glide.at(now);
    }
    let (dx, dy) = unlaid(node);
    let (x, y) = (x - place.x + dx, y - place.y + dy);
    for child in &mut node.children {
        stop_glides(child, x, y, now);
    }
}

fn wheel<M>(root: &mut Node<M>, at: (f32, f32), (dx, dy): (f32, f32), notches: bool, now: Instant) {
    let Some(id) = scrollable(root, at.0, at.1) else {
        return;
    };
    let shown = find(root, id, (0.0, 0.0)).map_or(0.0, |(node, _)| match &node.shown {
        Shown::Scroll(scrolled) => along(scrolled.axis, (node.place.width, node.place.height)),
        _ => 0.0,
    });
    let Some(scrolled) = scrolled(root, id) else {
        return;
    };
    // A wheel turning only up and down scrolls what scrolls across, too.
    let by = if scrolled.axis == Axis::Across && dx != 0.0 {
        dx
    } else {
        dy
    };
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
}

fn over<M>(node: &Node<M>, corner: (f32, f32), (x, y): (f32, f32)) -> bool {
    let (x, y) = (x - corner.0, y - corner.1);
    x >= 0.0 && y >= 0.0 && x < node.place.width && y < node.place.height
}

fn touched<M>(root: &Node<M>, press: &Press, phase: Phase, told: &mut Vec<M>) {
    let Some((node, corner)) = find(root, press.target, (0.0, 0.0)) else {
        return;
    };
    if let Some(touch) = &node.handlers.touch {
        told.extend(touch(Touch {
            finger: press.by,
            phase,
            x: press.at.0 - corner.0,
            y: press.at.1 - corner.1,
            width: node.place.width,
            height: node.place.height,
        }));
    }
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

fn moved<M>(
    root: &mut Node<M>,
    press: &mut Press,
    now: Instant,
    told: &mut Vec<M>,
) -> Option<Lift<M>> {
    if press.held == Held::Touch {
        touched(root, press, Phase::Moved, told);
        return None;
    }
    if let Held::Scroll {
        scroll,
        axis,
        took,
        offset,
        recent,
    } = &mut press.held
    {
        let at = along(*axis, press.at);
        recent.retain(|(when, _)| now.saturating_duration_since(*when) <= RECENT);
        recent.push((now, at));
        if let Some(scrolled) = scrolled(root, *scroll) {
            scrolled.offset = (*offset - (at - *took)).clamp(0.0, scrolled.most);
        }
        return None;
    }
    let far = f32::hypot(press.at.0 - press.from.0, press.at.1 - press.from.1) > NEAR;
    let (node, _) = find(root, press.target, (0.0, 0.0))?;
    let draggable = node.handlers.drag.is_some() || node.handlers.carries.is_some();
    let Held::Gesture { dragging, long, .. } = &mut press.held else {
        return None;
    };
    if *dragging {
        dragged(node, press, DragPhase::Moved, told);
    } else if far {
        *long = None;
        if draggable {
            *dragging = true;
            dragged(node, press, DragPhase::Began, told);
            if let Some(carries) = &node.handlers.carries {
                let mut ended = Vec::new();
                dragged(node, press, DragPhase::Ended, &mut ended);
                let lift = Lift {
                    text: carries.text.clone(),
                    icon: (carries.icon)(),
                    ended: ended.pop(),
                };
                press.held = Held::Lifted;
                return Some(lift);
            }
        } else if let Finger::Touch(_) = press.by
            // As in GTK, only fingers drag what scrolls.
            && let Some((scroll, axis)) = scroller(root, press.target)
        {
            let offset = scrolled(root, scroll).map_or(0.0, |scrolled| scrolled.offset);
            let took = along(axis, press.at);
            press.held = Held::Scroll {
                scroll,
                axis,
                took,
                offset,
                recent: vec![(now, took)],
            };
        }
    }
    None
}

fn fling<M>(root: &mut Node<M>, scroll: NodeId, recent: &[(Instant, f32)], now: Instant) {
    let (Some(first), Some(last)) = (recent.first(), recent.last()) else {
        return;
    };
    let lately = now.saturating_duration_since(last.0) <= RECENT;
    let took = last.0.saturating_duration_since(first.0).as_secs_f32();
    if !lately || took <= 0.0 {
        return;
    }
    let speed = -(last.1 - first.1) / took;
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
        curve: Curve::Decay { rate: DECELERATION },
        since: now,
        cookie: None,
    });
    scrolled.offset = to;
}

fn ended<M: Clone>(
    root: &mut Node<M>,
    press: &Press,
    cancelled: bool,
    now: Instant,
    told: &mut Vec<M>,
) {
    if let Held::Scroll { scroll, recent, .. } = &press.held {
        if !cancelled {
            fling(root, *scroll, recent, now);
        }
        return;
    }
    let Some((node, corner)) = find(root, press.target, (0.0, 0.0)) else {
        return;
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
        Held::Gesture { done: false, .. } if !cancelled && over(node, corner, press.at) => {
            told.extend(node.handlers.press.clone());
        }
        Held::Gesture { .. } | Held::Lifted | Held::Scroll { .. } => {}
    }
}

fn mark<M>(node: &mut Node<M>, origin: (f32, f32), pointer: Option<(f32, f32)>, presses: &[Press]) {
    let place = drawn_at(node);
    let corner = (origin.0 + place.x, origin.1 + place.y);
    node.touched.hovered = pointer.is_some_and(|at| over(node, corner, at));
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
                && over(node, corner, press.at)
        })
    });
    for child in &mut node.children {
        mark(child, corner, pointer, presses);
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::{Fingers, LONG_PRESS};
    use crate::{
        draw::drawn,
        seat::Input,
        tree::Node,
        tree::Shown,
        view::{
            Align, Axis, Drag, DragPhase, Finger, Phase, Touch, View, empty, lazy_grid, overlay,
            row, scroll,
        },
    };

    #[derive(Debug, Clone, PartialEq)]
    enum Told {
        Pressed(u8),
        Held,
        Dragged(Drag),
        Touched(Touch),
    }

    const FINGER: Finger = Finger::Touch(3);

    fn down(x: f32, y: f32) -> Input {
        Input::Down { by: FINGER, x, y }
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
            let mut told = Vec::new();
            self.fingers
                .take(&mut self.root, input, self.now, &mut told, &mut Vec::new());
            told
        }

        fn wait(&mut self, long: std::time::Duration) -> Vec<Told> {
            self.now += long;
            let mut told = Vec::new();
            self.fingers.tick(&self.root, self.now, &mut told);
            told
        }
    }

    fn two() -> View<Told> {
        row([
            empty().least(100.0, 100.0).on_press(Told::Pressed(1)),
            empty().least(100.0, 100.0).on_press(Told::Pressed(2)),
        ])
    }

    fn list() -> View<Told> {
        scroll(
            Axis::Down,
            lazy_grid(1, 100, (200.0, 20.0), |at| {
                empty().on_press(Told::Pressed(u8::try_from(at).unwrap_or(u8::MAX)))
            }),
        )
    }

    fn offset(surface: &Surface) -> (f32, bool) {
        match &surface.root.shown {
            Shown::Scroll(scrolled) => (scrolled.offset, scrolled.glide.is_some()),
            _ => unreachable!("a scroll view"),
        }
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
    fn the_pointer_dragging_on_a_list_scrolls_nothing() {
        let mut surface = Surface::new(list());
        let by = Finger::Pointer;
        surface.take(&Input::Down {
            by,
            x: 50.0,
            y: 50.0,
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
        // 50 pixels in 50 ms, slowing by GTK's 4 a second: 250 pixels on.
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
            overlay([empty()
                .least(100.0, 100.0)
                .holds_presses()
                .align(Align::Start, Align::Start)])
            .on_press(Told::Pressed(1)),
        );
        surface.take(&down(50.0, 50.0));
        assert_eq!(surface.take(&UP), []);
        surface.take(&down(150.0, 50.0));
        assert_eq!(surface.take(&UP), [Told::Pressed(1)]);
    }

    #[test]
    fn nothing_in_an_insensitive_view_is_pressed_or_touched() {
        let mut surface = Surface::new(row([
            row([empty().least(100.0, 100.0).on_press(Told::Pressed(1))]).sensitive(false),
            empty()
                .least(100.0, 100.0)
                .on_touch(|touch| Some(Told::Touched(touch)))
                .sensitive(false),
        ]));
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
    fn a_finger_moving_away_is_not_held_long() {
        let mut surface =
            Surface::new(empty().on_press(Told::Pressed(1)).on_long_press(Told::Held));
        surface.take(&down(10.0, 10.0));
        surface.take(&moved(30.0, 10.0));
        assert_eq!(surface.wait(LONG_PRESS), []);
        assert_eq!(surface.take(&UP), [Told::Pressed(1)]);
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
    fn a_view_reading_fingers_takes_them_ahead_of_what_is_in_it() {
        let read = overlay([empty().least(50.0, 50.0).on_press(Told::Pressed(1))])
            .least(100.0, 100.0)
            .offset(50.0, 0.0)
            .on_touch(|touch| Some(Told::Touched(touch)));
        let mut surface = Surface::new(row([read, empty()]));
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
}
