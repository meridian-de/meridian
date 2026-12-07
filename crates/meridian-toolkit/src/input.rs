//! The pointer and fingers on a surface's views: what they hover and
//! press, held long or dragged, what they scroll, and fingers read whole
//! by the views that ask for them.

mod fingers;
pub(crate) use fingers::Taken;
mod hit;
mod scroll;

use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

use meridian_canvas::{NodeId, Rect};

pub(crate) use self::hit::{
    Secondary, deepest, drawn_as, drawn_at, find, find_mut, id_of, middle, other_menu,
    pressed_within, secondary, solid, submenu_anchor, unlaid,
};
use self::{
    hit::{dragger, handle_under, handled, link_under, pressable, scroll_at_edge, scrolled},
    scroll::{fling, rest, scroll_with, scrolls, speed},
};
use crate::{
    haptics::Haptic,
    tree::{BAR_REST, Node, Rest, Shown},
    view::{
        Axis, Band, Carry, Drag, DragData, DragPhase, DragPreview, DropData, Fellow, Finger,
        MakesIcon, Modifiers, Phase, PointerButton, Touch, WindowControl,
    },
};

pub(crate) const LONG_PRESS: Duration = Duration::from_millis(500);

const PINCH_STEP: f32 = 1.25;

/// How long the pointer rests on a view before its tooltip shows, and
/// how soon after one went the next shows at once, the pointer going
/// along from one view to the next.
pub(crate) const TOOLTIP_WAIT: Duration = Duration::from_millis(500);
const TOOLTIP_BROWSING: Duration = Duration::from_millis(500);

pub(crate) const NEAR: f32 = 8.0;

/// How soon after a click on what moves a window or in a text field
/// another makes a double click, as the default of the
/// `gtk-double-click-time` setting; and after a tap, another tap.
pub(crate) const DOUBLE_CLICK: Duration = Duration::from_millis(400);
const DOUBLE_TAP_REACH: f32 = 48.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum WindowAsk {
    Move,
    Control(WindowControl),
    Menu(f32, f32),
}

/// How fast a flung scroll view slows, per second.
const DECELERATION: f32 = 4.0;

/// How fast pages are let go of at least, in pages a second, to turn on
/// to the next page instead of snapping back to the nearest.
const TURNING: f32 = 0.4;

const NOTCH: f32 = 15.0;

const RECENT: Duration = Duration::from_millis(100);
const LATEST: Duration = Duration::from_micros(41_667);

#[derive(Debug, Clone, PartialEq)]
enum Held {
    Touch,
    Gesture {
        dragging: bool,
        done: bool,
        long: Option<Instant>,
        held_long: bool,
        edged: Option<Instant>,
        recent: Vec<(Instant, (f32, f32))>,
    },
    Lifted(Rc<Cell<bool>>),
    Scroll {
        scroll: NodeId,
        axis: Axis,
        took: f32,
        offset: f32,
        recent: Vec<(Instant, f32)>,
        pulled: bool,
    },
    Band {
        grid: NodeId,
        from: (f32, f32),
        drawn: bool,
        cells: Vec<usize>,
        scroll: Option<(NodeId, Axis)>,
        edged: Option<Instant>,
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
    set_from: Option<f32>,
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

#[derive(Debug)]
struct Edging {
    scroll: NodeId,
    carry: Carry,
    since: Option<Instant>,
}

#[derive(Debug, Default)]
pub(crate) struct Fingers {
    pointer: Option<(f32, f32)>,
    presses: Vec<Press>,
    taking: Option<NodeId>,
    carried_at: Option<(f32, f32)>,
    springing: Option<Springing>,
    edging: Option<Edging>,
    wheeled: Option<(NodeId, Vec<(Instant, f32)>)>,
    notched: (f32, f32),
    pinch_steps: i32,
    pinching: Option<Pinching>,
    followed_pinch: Option<crate::view::Pinch>,
    browsing: Option<Instant>,
    rests: bool,
    clicked: Option<(Instant, (f32, f32))>,
    double_clicked: Option<(NodeId, Instant, (f32, f32))>,
    tapped: Option<(NodeId, Instant, (f32, f32))>,
    pub(crate) asks: Vec<WindowAsk>,
    pub(crate) felt: Vec<Haptic>,
    pub(crate) pressed: Pressed,
    direct_hover: Option<NodeId>,
    direct_capture: Option<(NodeId, u8)>,
    direct_click: Option<DirectClick>,
    modifiers: Modifiers,
    pub(crate) direct_consumed: bool,
    long_press_touch: Option<Finger>,
    pace: f64,
}

type DirectClick = (NodeId, PointerButton, u8, Instant, (f32, f32));
#[derive(Debug)]
struct Pinching {
    fingers: [(Finger, (f32, f32)); 2],
    apart: f32,
}

impl Pinching {
    fn apart(&self) -> f32 {
        let [(_, a), (_, b)] = self.fingers;
        (a.0 - b.0).hypot(a.1 - b.1)
    }

    fn has(&self, finger: Finger) -> bool {
        self.fingers.iter().any(|(by, _)| *by == finger)
    }

    fn middle(&self) -> (f32, f32) {
        let [(_, a), (_, b)] = self.fingers;
        (a.0.midpoint(b.0), a.1.midpoint(b.1))
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ContextMenuOpen {
    pub(crate) id: NodeId,
    pub(crate) local: (f32, f32),
    pub(crate) keyed: bool,
    pub(crate) touch: Option<Finger>,
}

#[derive(Debug, Default)]
pub(crate) struct Pressed {
    pub(crate) opened: Vec<NodeId>,
    pub(crate) switches: Vec<(NodeId, crate::view::Key)>,
    pub(crate) toggles_reveal: Vec<NodeId>,
    pub(crate) toggles_expand: Vec<NodeId>,
    pub(crate) context_menus: Vec<ContextMenuOpen>,
    pub(crate) picked: bool,
}

impl Pressed {
    pub(crate) fn add(&mut self, other: Self) {
        self.opened.extend(other.opened);
        self.switches.extend(other.switches);
        self.toggles_reveal.extend(other.toggles_reveal);
        self.toggles_expand.extend(other.toggles_expand);
        self.context_menus.extend(other.context_menus);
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
    pub(crate) detach: Option<M>,
    pub(crate) turned_down: Rc<Cell<bool>>,
}

fn along(axis: Axis, (x, y): (f32, f32)) -> f32 {
    match axis {
        Axis::Across => x,
        Axis::Down => y,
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

    /// The frame child `index` of `node` (framed by `self`) is laid out in:
    /// a scroll view's pinned header (`index > 0`) stays fixed at `self`,
    /// unaffected by unlaid scroll offsets.
    pub(crate) fn within_child<M>(self, node: &Node<M>, index: usize) -> Self {
        if index > 0 && matches!(node.shown, Shown::Scroll(_)) {
            return self;
        }
        self.within(node)
    }

    pub(crate) fn local(self, (x, y): (f32, f32)) -> Option<(f32, f32)> {
        (self.scale > 0.0).then(|| ((x - self.x) / self.scale, (y - self.y) / self.scale))
    }

    fn covers<M>(self, node: &Node<M>, at: (f32, f32)) -> bool {
        let reach = node.handlers.get().map(|h| h.reach).unwrap_or_default();
        self.local(at).is_some_and(|(x, y)| {
            x >= -reach.left
                && y >= -reach.top
                && x < node.place.width + reach.right
                && y < node.place.height + reach.bottom
        })
    }

    fn may_hold<M>(self, node: &Node<M>, at: (f32, f32)) -> bool {
        node.handlers.spills() || self.covers(node, at)
    }
}

enum Away<M> {
    Lift(Lift<M>),
    Window,
}

enum Hit {
    Found(NodeId),
    Blocked,
    Missed,
}

fn touched<M>(root: &Node<M>, press: &Press, phase: Phase, told: &mut Vec<M>) {
    if let Some((node, touch)) = touch_of(root, press, phase)
        && let Some(touched) = node.handlers.get().and_then(|h| h.touch.as_ref())
    {
        told.extend(touched(touch));
    }
}

fn felt_touch<M>(root: &Node<M>, press: &mut Press, phase: Phase, felt: &mut Vec<Haptic>) {
    let Some((node, touch)) = touch_of(root, press, phase) else {
        return;
    };
    let Some(feels) = node.handlers.get().and_then(|h| h.touch_feel.as_ref()) else {
        return;
    };
    let feel = feels(&touch);
    if feel.is_some() && feel != press.felt {
        felt.extend(feel);
    }
    press.felt = feel;
}

fn set_share<M>(root: &Node<M>, target: NodeId) -> Option<f32> {
    let (node, _) = find(root, target, Frame::SURFACE)?;
    let value = node.handlers.get()?.access.as_ref()?.value.as_ref()?;
    let span = value.upper - value.lower;
    (span != 0.0).then(|| ((value.now - value.lower) / span).clamp(0.0, 1.0) as f32)
}

fn touch_of<'a, M>(root: &'a Node<M>, press: &Press, phase: Phase) -> Option<(&'a Node<M>, Touch)> {
    let (node, frame) = find(root, press.target, Frame::SURFACE)?;
    let (x, y) = frame.local(press.at)?;
    let (from_x, from_y) = frame.local(press.from)?;
    let touch = Touch {
        finger: press.by,
        phase,
        x,
        y,
        from_x,
        from_y,
        width: node.place.width,
        height: node.place.height,
        set_from: press.set_from,
        modifiers: press.keys,
        clicks: 1,
    };
    Some((node, touch))
}

pub(super) fn latest_span<T: Copy>(recent: &[(Instant, T)], now: Instant) -> Option<(T, T, f32)> {
    let &(last_at, last_pos) = recent.last()?;
    if now.saturating_duration_since(last_at) > LATEST {
        return None;
    }
    let first = recent
        .iter()
        .find(|&&(when, _)| last_at.saturating_duration_since(when) <= LATEST)
        .filter(|&&(when, _)| when < last_at)
        .or_else(|| recent.iter().rev().nth(1));
    let &(first_at, first_pos) = first?;
    let took = last_at.saturating_duration_since(first_at).as_secs_f32();
    (took > 0.0).then_some((first_pos, last_pos, took))
}

fn drag_velocity(recent: &[(Instant, (f32, f32))], now: Instant) -> (f32, f32) {
    let Some((first_pos, last_pos, took)) = latest_span(recent, now) else {
        return (0.0, 0.0);
    };
    (
        (last_pos.0 - first_pos.0) / took,
        (last_pos.1 - first_pos.1) / took,
    )
}

fn dragged<M>(
    node: &Node<M>,
    press: &Press,
    phase: DragPhase,
    (vx, vy): (f32, f32),
    told: &mut Vec<M>,
) {
    let event = Drag {
        finger: press.by,
        phase,
        dx: press.at.0 - press.from.0,
        dy: press.at.1 - press.from.1,
        x: press.at.0,
        y: press.at.1,
        vx,
        vy,
        keys: press.keys,
    };
    if let Some(handlers) = node.handlers.get() {
        if let Some(drag) = &handlers.drag {
            told.push(drag(event));
        }
        if let Some(drag) = handlers.run.as_deref().and_then(|r| r.drag.as_ref()) {
            drag(event);
        }
    }
}

/// How near an end of a scroll view the pointer drawing a band in it, or
/// what a drag carries over it, scrolls it on, and how fast for each
/// logical pixel it is that far in or past it, in logical pixels a second.
const EDGE: f32 = 30.0;
const EDGE_SPEED: f32 = 15.0;

const EDGE_TICK: Duration = Duration::from_millis(16);

fn edge_depth(along: f32, length: f32) -> f32 {
    if along < EDGE {
        along - EDGE
    } else {
        (along - (length - EDGE)).max(0.0)
    }
}

fn scroll_on(scrolled: &mut crate::tree::Scrolled, depth: f32, since: Instant, now: Instant) {
    scrolled.glide = None;
    let speed = depth.clamp(-2.0 * EDGE, 2.0 * EDGE) * EDGE_SPEED;
    let by = speed * now.duration_since(since).as_secs_f32();
    scrolled.offset = (scrolled.offset + by).clamp(0.0, scrolled.most);
}

/// Scrolls the view the band of `press` is in while its pointer is at
/// that view's edge, as far as the time since it last did at `now` takes
/// it, and draws the band on: when to again, none once the pointer left
/// the edge.
fn band_at_edge<M>(
    root: &mut Node<M>,
    press: &mut Press,
    now: Instant,
    told: &mut Vec<M>,
) -> Option<Instant> {
    let (at, keys) = (press.at, press.keys);
    let Held::Band {
        grid,
        from,
        drawn: true,
        cells,
        scroll: Some((scroll, axis)),
        edged,
    } = &mut press.held
    else {
        return None;
    };
    let (node, frame) = find(root, *scroll, Frame::SURFACE)?;
    let (x, y) = frame.local(at)?;
    let (along, length) = match axis {
        Axis::Across => (x, node.place.width),
        Axis::Down => (y, node.place.height),
    };
    let depth = edge_depth(along, length);
    if depth == 0.0 {
        *edged = None;
        return None;
    }
    let since = edged.replace(now).unwrap_or(now);
    if let Some(scrolled) = scrolled(root, *scroll) {
        scroll_on(scrolled, depth, since, now);
    }
    let now_covered = band(root, *grid, *from, at, true);
    if now_covered != *cells {
        cells.clone_from(&now_covered);
        banded(root, *grid, now_covered, keys, false, told);
    }
    Some(now + EDGE_TICK)
}

fn drag_at_edge<M>(
    root: &mut Node<M>,
    press: &mut Press,
    now: Instant,
    told: &mut Vec<M>,
) -> Option<Instant> {
    let target = press.target;
    let at = press.at;
    let Held::Gesture {
        dragging: true,
        edged,
        ..
    } = &mut press.held
    else {
        return None;
    };
    let by_handle = find(root, target, Frame::SURFACE)
        .is_some_and(|(node, _)| node.handlers.get().is_some_and(|h| h.dragged_by_handle));
    if !by_handle {
        *edged = None;
        return None;
    }
    let Some((scroll, depth)) = scroll_at_edge(root, Frame::SURFACE, at) else {
        *edged = None;
        return None;
    };
    let since = edged.replace(now).unwrap_or(now);
    if let Some(scrolled) = scrolled(root, scroll) {
        scroll_on(scrolled, depth, since, now);
    }
    if let Some((node, _)) = find(root, target, Frame::SURFACE) {
        dragged(node, press, DragPhase::Moved, (0.0, 0.0), told);
    }
    Some(now + EDGE_TICK)
}

fn band<M>(
    root: &mut Node<M>,
    grid: NodeId,
    from: (f32, f32),
    to: (f32, f32),
    held: bool,
) -> Vec<usize> {
    let Some((node, frame)) = find_mut(root, grid, Frame::SURFACE) else {
        return Vec::new();
    };
    let Some(to) = frame.local(to) else {
        return Vec::new();
    };
    let (width, height) = (node.place.width, node.place.height);
    let Shown::LazyGrid(lazy) = &mut node.shown else {
        return Vec::new();
    };
    let (left, right) = (from.0.min(to.0).max(0.0), from.0.max(to.0).min(width));
    let (top, bottom) = (from.1.min(to.1).max(0.0), from.1.max(to.1).min(height));
    let rect = Rect {
        x: left,
        y: top,
        width: (right - left).max(0.0),
        height: (bottom - top).max(0.0),
    };
    lazy.band = held.then_some(rect);
    lazy.covered(rect, width)
}

fn banded<M>(
    root: &Node<M>,
    grid: NodeId,
    cells: Vec<usize>,
    keys: Modifiers,
    ended: bool,
    told: &mut Vec<M>,
) {
    if let Some((node, _)) = find(root, grid, Frame::SURFACE)
        && let Some(banded) = node.handlers.get().and_then(|h| h.band.as_ref())
    {
        told.push(banded(Band { cells, keys, ended }));
    }
}

fn band_moved<M>(root: &mut Node<M>, press: &mut Press, far: bool, told: &mut Vec<M>) {
    let Held::Band {
        grid,
        from,
        drawn,
        cells,
        ..
    } = &mut press.held
    else {
        return;
    };
    if !far && !*drawn {
        return;
    }
    let now = band(root, *grid, *from, press.at, true);
    if !*drawn || now != *cells {
        *drawn = true;
        cells.clone_from(&now);
        banded(root, *grid, now, press.keys, false, told);
    }
}

fn moved<M: Clone>(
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
    let far = f32::hypot(press.at.0 - press.from.0, press.at.1 - press.from.1) > NEAR;
    if matches!(press.held, Held::Band { .. }) {
        band_moved(root, press, far, told);
        return None;
    }
    if scrolls(root, press, at, told) {
        return None;
    }
    if far
        && matches!(
            press.held,
            Held::Gesture {
                dragging: false,
                ..
            }
        )
        && let Some(outer) = dragger(
            root,
            press.target,
            handle_under(root, press.from),
            press.by,
            press.from,
            press.at,
        )
    {
        press.target = outer;
    }
    let (node, frame) = find(root, press.target, Frame::SURFACE)?;
    let Held::Gesture {
        dragging,
        long,
        held_long,
        recent,
        ..
    } = &mut press.held
    else {
        return None;
    };
    recent.retain(|&(when, _)| at.saturating_duration_since(when) <= RECENT);
    recent.push((at, press.at));
    let velocity = drag_velocity(recent, at);
    // A finger lifts what a view carries once held long, moving what
    // scrolls before that, as the pointer does at once.
    let handlers = node.handlers.get();
    let moves_window = handlers.is_some_and(|h| h.moves_window || h.backdrop);
    let carries = handlers.and_then(|h| h.carries.as_ref());
    let draggable = if carries.is_some() {
        press.by == Finger::Pointer || *held_long
    } else {
        drags(root, node, frame, press.by, press.from, press.at) || moves_window
    };
    let list_moves_window = list_moves_window(root, node, press.by, press.from);
    if *dragging {
        dragged(node, press, DragPhase::Moved, velocity, told);
    } else if far {
        *long = None;
        if draggable
            && handlers.is_none_or(|h| {
                h.drag.is_none() && h.run.as_deref().is_none_or(|r| r.drag.is_none())
            })
            && moves_window
        {
            // The compositor has the press from here on.
            press.held = Held::Lifted(Rc::new(Cell::new(false)));
            return Some(Away::Window);
        }
        if draggable {
            *dragging = true;
            dragged(node, press, DragPhase::Began, (0.0, 0.0), told);
            if let Some(carries) = carries {
                let (lift, turned_down) = build_lift(root, node, frame, press, carries);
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

fn build_lift<M: Clone>(
    root: &Node<M>,
    node: &Node<M>,
    frame: Frame,
    press: &Press,
    carries: &crate::view::Carries<M>,
) -> (Lift<M>, Rc<Cell<bool>>) {
    let (mut ended, mut refused) = (Vec::new(), Vec::new());
    dragged(node, press, DragPhase::Ended, (0.0, 0.0), &mut ended);
    dragged(node, press, DragPhase::Refused, (0.0, 0.0), &mut refused);
    let turned_down = Rc::new(Cell::new(false));
    let (cell, fellows) = fellows(root, press.target).unwrap_or_default();
    let lift = Lift {
        carried: carries.carried.clone(),
        thrown_away: carries.thrown_away,
        icon: Rc::clone(&carries.icon),
        lifting: DragPreview {
            taken: false,
            from: frame.local(press.from).unwrap_or_default(),
            size: (node.place.width, node.place.height),
            cell,
            fellows,
            by_touch: press.by != Finger::Pointer,
        },
        ended: ended.pop(),
        refused: refused.pop(),
        detach: carries.detach.clone(),
        turned_down: Rc::clone(&turned_down),
    };
    (lift, turned_down)
}

fn fellows<M>(node: &Node<M>, id: NodeId) -> Option<(Option<usize>, Vec<Fellow>)> {
    let inner = node.children.iter().find_map(|child| fellows(child, id));
    if inner.is_some() {
        return inner;
    }
    let Shown::LazyGrid(lazy) = &node.shown else {
        return None;
    };
    let holds = |child: &Node<M>| find(child, id, Frame::SURFACE).is_some();
    let (own, dragged) = (node.children.iter().zip(&lazy.built)).find(|(child, _)| holds(child))?;
    let fellows = (node.children.iter().zip(&lazy.built))
        .filter(|&(child, cell)| cell != dragged && says_selected(child))
        .map(|(child, &cell)| Fellow {
            cell,
            x: child.place.x - own.place.x,
            y: child.place.y - own.place.y,
        })
        .collect();
    Some((Some(*dragged), fellows))
}

fn says_selected<M>(node: &Node<M>) -> bool {
    let selected = node
        .handlers
        .get()
        .and_then(|h| h.access.as_ref())
        .and_then(|access| access.selected);
    selected == Some(true) || node.children.iter().any(says_selected)
}

/// Whether a press of `by` come down `from` there on the list `node`, with
/// nothing under it taking it, moves the window: the pointer scrolls no
/// list by dragging it, so on a window it moves the window as the rest of
/// its backdrop does.
fn list_moves_window<M>(root: &Node<M>, node: &Node<M>, by: Finger, from: (f32, f32)) -> bool {
    by == Finger::Pointer
        && root.handlers.backdrop()
        && matches!(node.shown, Shown::Scroll(_))
        && pressable(root, from).is_none()
}

fn drags<M>(
    root: &Node<M>,
    node: &Node<M>,
    frame: Frame,
    by: Finger,
    from: (f32, f32),
    to: (f32, f32),
) -> bool {
    let Some(handlers) = node.handlers.get() else {
        return false;
    };
    let has_drag =
        handlers.drag.is_some() || handlers.run.as_deref().is_some_and(|r| r.drag.is_some());
    has_drag
        && handled(node, handle_under(root, from))
        && hit::drag_matches(handlers, frame, by, from, to)
}

fn ended<M: Clone>(
    root: &mut Node<M>,
    press: &Press,
    cancelled: bool,
    (at, now): (Instant, Instant),
    pace: f64,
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
    if let Held::Band {
        grid, from, drawn, ..
    } = &press.held
    {
        let cells = band(root, *grid, *from, press.at, false);
        let cells = if *drawn { cells } else { Vec::new() };
        banded(root, *grid, cells, press.keys, true, told);
        return pressed;
    }
    if let Held::Scroll { scroll, recent, .. } = &press.held {
        let speed = if cancelled { 0.0 } else { speed(recent, at) };
        if scrolled(root, *scroll).is_some_and(|scrolled| scrolled.paged.is_some()) {
            rest(root, *scroll, speed, now, pace);
        } else {
            fling(root, *scroll, speed, now, pace);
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
        Held::Gesture {
            dragging: true,
            ref recent,
            ..
        } => {
            let velocity = if cancelled {
                (0.0, 0.0)
            } else {
                drag_velocity(recent, at)
            };
            dragged(node, press, DragPhase::Ended, velocity, told);
        }
        Held::Gesture { done: false, .. } if !cancelled && frame.covers(node, press.at) => {
            activate_gesture_release(root, node, frame, press, told, felt, &mut pressed);
        }
        Held::Gesture { .. }
        | Held::Lifted(_)
        | Held::Scroll { .. }
        | Held::Band { .. }
        | Held::Thumb { .. } => {}
    }
    pressed
}

fn activate_gesture_release<M: Clone>(
    root: &Node<M>,
    node: &Node<M>,
    frame: Frame,
    press: &Press,
    told: &mut Vec<M>,
    felt: &mut Vec<Haptic>,
    pressed: &mut Pressed,
) {
    let Some(handlers) = node.handlers.get() else {
        return;
    };
    let telling = told.len();
    let near = f32::hypot(press.at.0 - press.from.0, press.at.1 - press.from.1) <= NEAR;
    told.extend(handlers.tap.as_ref().filter(|_| near).cloned());
    let ran = fire_gesture_action(node, frame, press, handlers, told);
    if handlers.opens_popover {
        pressed.opened.push(press.target);
    }
    if let Some(page) = handlers.switch_page {
        pressed.switches.push((press.target, page));
    }
    if handlers.toggle_reveal {
        pressed.toggles_reveal.push(press.target);
    }
    if handlers.toggle_expand {
        pressed.toggles_expand.push(press.target);
    }
    if told.len() > telling || ran {
        felt.extend(handlers.feel);
        if !handlers.keeps_popover {
            pressed.picked = true;
            picked_within(root, node, told);
        }
    }
}

fn fire_gesture_action<M: Clone>(
    node: &Node<M>,
    frame: Frame,
    press: &Press,
    handlers: &crate::view::Handlers<M>,
    told: &mut Vec<M>,
) -> bool {
    let by_finger = handlers
        .finger_press
        .as_ref()
        .filter(|_| matches!(press.by, Finger::Touch(_)));
    let with_keys = handlers.press_with.as_ref().filter(|_| by_finger.is_none());
    let run = handlers.run.as_deref();
    let dragged_selection = matches!(&node.shown, crate::tree::Shown::Label(text) if text.label.selectable && text.selected_range().is_some());
    if !dragged_selection && let Some(link) = link_under(node, frame, press.at) {
        if let Some(pressed) = &handlers.link {
            told.push(pressed(link));
            return false;
        }
        if let Some(pressed) = run.and_then(|r| r.link.as_ref()) {
            pressed(link);
            return true;
        }
    }
    if let Some(pressed) = with_keys {
        told.push(pressed(press.keys));
        return false;
    }
    if let Some(pressed) = by_finger.or(handlers.press.as_ref()) {
        told.push(pressed.clone());
        return false;
    }
    if let Some(pressed) = run.and_then(|r| r.press.as_ref()) {
        pressed();
        return true;
    }
    false
}

pub(crate) fn picked_within<M: Clone>(node: &Node<M>, target: &Node<M>, told: &mut Vec<M>) -> bool {
    let holds = std::ptr::eq(node, target)
        || node
            .children
            .iter()
            .any(|child| picked_within(child, target, told));
    if holds && let Some(handlers) = node.handlers.get() {
        told.extend(handlers.picked.clone());
        if let Some(picked) = handlers.run.as_deref().and_then(|r| r.picked.as_ref()) {
            picked();
        }
    }
    holds
}

fn pointed<M>(node: &mut Node<M>, parent: Frame, pointer: Option<(f32, f32)>, told: &mut Vec<M>) {
    let mut path = None;
    pointed_with(node, parent, pointer, &mut path, told);
}

fn pointed_with<M>(
    node: &mut Node<M>,
    parent: Frame,
    pointer: Option<(f32, f32)>,
    path: &mut Option<Vec<usize>>,
    told: &mut Vec<M>,
) {
    if !node.holds.pointer_hover {
        return;
    }
    let resolved = pointer.map(|at| {
        path.get_or_insert_with(|| hit::pointer_taker_path(node, at))
            .as_slice()
    });
    pointed_in(node, parent, pointer, resolved, told);
}

fn pointed_in<M>(
    node: &mut Node<M>,
    parent: Frame,
    pointer: Option<(f32, f32)>,
    path: Option<&[usize]>,
    told: &mut Vec<M>,
) {
    if !node.holds.pointer_hover {
        return;
    }
    let frame = parent.of(node);
    let pointer = pointer.filter(|_| !node.handlers.insensitive() && !node.handlers.inert());
    let over = pointer.is_some_and(|at| frame.covers(node, at));
    if let Some(handlers) = node.handlers.get() {
        if let Some(follows) = &handlers.pointer {
            match pointer.filter(|_| over) {
                Some(at) => told.push(follows(Some(at))),
                None if node.touched.hovered => told.push(follows(None)),
                None => {}
            }
        }
        if let Some(hover) = &handlers.hover
            && over != node.hover_told
        {
            node.hover_told = over;
            told.push(hover(over));
        }
    }
    let pointer_inside = pointer.filter(|&at| frame.may_hold(node, at));
    let taken = pointer_inside.and_then(|_| path.and_then(|p| p.first().copied()));
    let rest = path.and_then(|p| p.get(1..));
    for at in 0..node.children.len() {
        if !node.shown.shows(&node.children[at]) {
            continue;
        }
        let child_frame = frame.within_child(node, at);
        let child_pointer =
            pointer_inside.filter(|_| taken.is_none_or(|over| !hit::drawn_under(node, at, over)));
        let child_path = if taken == Some(at) { rest } else { None };
        pointed_in(
            &mut node.children[at],
            child_frame,
            child_pointer,
            child_path,
            told,
        );
    }
}

fn left_tooltips<M>(
    node: &mut Node<M>,
    parent: Frame,
    pointer: Option<(f32, f32)>,
) -> (bool, bool) {
    if !node.holds.tooltip {
        return (false, false);
    }
    let frame = parent.of(node);
    let mut showed = false;
    if node.handlers.get().is_some_and(|h| h.tooltip.is_some())
        && !pointer.is_some_and(|at| frame.covers(node, at))
    {
        showed = node.tooltip.take().is_some();
        node.rest = None;
    }
    let mut rests = node.rest.is_some() || node.tooltip.is_some();
    for at in 0..node.children.len() {
        let child_frame = frame.within_child(node, at);
        let (child_showed, child_rests) =
            left_tooltips(&mut node.children[at], child_frame, pointer);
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
    path: Option<&[usize]>,
    rests: &mut bool,
) -> Option<Instant> {
    if !node.holds.tooltip {
        return None;
    }
    let owned;
    let resolved = if let Some(path) = path {
        path
    } else {
        owned = hit::pointer_taker_path(node, resting.at);
        &owned
    };
    rested_in(node, parent, resting, Some(resolved), rests)
}

fn rested_in<M>(
    node: &mut Node<M>,
    parent: Frame,
    resting: &Resting,
    path: Option<&[usize]>,
    rests: &mut bool,
) -> Option<Instant> {
    if !node.holds.tooltip {
        return None;
    }
    let frame = parent.of(node);
    if !frame.may_hold(node, resting.at) {
        return None;
    }
    let mut due = None;
    if node.handlers.get().is_some_and(|h| h.tooltip.is_some()) && frame.covers(node, resting.at) {
        if resting.pressed {
            node.rest = Some(Rest::Pressed);
        } else if node.rest.is_none() {
            node.rest = Some(Rest::Since(resting.since));
            due = Some((resting.since + TOOLTIP_WAIT).max(resting.now));
        }
        *rests = true;
    }
    let taken = path.and_then(|p| p.first().copied());
    let rest = path.and_then(|p| p.get(1..));
    let mut next = due;
    for at in 0..node.children.len() {
        if taken.is_some_and(|over| hit::drawn_under(node, at, over)) {
            continue;
        }
        let child_frame = frame.within_child(node, at);
        let child_path = if taken == Some(at) { rest } else { None };
        next = next
            .into_iter()
            .chain(rested_in(
                &mut node.children[at],
                child_frame,
                resting,
                child_path,
                rests,
            ))
            .min();
    }
    next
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
    taking: Option<(NodeId, (f32, f32))>,
) -> bool {
    let path = pointer.map(|at| hit::pointer_taker_path(node, at));
    mark_in(
        node,
        parent,
        pointer,
        path.as_deref(),
        presses,
        held,
        taking,
    )
    .0
}

fn mark_in<M>(
    node: &mut Node<M>,
    parent: Frame,
    pointer: Option<(f32, f32)>,
    path: Option<&[usize]>,
    presses: &[Press],
    held: bool,
    taking: Option<(NodeId, (f32, f32))>,
) -> (bool, bool) {
    let frame = parent.of(node);
    let was = node.touched;
    node.touched.hovered = pointer.is_some_and(|at| frame.covers(node, at));
    node.touched.taking = taking.is_some_and(|(id, _)| id_of(node) == Some(id));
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
        || presses.iter().any(|press| frame.may_hold(node, press.at))
        || taking.is_some_and(|(_, at)| frame.may_hold(node, at));
    let mut within = false;
    let mut dirty = node.touched != was;
    if reached || node.touched_within || (node.touched.held && node.holds.held_scaled) {
        // A view taking the pointer hides it from those drawn under it, as
        // a dialog's shade does from the window.
        let taken = pointer.and_then(|_| path.and_then(|p| p.first().copied()));
        let rest = path.and_then(|p| p.get(1..));
        let held = node.touched.held;
        for at in 0..node.children.len() {
            let child_frame = frame.within_child(node, at);
            let child_pointer =
                pointer.filter(|_| taken.is_none_or(|over| !hit::drawn_under(node, at, over)));
            let child_path = if taken == Some(at) { rest } else { None };
            let (child_within, child_dirty) = mark_in(
                &mut node.children[at],
                child_frame,
                child_pointer,
                child_path,
                presses,
                held,
                taking,
            );
            within |= child_within;
            dirty |= child_dirty;
        }
    }
    if dirty {
        node.sent.subtree_clean = false;
    }
    node.touched_within = within;
    (
        node.touched.hovered
            || node.touched.pressed
            || node.touched.held
            || node.touched.taking
            || within,
        dirty,
    )
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use meridian_motion::SPRING_LOADING;

    use super::{BAR_REST, Fingers, LONG_PRESS, TOOLTIP_WAIT};
    use crate::view::Modifiers;
    use crate::{
        WidgetAccess, WidgetInput, WidgetLayout, WidgetLook, WidgetMotion,
        draw::drawn,
        seat::Input,
        tree::Node,
        tree::Shown,
        view::{
            Align, Axis, Band, Carry, Cursor, CursorHandle, Drag, DragData, DragPhase, DropAction,
            DropPhase, Fellow, Finger, Insets, Phase, Pinch, Placed, PointerButton, PointerEvent,
            ScrollDelta, ScrollSource, Touch, View, carousel, empty, label, lazy_grid, row, scroll,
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
        Pulled,
        Banded(Band),
        Zoomed(f32),
        Carried(DropAction),
        CarriedOver(Placed),
        Menu(f32, f32),
        FingerMenu(f32, f32),
        Hovered(bool),
        DoubleClicked,
        Pinched(Pinch),
        Scrolled(ScrollDelta),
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
                crate::view::DropData::Files(_) | crate::view::DropData::Internal(_) => None,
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

    #[test]
    fn a_band_drawn_from_between_a_grid_s_cells_tells_the_cells_it_covers() {
        let mut surface = Surface::new(
            scroll(
                Axis::Down,
                lazy_grid(4, 8, (40.0, 40.0), |at| {
                    empty().on_press(Told::Pressed(u8::try_from(at).unwrap_or(u8::MAX)))
                })
                .spacing(10.0)
                .on_band(Told::Banded)
                .margin(Insets::all(10.0)),
            )
            .into(),
        );
        let pointer = |x, y| Input::Moved {
            by: Finger::Pointer,
            x,
            y,
        };
        let up = Input::Up {
            by: Finger::Pointer,
        };
        let banded = |cells: &[usize], ended| {
            Told::Banded(Band {
                cells: cells.to_vec(),
                keys: Modifiers::default(),
                ended,
            })
        };
        let band = |surface: &Surface| match &surface.root.children[0].shown {
            Shown::LazyGrid(lazy) => lazy.band,
            _ => unreachable!("a lazy grid"),
        };
        surface.take(&down_pointer(55.0, 55.0));
        assert_eq!(
            surface.take(&pointer(130.0, 70.0)),
            [banded(&[5, 6], false)]
        );
        assert!(band(&surface).is_some(), "drawn while held");
        assert_eq!(surface.take(&pointer(131.0, 71.0)), [], "the same cells");
        assert_eq!(
            surface.take(&pointer(180.0, 70.0)),
            [banded(&[5, 6, 7], false)]
        );
        assert_eq!(surface.take(&up), [banded(&[5, 6, 7], true)]);
        assert!(band(&surface).is_none());

        surface.take(&down_pointer(55.0, 55.0));
        assert_eq!(surface.take(&up), [banded(&[], true)], "a press on none");

        surface.take(&down_pointer(5.0, 5.0));
        assert_eq!(
            surface.take(&pointer(70.0, 70.0)),
            [banded(&[0, 1, 4, 5], false)],
            "from the scroll view around it"
        );
        surface.take(&up);

        surface.take(&down_pointer(20.0, 20.0));
        surface.take(&pointer(130.0, 70.0));
        assert!(
            !surface
                .take(&up)
                .iter()
                .any(|told| matches!(told, Told::Banded(_))),
            "a cell is pressed, not banded over"
        );
    }

    #[test]
    fn a_grid_under_a_solid_shade_draws_no_band() {
        let grid = scroll(
            Axis::Down,
            lazy_grid(4, 8, (40.0, 40.0), |at| {
                empty().on_press(Told::Pressed(u8::try_from(at).unwrap_or(u8::MAX)))
            })
            .spacing(10.0)
            .on_band(Told::Banded)
            .margin(Insets::all(10.0)),
        );
        let mut surface =
            Surface::new(crate::overlay![grid, empty().expand().input_region()].into());
        let pointer = |x, y| Input::Moved {
            by: Finger::Pointer,
            x,
            y,
        };
        surface.take(&down_pointer(55.0, 55.0));
        let mut told = surface.take(&pointer(130.0, 70.0));
        told.extend(surface.take(&Input::Up {
            by: Finger::Pointer,
        }));
        assert_eq!(told, [], "nothing banded under the shade");
    }

    #[test]
    fn a_table_tells_the_keys_a_row_was_pressed_with_and_the_rows_a_band_covers() {
        let table = crate::table([crate::TableColumn::new("Name")], 1, |_, _| empty())
            .on_press(|at, keys| {
                Told::Pressed(u8::try_from(at).unwrap_or(u8::MAX) + u8::from(keys.control))
            })
            .each_row(|_, row| row.on_touch_press(Told::Held))
            .on_band(Told::Banded);
        let mut surface = Surface::new(table.into());
        let control = Modifiers {
            control: true,
            ..Modifiers::default()
        };
        surface.take(&Input::Down {
            by: Finger::Pointer,
            x: 100.0,
            y: 50.0,
            keys: control,
        });
        let up = Input::Up {
            by: Finger::Pointer,
        };
        assert_eq!(surface.take(&up), [Told::Pressed(1)]);

        surface.take(&down(100.0, 50.0));
        assert_eq!(surface.take(&UP), [Told::Held], "as each row has it");

        surface.take(&down_pointer(100.0, 90.0));
        assert_eq!(
            surface.take(&Input::Moved {
                by: Finger::Pointer,
                x: 120.0,
                y: 60.0,
            }),
            [Told::Banded(Band {
                cells: vec![0],
                keys: Modifiers::default(),
                ended: false,
            })],
            "from under the rows"
        );
    }

    #[test]
    fn a_table_s_rows_are_as_tall_as_it_is_told_and_never_shorter_than_its_header() {
        let pressed_at = |height: f32, y: f32| {
            let table = crate::table([crate::TableColumn::new("Name")], 3, |_, _| empty())
                .on_press(|at, _| Told::Pressed(u8::try_from(at).unwrap_or(u8::MAX)))
                .row_height(height);
            let mut surface = Surface::new(table.into());
            surface.take(&down_pointer(100.0, y));
            surface.take(&Input::Up {
                by: Finger::Pointer,
            })
        };
        assert_eq!(pressed_at(40.0, 76.0), [Told::Pressed(0)]);
        assert_eq!(pressed_at(40.0, 80.0), [Told::Pressed(1)]);
        assert_eq!(pressed_at(10.0, 76.0), [Told::Pressed(1)], "36 tall");
    }

    #[test]
    fn a_band_at_the_edge_of_its_scroll_view_scrolls_it_on() {
        let mut surface = Surface::new(
            scroll(
                Axis::Down,
                lazy_grid(4, 40, (40.0, 40.0), |_| empty())
                    .spacing(10.0)
                    .on_band(Told::Banded),
            )
            .into(),
        );
        let pointer = |x, y| Input::Moved {
            by: Finger::Pointer,
            x,
            y,
        };
        let last_band = |told: Vec<Told>| {
            told.into_iter().rev().find_map(|told| match told {
                Told::Banded(band) => Some(band.cells),
                _ => None,
            })
        };
        surface.take(&down_pointer(45.0, 45.0));
        assert_eq!(
            last_band(surface.take(&pointer(60.0, 99.0))),
            Some(vec![5]),
            "in sight, only the second row"
        );
        surface.tick();
        let told = surface.wait(std::time::Duration::from_millis(500));
        let (scrolled, _) = offset(&surface);
        // 29 into the edge's 30, at 15 a second each, for half a second.
        assert!((scrolled - 217.5).abs() < 1.0, "{scrolled}");
        assert_eq!(last_band(told), Some(vec![5, 9, 13, 17, 21, 25]));
        surface.take(&pointer(60.0, 50.0));
        surface.tick();
        surface.wait(std::time::Duration::from_millis(500));
        assert!(
            (offset(&surface).0 - 217.5).abs() < 1.0,
            "away from the edge"
        );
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
        let gliding = |glide: crate::tree::Glide| {
            !matches!(glide.curve, meridian_canvas::Curve::Follow { .. })
        };
        match &surface.root.shown {
            Shown::Scroll(scrolled) => (scrolled.offset, scrolled.glide.is_some_and(gliding)),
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
    fn a_finger_moves_a_level_by_as_far_as_it_goes_and_the_pointer_sets_it_where_it_is() {
        let level = crate::controls::level_slider(
            (empty(), String::new()),
            None,
            (0.2, 1.0),
            40.0,
            |value, held| Told::Turned(value, f32::from(u8::from(held))),
        )
        .min_size(200.0, 0.0);
        let mut surface = Surface::new(crate::row![level].into());
        let set = |told: Vec<Told>| match told[..] {
            [Told::Turned(value, held)] => ((value * 100.0).round() / 100.0, held > 0.5),
            _ => panic!("{told:?}"),
        };
        assert_eq!(set(surface.take(&down(160.0, 20.0))), (0.2, true));
        assert_eq!(set(surface.take(&moved(180.0, 25.0))), (0.3, true));
        assert_eq!(set(surface.take(&moved(-400.0, 25.0))), (0.0, true));
        assert_eq!(set(surface.take(&moved(140.0, 25.0))), (0.1, true));
        assert_eq!(set(surface.take(&UP)), (0.1, false));
        let pointer = Input::Down {
            by: Finger::Pointer,
            x: 160.0,
            y: 20.0,
            keys: Modifiers::default(),
        };
        assert_eq!(set(surface.take(&pointer)), (0.8, true));
    }

    #[test]
    fn what_a_shade_covers_is_not_marked_under_the_pointer() {
        let page = |shaded: bool| {
            let button = empty::<Told>()
                .min_size(50.0, 50.0)
                .on_press(Told::Pressed(1));
            let shade = shaded.then(|| empty().expand().input_region());
            crate::overlay![button, ..shade]
                .min_size(100.0, 100.0)
                .into()
        };
        for shaded in [false, true] {
            let mut surface = Surface::new(page(shaded));
            surface.take(&pointer_to(20.0, 20.0));
            surface.fingers.mark(&mut surface.root);
            assert_eq!(
                surface.root.children[0].touched.hovered, !shaded,
                "shaded: {shaded}"
            );
        }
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
            keys: Modifiers::default(),
            source: ScrollSource::Wheel,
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
            keys: Modifiers::default(),
            source: ScrollSource::Wheel,
        });
        let first = &surface.root.children[0].children[0];
        assert_eq!(first.rest, None);
        // The next is at rest under it from there, its tooltip not at once.
        let second = &surface.root.children[0].children[1];
        assert!(matches!(second.rest, Some(crate::tree::Rest::Since(_))));
    }

    #[test]
    fn removing_tooltip_clears_rest_and_shown_tooltip_before_pointer_leaves() {
        let view = |tipped: bool| -> View<Told> {
            let first = empty().min_size(100.0, 100.0);
            let first = if tipped { first.tooltip("tile") } else { first };
            crate::row![first, empty().min_size(100.0, 100.0)].into()
        };
        let mut surface = Surface::new(view(true));
        surface.take(&Input::Moved {
            by: Finger::Pointer,
            x: 50.0,
            y: 50.0,
        });
        surface.wait(TOOLTIP_WAIT);
        surface.root.children[0].tooltip =
            Some(crate::tree::Popover::tooltip(label("tile").into()));
        surface.root.sum();
        assert_eq!(surface.root.children[0].rest, Some(crate::tree::Rest::Long));
        assert!(surface.root.children[0].sent.drawn_from.is_some());
        assert!(surface.root.children[0].sent.subtree_clean);

        surface.root.update(view(false), &mut Vec::new());
        surface.take(&Input::Moved {
            by: Finger::Pointer,
            x: 150.0,
            y: 50.0,
        });
        surface.take(&Input::Left);

        let first = &surface.root.children[0];
        assert_eq!(first.rest, None, "removing a tooltip must clear rest state");
        assert!(
            first.tooltip.is_none(),
            "removing a tooltip must clear an active tooltip popover"
        );
        assert!(
            first.sent.drawn_from.is_none(),
            "clearing a shown tooltip must invalidate draw cache"
        );
        assert!(
            !first.sent.subtree_clean,
            "clearing a shown tooltip must mark subtree dirty"
        );
        assert!(!super::resting_in(&surface.root));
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
        let mut surface = Surface::new(
            crate::overlay![
                empty().min_size(100.0, 100.0).on_press(Told::Pressed(1)),
                empty()
                    .min_size(100.0, 100.0)
                    .on_press(Told::Pressed(2))
                    .inert(),
            ]
            .into(),
        );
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
        let mut surface = Surface::new(
            crate::overlay![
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
            ]
            .into(),
        );
        surface.take(&down(10.0, 10.0));
        assert_eq!(surface.take(&UP), [Told::Pressed(2)], "what is in it");
        surface.take(&down(50.0, 50.0));
        assert_eq!(surface.take(&UP), [], "what is under it");
        surface.take(&down(150.0, 50.0));
        assert_eq!(surface.take(&UP), [Told::Pressed(1)], "beside it");
    }

    #[test]
    fn a_spilling_solid_sibling_does_not_block_presses_outside_its_bounds() {
        let mut surface = Surface::new(
            crate::row![
                empty().min_size(40.0, 34.0).on_press(Told::Pressed(1)),
                empty()
                    .min_size(20.0, 34.0)
                    .on_press(Told::Pressed(2))
                    .input_overflow()
                    .input_region(),
            ]
            .spacing(8.0)
            .align(Align::Start, Align::Start)
            .into(),
        );
        surface.take(&down(20.0, 17.0));
        assert_eq!(
            surface.take(&UP),
            [Told::Pressed(1)],
            "sibling before spilling solid view must stay pressable"
        );
        surface.take(&down(58.0, 17.0));
        assert_eq!(
            surface.take(&UP),
            [Told::Pressed(2)],
            "spilling solid view itself still takes presses"
        );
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
            .on_press(Told::Pressed(1))
            .into(),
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
            keys: Modifiers::default(),
            source: ScrollSource::Wheel,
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
    fn the_wheel_with_shift_held_scrolls_what_scrolls_across() {
        let column = || scroll(Axis::Down, empty().min_size(100.0, 400.0)).min_size(100.0, 0.0);
        let mut surface =
            Surface::new(scroll(Axis::Across, crate::row![column(), column(), column()]).into());
        surface.take(&Input::Moved {
            by: Finger::Pointer,
            x: 50.0,
            y: 50.0,
        });
        let wheel = |shift| Input::Scroll {
            dx: 0.0,
            dy: 1.0,
            notches: true,
            keys: Modifiers {
                shift,
                ..Modifiers::default()
            },
            source: ScrollSource::Wheel,
        };
        let offset = |node: &Node<Told>| match &node.shown {
            crate::tree::Shown::Scroll(scrolled) => scrolled.offset,
            _ => unreachable!("a scroll view"),
        };
        let offsets = |surface: &Surface| {
            let strip = &surface.root;
            (offset(strip), offset(&strip.children[0].children[0]))
        };
        surface.take(&wheel(false));
        let (across, down) = offsets(&surface);
        assert!(across == 0.0 && down > 0.0, "{across} {down}");
        surface.take(&wheel(true));
        let (across, moved) = offsets(&surface);
        assert!(
            across > 0.0 && (moved - down).abs() < f32::EPSILON,
            "{across} {moved}"
        );
    }

    #[test]
    fn the_wheel_with_ctrl_held_zooms_a_view_taking_it_in_place_of_scrolling() {
        let mut surface = Surface::new(
            scroll(Axis::Down, empty().min_size(100.0, 400.0))
                .on_zoom(Told::Zoomed)
                .into(),
        );
        surface.take(&Input::Moved {
            by: Finger::Pointer,
            x: 50.0,
            y: 50.0,
        });
        let wheel = |dy, control| Input::Scroll {
            dx: 0.0,
            dy,
            notches: true,
            keys: Modifiers {
                control,
                ..Modifiers::default()
            },
            source: ScrollSource::Wheel,
        };
        let offset = |surface: &Surface| match &surface.root.shown {
            crate::tree::Shown::Scroll(scrolled) => scrolled.offset,
            _ => unreachable!("a scroll view"),
        };
        assert_eq!(surface.take(&wheel(-1.0, true)), [Told::Zoomed(1.0)]);
        assert_eq!(surface.take(&wheel(2.0, true)), [Told::Zoomed(-2.0)]);
        assert!(offset(&surface) < 1.0, "not scrolled");
        assert_eq!(surface.take(&wheel(1.0, false)), []);
        assert!(offset(&surface) > 0.0, "scrolled without Ctrl");
    }

    #[test]
    fn a_view_drawn_scaled_is_pressed_where_it_is_drawn_and_touched_in_its_own_size() {
        let mut surface = Surface::new(
            crate::overlay![
                empty().on_press(Told::Pressed(1)),
                empty()
                    .min_size(100.0, 100.0)
                    .align(Align::End, Align::Start)
                    .scale(0.5)
                    .on_touch(|touch| Some(Told::Touched(touch))),
            ]
            .into(),
        );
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
                from_x: 90.0,
                from_y: 90.0,
                width: 100.0,
                height: 100.0,
                set_from: None,
                modifiers: Modifiers::default(),
                clicks: 1,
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
    fn a_list_pulled_down_past_its_top_tells_so_once_a_drag() {
        let rows = lazy_grid(1, 100, (200.0, 20.0), |_| empty());
        let list = scroll(Axis::Down, rows).on_pulled(40.0, Told::Pulled);
        let mut surface = Surface::new(list.into());
        let pull = |surface: &mut Surface, to: f32| surface.take(&moved(50.0, to));
        surface.take(&down(50.0, 20.0));
        // The drag takes the list here, and goes on 30 past its top.
        assert_eq!(pull(&mut surface, 50.0), []);
        assert_eq!(pull(&mut surface, 80.0), []);
        assert_eq!(pull(&mut surface, 100.0), [Told::Pulled]);
        assert_eq!(pull(&mut surface, 120.0), []);
        assert_eq!(offset(&surface), (0.0, false));
        surface.take(&UP);
        surface.take(&down(50.0, 20.0));
        pull(&mut surface, 50.0);
        assert_eq!(pull(&mut surface, 100.0), [Told::Pulled]);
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
            .absorbs_presses()
            .into(),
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
    fn a_view_taking_a_drag_says_the_action_it_would_have_and_hears_the_one_chosen() {
        let taking = || {
            empty()
                .min_size(100.0, 100.0)
                .on_drop(|carry| Some(Told::Carried(carry.action)))
        };
        let mut surface =
            Surface::new(crate::row![taking().drop_action(DropAction::Ask), taking()].into());
        let mut carry = |x: f32, action: DropAction| {
            let mut told = Vec::new();
            let over = Carry {
                carried: DragData::Files,
                phase: DropPhase::Over,
                action,
                x,
                y: 50.0,
            };
            let taken = surface
                .fingers
                .carried(&surface.root, &over, surface.now, &mut told);
            (taken.taken.then_some(taken.prefers), told)
        };
        assert_eq!(
            carry(20.0, DropAction::Move),
            (
                Some(Some(DropAction::Ask)),
                vec![Told::Carried(DropAction::Move)]
            )
        );
        let (taken, told) = carry(150.0, DropAction::Copy);
        assert_eq!(taken, Some(None), "one that says nothing");
        assert!(told.contains(&Told::Carried(DropAction::Copy)), "{told:?}");
    }

    #[test]
    fn the_view_taking_a_drag_is_marked_while_what_it_carries_is_over_it() {
        let mut surface = Surface::new(
            crate::row![
                empty().min_size(100.0, 100.0).on_drop(|_| Some(Told::Held)),
                empty().min_size(100.0, 100.0).on_drop(|_| None),
            ]
            .into(),
        );
        let mut carry = |x: f32, phase: DropPhase| {
            let over = Carry {
                carried: DragData::Files,
                phase,
                action: DropAction::Copy,
                x,
                y: 50.0,
            };
            surface
                .fingers
                .carried(&surface.root, &over, surface.now, &mut Vec::new());
            surface.fingers.mark(&mut surface.root);
            (surface.root.children.iter())
                .map(|child| child.touched.taking)
                .collect::<Vec<_>>()
        };
        assert_eq!(carry(20.0, DropPhase::Over), [true, false]);
        assert_eq!(
            carry(150.0, DropPhase::Over),
            [false, false],
            "one not taking it"
        );
        assert_eq!(carry(20.0, DropPhase::Over), [true, false]);
        assert_eq!(carry(20.0, DropPhase::Left), [false, false]);
    }

    #[test]
    fn a_drag_off_a_cell_of_a_lazy_grid_is_told_the_other_cells_selected() {
        let cells = lazy_grid(4, 4, (50.0, 50.0), |at| {
            empty()
                .min_size(50.0, 50.0)
                .selected(at != 2)
                .draggable("carried", |_| empty())
        });
        let mut surface = Surface::new(scroll(Axis::Down, cells).into());
        let pointer = |x| Input::Moved {
            by: Finger::Pointer,
            x,
            y: 20.0,
        };
        surface.take(&Input::Down {
            by: Finger::Pointer,
            x: 60.0,
            y: 20.0,
            keys: Modifiers::default(),
        });
        let mut lifts = Vec::new();
        surface.fingers.take(
            &mut surface.root,
            &pointer(100.0),
            surface.now,
            surface.now,
            &mut Vec::new(),
            &mut lifts,
        );
        let lifting = &lifts[0].lifting;
        assert_eq!(lifting.cell, Some(1));
        assert_eq!(
            lifting.fellows,
            [
                Fellow {
                    cell: 0,
                    x: -50.0,
                    y: 0.0
                },
                Fellow {
                    cell: 3,
                    x: 100.0,
                    y: 0.0
                },
            ]
        );
    }

    #[test]
    fn a_view_taking_a_drag_hears_where_it_is_on_its_surface() {
        let taking = || {
            empty()
                .min_size(80.0, 100.0)
                .on_drop(|carry| Some(Told::CarriedOver(carry.place)))
        };
        let mut surface = Surface::new(crate::row![taking(), taking()].spacing(20.0).into());
        let over = Carry {
            carried: DragData::Files,
            phase: DropPhase::Over,
            action: DropAction::Copy,
            x: 150.0,
            y: 50.0,
        };
        let mut told = Vec::new();
        surface
            .fingers
            .carried(&surface.root, &over, surface.now, &mut told);
        let place = Placed {
            x: 100.0,
            y: 0.0,
            width: 80.0,
            height: 100.0,
        };
        assert_eq!(told, [Told::CarriedOver(place)]);
    }

    #[test]
    fn what_a_drag_carries_near_an_end_of_a_scroll_view_scrolls_it_on() {
        let strip = (0..10u8).map(|at| {
            empty()
                .min_size(100.0, 100.0)
                .on_drop(move |carry| (carry.phase == DropPhase::Over).then_some(Told::Pressed(at)))
        });
        let mut surface = Surface::new(scroll(Axis::Across, crate::row(strip)).into());
        let carry = |surface: &mut Surface, x: f32| {
            let mut told = Vec::new();
            let over = Carry {
                carried: DragData::Files,
                phase: DropPhase::Over,
                action: crate::DropAction::Copy,
                x,
                y: 50.0,
            };
            surface
                .fingers
                .carried(&surface.root, &over, surface.now, &mut told);
        };
        carry(&mut surface, 5.0);
        assert_eq!(surface.tick().1, None, "nothing before its start");
        carry(&mut surface, 190.0);
        surface.tick();
        let told = surface.wait(std::time::Duration::from_millis(500));
        // 20 into the edge's 30, at 15 a second each, for half a second.
        let (scrolled, _) = offset(&surface);
        assert!((scrolled - 150.0).abs() < 1.0, "{scrolled}");
        assert_eq!(
            told.last(),
            Some(&Told::Pressed(3)),
            "told the view now under it"
        );
        carry(&mut surface, 100.0);
        surface.tick();
        surface.wait(std::time::Duration::from_millis(500));
        assert!(
            (offset(&surface).0 - 150.0).abs() < 1.0,
            "away from the edge"
        );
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
            let over = Carry {
                carried: DragData::Files,
                phase: DropPhase::Over,
                action: crate::DropAction::Copy,
                x,
                y: 50.0,
            };
            let taken = surface
                .fingers
                .carried(&surface.root, &over, surface.now, &mut told);
            assert!(!taken.taken && told.is_empty(), "it takes nothing");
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
            keys: Modifiers::default(),
            source: ScrollSource::Wheel,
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
            keys: Modifiers::default(),
            source: ScrollSource::Wheel,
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
            .on_press(Told::Pressed(1))
            .into(),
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
            crate::overlay![empty().on_press(Told::Pressed(1))]
                .on_long_press(Told::Held)
                .into(),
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
    fn a_finger_held_long_opens_the_menu_the_secondary_button_opens_there() {
        let menu = || {
            empty()
                .on_press(Told::Pressed(1))
                .on_secondary_press(Told::Menu)
        };
        let mut surface = Surface::new(menu());
        surface.take(&down(10.0, 12.0));
        assert_eq!(surface.wait(LONG_PRESS), [Told::Menu(10.0, 12.0)]);
        assert_eq!(surface.take(&UP), [], "the menu opened in place of a press");
        let by = Finger::Pointer;
        surface.take(&Input::Down {
            by,
            x: 10.0,
            y: 12.0,
            keys: Modifiers::default(),
        });
        assert_eq!(surface.wait(LONG_PRESS), [], "the pointer has its button");
        assert_eq!(surface.take(&Input::Up { by }), [Told::Pressed(1)]);
    }

    #[test]
    fn a_finger_held_long_opens_a_finger_s_own_menu_unless_the_view_holds_it_long() {
        let mut surface = Surface::new(
            empty()
                .on_press(Told::Pressed(1))
                .on_secondary_press(Told::Menu)
                .on_finger_menu(Told::FingerMenu),
        );
        surface.take(&down(10.0, 12.0));
        assert_eq!(surface.wait(LONG_PRESS), [Told::FingerMenu(10.0, 12.0)]);
        surface.take(&UP);
        let mut surface = Surface::new(
            empty()
                .on_press(Told::Pressed(1))
                .on_secondary_press(Told::Menu)
                .on_touch_long_press(Told::Held),
        );
        surface.take(&down(10.0, 12.0));
        assert_eq!(surface.wait(LONG_PRESS), [Told::Held]);
    }

    #[test]
    fn a_touchpad_pinch_zooms_by_a_step_each_quarter_farther_or_nearer() {
        let mut surface = Surface::new(empty().on_zoom(Told::Zoomed));
        surface.take(&Input::Moved {
            by: Finger::Pointer,
            x: 10.0,
            y: 10.0,
        });
        assert_eq!(surface.take(&Input::Pinched { scale: 1.2 }), []);
        assert_eq!(
            surface.take(&Input::Pinched { scale: 1.3 }),
            [Told::Zoomed(1.0)]
        );
        assert_eq!(
            surface.take(&Input::Pinched { scale: 2.0 }),
            [Told::Zoomed(2.0)]
        );
        assert_eq!(
            surface.take(&Input::Pinched { scale: 1.0 }),
            [Told::Zoomed(-3.0)]
        );
        surface.take(&Input::PinchEnded);
        assert_eq!(
            surface.take(&Input::Pinched { scale: 0.7 }),
            [Told::Zoomed(-1.0)]
        );
    }

    #[test]
    fn a_view_following_pinches_hears_a_touchpad_pinch_as_it_moves_and_ends() {
        let mut surface = Surface::new(
            empty()
                .on_zoom(Told::Zoomed)
                .on_pinch(Told::Pinched)
                .min_size(100.0, 100.0),
        );
        surface.take(&Input::Moved {
            by: Finger::Pointer,
            x: 10.0,
            y: 20.0,
        });
        let pinch = |phase, scale| {
            Told::Pinched(Pinch {
                phase,
                scale,
                x: 10.0,
                y: 20.0,
            })
        };
        assert_eq!(
            surface.take(&Input::Pinched { scale: 1.1 }),
            [pinch(Phase::Down, 1.1)],
            "no step of zoom"
        );
        assert_eq!(
            surface.take(&Input::Pinched { scale: 1.6 }),
            [pinch(Phase::Moved, 1.6)]
        );
        assert_eq!(surface.take(&Input::PinchEnded), [pinch(Phase::Up, 1.6)]);
        assert_eq!(
            surface.take(&Input::Pinched { scale: 0.9 }),
            [pinch(Phase::Down, 0.9)],
            "a new pinch"
        );
    }

    #[test]
    fn two_fingers_pinching_a_view_following_pinches_tell_their_middle() {
        let mut surface = Surface::new(
            empty()
                .on_press(Told::Pressed(1))
                .on_pinch(Told::Pinched)
                .min_size(200.0, 100.0),
        );
        let second = Finger::Touch(4);
        surface.take(&down(40.0, 50.0));
        surface.take(&Input::Down {
            by: second,
            x: 60.0,
            y: 50.0,
            keys: Modifiers::default(),
        });
        let moved = surface.take(&Input::Moved {
            by: second,
            x: 80.0,
            y: 50.0,
        });
        assert_eq!(
            moved,
            [Told::Pinched(Pinch {
                phase: Phase::Down,
                scale: 2.0,
                x: 60.0,
                y: 50.0,
            })]
        );
        assert_eq!(
            surface.take(&UP),
            [Told::Pinched(Pinch {
                phase: Phase::Up,
                scale: 2.0,
                x: 60.0,
                y: 50.0,
            })],
            "the pinch ends as a finger lifts, pressing nothing"
        );
    }

    #[test]
    fn a_view_taking_scrolls_hears_a_touchpad_by_pixels_and_keeps_ctrl_from_zooming() {
        let mut surface = Surface::new(
            empty()
                .on_zoom(Told::Zoomed)
                .on_wheel(Told::Turned)
                .on_scroll(Told::Scrolled)
                .min_size(100.0, 100.0),
        );
        surface.take(&Input::Moved {
            by: Finger::Pointer,
            x: 30.0,
            y: 40.0,
        });
        let control = Modifiers {
            control: true,
            ..Modifiers::default()
        };
        assert_eq!(
            surface.take(&Input::Scroll {
                dx: 2.5,
                dy: -4.0,
                notches: false,
                keys: Modifiers::default(),
                source: ScrollSource::Wheel,
            }),
            [Told::Scrolled(ScrollDelta {
                dx: 2.5,
                dy: -4.0,
                notches: false,
                keys: Modifiers::default(),
                x: 30.0,
                y: 40.0,
                source: ScrollSource::Wheel,
            })],
            "less than a notch"
        );
        assert_eq!(
            surface.take(&Input::Scroll {
                dx: 0.0,
                dy: 1.0,
                notches: true,
                keys: control,
                source: ScrollSource::Wheel,
            }),
            [Told::Scrolled(ScrollDelta {
                dx: 0.0,
                dy: 1.0,
                notches: true,
                keys: control,
                x: 30.0,
                y: 40.0,
                source: ScrollSource::Wheel,
            })]
        );
    }

    #[test]
    fn two_fingers_pinching_zoom_and_press_nothing() {
        let mut surface = Surface::new(
            empty()
                .on_press(Told::Pressed(1))
                .on_zoom(Told::Zoomed)
                .min_size(200.0, 100.0),
        );
        let second = Finger::Touch(4);
        surface.take(&down(40.0, 50.0));
        surface.take(&Input::Down {
            by: second,
            x: 60.0,
            y: 50.0,
            keys: Modifiers::default(),
        });
        assert_eq!(
            surface.take(&Input::Moved {
                by: second,
                x: 70.0,
                y: 50.0,
            }),
            [Told::Zoomed(1.0)],
            "half as far apart again"
        );
        assert_eq!(surface.take(&Input::Up { by: second }), []);
        assert_eq!(surface.take(&UP), [], "the first finger presses nothing");
        surface.take(&down(40.0, 50.0));
        assert_eq!(surface.take(&UP), [Told::Pressed(1)]);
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
    fn a_raised_cell_drawn_past_its_room_takes_presses_over_the_cell_below() {
        // Each cell twice as tall as its room, over the cell under it.
        let pressed_at = |raised: Option<usize>| {
            let grid = lazy_grid(2, 4, (40.0, 40.0), |at| {
                crate::column![
                    empty()
                        .min_size(40.0, 80.0)
                        .on_press(Told::Pressed(u8::try_from(at).unwrap_or(u8::MAX)))
                ]
                .visible_height(40.0)
                .input_overflow()
            })
            .raise(raised);
            let mut surface = Surface::new(grid.into());
            surface.take(&down_pointer(20.0, 60.0));
            surface.take(&Input::Up {
                by: Finger::Pointer,
            })
        };
        assert_eq!(
            pressed_at(None),
            [Told::Pressed(2)],
            "the later cell over it"
        );
        assert_eq!(pressed_at(Some(0)), [Told::Pressed(0)]);
    }

    #[test]
    fn a_view_dragged_far_enough_is_dragged_and_not_pressed() {
        let mut surface = Surface::new(empty().on_press(Told::Pressed(1)).on_drag(Told::Dragged));
        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        surface.take(&Input::Down {
            by: FINGER,
            x: 10.0,
            y: 10.0,
            keys: shift,
        });
        assert_eq!(surface.take(&moved(14.0, 10.0)), []);
        let drag = |phase, dx, dy| {
            Told::Dragged(Drag {
                finger: FINGER,
                phase,
                dx,
                dy,
                x: 10.0 + dx,
                y: 10.0 + dy,
                vx: 0.0,
                vy: 0.0,
                keys: shift,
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
        let mut surface = Surface::new(
            crate::overlay![
                crate::overlay![read].on_press(Told::Pressed(2)),
                empty()
                    .min_size(50.0, 50.0)
                    .align(Align::Start, Align::Start)
                    .on_press(Told::Pressed(1)),
            ]
            .into(),
        );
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
                from_x: 10.0,
                from_y: 20.0,
                width: 100.0,
                height: 100.0,
                set_from: None,
                modifiers: Modifiers::default(),
                clicks: 1,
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
            keys: Modifiers::default(),
            source: ScrollSource::Wheel,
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
            keys: Modifiers::default(),
            source: ScrollSource::Wheel,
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

    #[test]
    fn on_hover_fires_only_on_enter_and_leave_transitions() {
        let view = crate::row![
            empty().min_size(100.0, 100.0).on_hover(Told::Hovered),
            empty().min_size(100.0, 100.0),
        ]
        .into();
        let mut surface = Surface::new(view);
        let move_to = |x, y| Input::Moved {
            by: Finger::Pointer,
            x,
            y,
        };
        assert_eq!(surface.take(&move_to(10.0, 10.0)), [Told::Hovered(true)]);
        assert_eq!(surface.take(&move_to(25.0, 25.0)), []);
        assert_eq!(surface.take(&move_to(80.0, 80.0)), []);
        assert_eq!(surface.take(&move_to(150.0, 50.0)), [Told::Hovered(false)]);
        assert_eq!(surface.take(&move_to(160.0, 50.0)), []);
        assert_eq!(surface.take(&move_to(50.0, 50.0)), [Told::Hovered(true)]);
        assert_eq!(surface.take(&Input::Left), [Told::Hovered(false)]);
        assert_eq!(surface.take(&Input::Left), []);
    }

    #[test]
    fn on_double_click_respects_timing_and_distance_thresholds() {
        let view = empty()
            .min_size(200.0, 100.0)
            .on_double_click(Told::DoubleClicked);
        let mut surface = Surface::new(view);
        let click = |surface: &mut Surface, x: f32, y: f32| {
            surface.take(&Input::Down {
                by: Finger::Pointer,
                x,
                y,
                keys: Modifiers::default(),
            });
            surface.take(&Input::Up {
                by: Finger::Pointer,
            })
        };
        assert_eq!(click(&mut surface, 50.0, 50.0), []);
        surface.now += std::time::Duration::from_millis(150);
        assert_eq!(click(&mut surface, 52.0, 51.0), [Told::DoubleClicked]);

        // Third click starts a fresh pair.
        surface.now += std::time::Duration::from_millis(150);
        assert_eq!(click(&mut surface, 52.0, 51.0), []);
        // Too slow.
        surface.now += std::time::Duration::from_millis(500);
        assert_eq!(click(&mut surface, 52.0, 51.0), []);
        // Too far apart.
        surface.now += std::time::Duration::from_millis(100);
        assert_eq!(click(&mut surface, 120.0, 51.0), []);
    }

    #[test]
    fn context_menu_opens_on_secondary_click_and_touch_long_press() {
        let built = std::rc::Rc::new(std::cell::Cell::new(0_usize));
        let counter = std::rc::Rc::clone(&built);
        let view = empty().min_size(200.0, 100.0).context_menu(move || {
            counter.set(counter.get() + 1);
            crate::menu::menu([vec![crate::menu::MenuItem::new("Copy", Told::Pressed(1))]])
        });
        let mut surface = Surface::new(view);
        assert_eq!(built.get(), 0, "lazy builder does not run until opened");

        // Secondary hit reports a lazy context menu target.
        let hit = super::secondary(&surface.root, 40.0, 30.0);
        assert!(matches!(hit, Some(super::Secondary::Menu(_, (40.0, 30.0)))));
        assert_eq!(built.get(), 0);

        // Touch long press queues a context menu open.
        surface.take(&down(60.0, 40.0));
        surface.wait(LONG_PRESS);
        assert_eq!(surface.fingers.pressed.context_menus.len(), 1);
        let menu = surface.fingers.pressed.context_menus.remove(0);
        assert_eq!(menu.local, (60.0, 40.0));
        assert!(!menu.keyed);
        assert_eq!(menu.touch, Some(FINGER));
        assert!(surface.root.open_context_menu(menu, false));
        assert_eq!(built.get(), 1);
        assert!(surface.root.popover.is_some());
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "exercises hover, click, capture, scroll, and scroll-end in one sequence"
    )]
    fn direct_handlers_and_cursor_handle_consume_without_emitting_messages() {
        use std::sync::Arc;

        let cursor_handle = CursorHandle::new(Cursor::Text);
        let events = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let pointer_events = Arc::clone(&events);
        let scroll_events = Arc::clone(&events);
        let scroll_end_events = Arc::clone(&events);
        let cursor_for_move = cursor_handle.clone();

        let view: View<Told> = empty()
            .min_size(120.0, 80.0)
            .dynamic_cursor(cursor_handle.clone())
            .on_pointer_direct(move |ev| {
                if let PointerEvent::Motion { x, .. } = ev
                    && x > 60.0
                {
                    cursor_for_move.set(Cursor::RowResize);
                }
                pointer_events.lock().unwrap().push(format!("{ev:?}"));
                true
            })
            .on_scroll_direct(move |delta| {
                scroll_events
                    .lock()
                    .unwrap()
                    .push(format!("scroll:{:?}:{}", delta.source, delta.dy));
                true
            })
            .on_scroll_end_direct(move || {
                scroll_end_events
                    .lock()
                    .unwrap()
                    .push("scroll_end".to_owned());
            })
            .on_press(Told::Pressed(99))
            .on_secondary_press(|_, _| Told::Pressed(98));

        let mut surface = Surface::new(view);
        assert_eq!(surface.fingers.cursor(&surface.root), None);

        // Enter + Motion updates dynamic cursor without emitting messages.
        assert_eq!(
            surface.take(&Input::Moved {
                by: Finger::Pointer,
                x: 20.0,
                y: 20.0,
            }),
            []
        );
        assert_eq!(surface.fingers.cursor(&surface.root), Some(Cursor::Text));

        assert_eq!(
            surface.take(&Input::Moved {
                by: Finger::Pointer,
                x: 80.0,
                y: 20.0,
            }),
            []
        );
        assert_eq!(
            surface.fingers.cursor(&surface.root),
            Some(Cursor::RowResize)
        );

        // Multi-click (1 -> 2 -> 3) and extra buttons consumed directly, zero messages.
        let mods = Modifiers {
            caps_lock: true,
            num_lock: true,
            altgr: true,
            ..Modifiers::default()
        };
        assert_eq!(
            surface.take(&Input::Down {
                by: Finger::Pointer,
                x: 80.0,
                y: 20.0,
                keys: mods,
            }),
            []
        );
        assert_eq!(
            surface.take(&Input::Up {
                by: Finger::Pointer
            }),
            []
        );
        surface.now += std::time::Duration::from_millis(100);
        assert_eq!(
            surface.take(&Input::Down {
                by: Finger::Pointer,
                x: 80.0,
                y: 20.0,
                keys: mods,
            }),
            []
        );
        assert_eq!(
            surface.take(&Input::Up {
                by: Finger::Pointer
            }),
            []
        );
        assert_eq!(
            surface.take(&Input::ExtraButton {
                button: PointerButton::Back,
                pressed: true,
                x: 80.0,
                y: 20.0,
            }),
            []
        );

        // Scroll and ScrollEnded consumed directly with ScrollSource preserved.
        assert_eq!(
            surface.take(&Input::Scroll {
                dx: 0.0,
                dy: -15.0,
                notches: false,
                keys: mods,
                source: ScrollSource::Finger,
            }),
            []
        );
        assert_eq!(surface.take(&Input::ScrollEnded), []);

        let recorded = events.lock().unwrap();
        assert!(recorded.iter().any(|e| e.starts_with("Enter")));
        assert!(recorded.iter().any(|e| e.contains("clicks: 2")));
        assert!(recorded.iter().any(|e| e.contains("Back")));
        assert!(recorded.iter().any(|e| e == "scroll:Finger:-15"));
        assert!(recorded.iter().any(|e| e == "scroll_end"));
    }

    #[test]
    fn pinned_header_hit_stays_fixed_during_unlaid_scroll() {
        let header = empty().min_size(200.0, 40.0).on_press(Told::Pressed(1));
        let content = empty().min_size(200.0, 800.0).on_press(Told::Pressed(2));
        let view = View::from(scroll(Axis::Down, content))
            .covered(50.0)
            .pinned_header(header);
        let mut surface = Surface::new(view);

        if let Shown::Scroll(scrolled) = &mut surface.root.shown {
            scrolled.offset = 120.0;
        }
        let mods = Modifiers::default();
        assert_eq!(
            surface.take(&Input::Down {
                by: Finger::Pointer,
                x: 100.0,
                y: 70.0,
                keys: mods,
            }),
            []
        );
        assert_eq!(
            surface.take(&Input::Up {
                by: Finger::Pointer,
            }),
            [Told::Pressed(1)]
        );
    }

    #[test]
    fn drag_preview_reports_by_touch_and_long_press_menu_allows_drag_lift() {
        let view = empty()
            .min_size(200.0, 100.0)
            .context_menu(|| empty())
            .draggable("item", |_| empty());
        let mut surface = Surface::new(view);
        let mods = Modifiers::default();

        // Pointer drag reports by_touch = false.
        let mut told = Vec::new();
        let mut lifts = Vec::new();
        for input in [
            Input::Down {
                by: Finger::Pointer,
                x: 40.0,
                y: 40.0,
                keys: mods,
            },
            Input::Moved {
                by: Finger::Pointer,
                x: 80.0,
                y: 40.0,
            },
        ] {
            surface.fingers.take(
                &mut surface.root,
                &input,
                surface.now,
                surface.now,
                &mut told,
                &mut lifts,
            );
        }
        assert_eq!(lifts.len(), 1);
        assert!(!lifts[0].lifting.by_touch);
        let _ = surface.take(&Input::Up {
            by: Finger::Pointer,
        });

        // Touch long-press opens a touch-marked context menu while keeping the
        // finger down; dragging away still lifts with by_touch = true.
        let _ = surface.take(&down(40.0, 40.0));
        assert!(surface.fingers.has_active_presses());
        assert_eq!(surface.fingers.long_press_touch(), None);
        surface.now += LONG_PRESS;
        let _ = surface
            .fingers
            .tick(&mut surface.root, surface.now, &mut told);
        assert_eq!(surface.fingers.long_press_touch(), Some(FINGER));
        let pressed = std::mem::take(&mut surface.fingers.pressed);
        assert_eq!(pressed.context_menus.len(), 1);
        assert_eq!(
            pressed.context_menus[0].touch,
            Some(FINGER),
            "long-press menu marked with originating touch finger"
        );
        assert!(surface.fingers.is_pressed(FINGER));
        assert!(!surface.fingers.moved_away(FINGER));

        lifts.clear();
        surface.fingers.take(
            &mut surface.root,
            &moved(90.0, 40.0),
            surface.now,
            surface.now,
            &mut told,
            &mut lifts,
        );
        assert_eq!(lifts.len(), 1);
        assert!(lifts[0].lifting.by_touch);
        assert!(surface.fingers.moved_away(FINGER));
    }

    #[test]
    fn narrow_edge_swipe_allows_left_edge_taps_and_vertical_scroll_while_opening_on_right_swipe() {
        let mut page: View<Told> = crate::overlay![
            scroll(Axis::Down, empty().min_size(200.0, 600.0)),
            empty()
                .min_size(40.0, 40.0)
                .align(crate::view::Align::Start, crate::view::Align::Start)
                .on_press(Told::Pressed(1)),
        ]
        .on_drag_along(Axis::Across, Told::Dragged)
        .into();
        page.handlers_mut().drag_edge = Some(16.0);
        let mut surface = Surface::new(page);
        let mods = Modifiers::default();

        // 1. Touch tap at x = 8 inside left-edge strip hits the button.
        assert_eq!(surface.take(&down(8.0, 20.0)), []);
        assert_eq!(surface.take(&UP), [Told::Pressed(1)]);

        // 2. Vertical touch drag at x = 8 scrolls the inner scroll view without
        // triggering the horizontal edge swipe.
        assert_eq!(surface.take(&down(8.0, 80.0)), []);
        assert_eq!(surface.take(&moved(8.0, 60.0)), []);
        assert_eq!(surface.take(&moved(8.0, 20.0)), []);
        assert_eq!(surface.take(&UP), []);
        let scroll_offset = match &surface.root.children[0].shown {
            Shown::Scroll(scrolled) => scrolled.offset,
            _ => panic!("expected scroll child"),
        };
        assert!(
            scroll_offset > 0.0,
            "vertical drag in edge strip should scroll inner scroll view"
        );

        // 3. Rightward touch swipe from x = 8 triggers the edge swipe.
        assert_eq!(surface.take(&down(8.0, 60.0)), []);
        let swiped = surface.take(&moved(80.0, 60.0));
        assert!(
            matches!(
                swiped.as_slice(),
                [Told::Dragged(Drag {
                    phase: DragPhase::Began,
                    ..
                })]
            ),
            "expected edge swipe to begin, got {swiped:?}"
        );
        let _ = surface.take(&UP);

        // 4. Rightward pointer drag from x = 8 does not trigger touch-only edge swipe.
        assert_eq!(
            surface.take(&Input::Down {
                by: Finger::Pointer,
                x: 8.0,
                y: 60.0,
                keys: mods,
            }),
            []
        );
        assert_eq!(
            surface.take(&Input::Moved {
                by: Finger::Pointer,
                x: 80.0,
                y: 60.0,
            }),
            []
        );
    }

    #[test]
    fn drag_reports_release_velocity_over_latest_window_and_zeros_after_pause() {
        use std::time::Duration;

        let mut surface = Surface::new(empty().on_drag(Told::Dragged));
        surface.take(&down(10.0, 20.0));
        surface.wait(Duration::from_millis(10));
        surface.take(&moved(30.0, 20.0));
        surface.wait(Duration::from_millis(20));
        surface.take(&moved(50.0, 20.0));
        surface.wait(Duration::from_millis(5));
        let ended = surface.take(&UP);
        let [Told::Dragged(drag)] = ended.as_slice() else {
            panic!("expected DragPhase::Ended, got {ended:?}");
        };
        assert_eq!(drag.phase, DragPhase::Ended);
        assert!(
            (drag.vx - 1333.3).abs() < 15.0,
            "expected ~1333 px/s across the 30 ms window, got {}",
            drag.vx
        );
        assert!(drag.vy.abs() < 1e-3);

        // Pausing past LATEST before lifting reports zero release velocity.
        surface.take(&down(10.0, 20.0));
        surface.wait(Duration::from_millis(10));
        surface.take(&moved(40.0, 20.0));
        surface.wait(Duration::from_millis(60));
        let paused = surface.take(&UP);
        let [Told::Dragged(paused)] = paused.as_slice() else {
            panic!("expected paused DragPhase::Ended, got {paused:?}");
        };
        assert!(paused.vx.abs() < 1e-6);
        assert!(paused.vy.abs() < 1e-6);

        // Down and Moved batched before processing time `now` must keep event
        // timestamps in order so elapsed duration stays nonzero.
        let mut batched = Surface::new(empty().on_drag(Told::Dragged));
        let t_down = batched.now;
        let t_move = batched.now + Duration::from_millis(10);
        let dispatch = batched.now + Duration::from_millis(12);
        let (mut told, mut lifts) = (Vec::new(), Vec::new());
        batched.fingers.take(
            &mut batched.root,
            &down(10.0, 20.0),
            t_down,
            dispatch,
            &mut told,
            &mut lifts,
        );
        batched.fingers.take(
            &mut batched.root,
            &moved(30.0, 20.0),
            t_move,
            dispatch,
            &mut told,
            &mut lifts,
        );
        told.clear();
        batched.fingers.take(
            &mut batched.root,
            &UP,
            dispatch,
            dispatch,
            &mut told,
            &mut lifts,
        );
        let [Told::Dragged(drag)] = told.as_slice() else {
            panic!("expected batched DragPhase::Ended, got {told:?}");
        };
        assert!(
            (drag.vx - 2000.0).abs() < 20.0,
            "expected ~2000 px/s from batched 10 ms flick, got {}",
            drag.vx
        );
    }
}
