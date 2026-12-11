//! Touch, drag, pinch, press release, and gesture activation.

use std::{cell::Cell, rc::Rc, time::Instant};

use meridian_canvas::NodeId;

use super::{
    Away, Fingers, Frame, Held, Lift, NEAR, PINCH_STEP, Pinching, Press, Pressed, RECENT,
    band::{band, band_moved, banded},
    hit::{
        self, dragger, find, handle_under, handled, link_under, pinch_taker, pressable, scrolled,
        takes_text_pointer, zoomed,
    },
    latest_span,
    scroll::{fling, rest, scroll_with, scrolls, speed},
};
use crate::{
    haptics::Haptic,
    tree::{BAR_REST, Node, Shown},
    view::{Carries, Drag, DragPhase, DragPreview, Fellow, Finger, Handlers, Phase, Pinch, Touch},
};

pub(super) fn touched<M>(root: &Node<M>, press: &Press, phase: Phase, told: &mut Vec<M>) {
    if let Some((node, touch)) = touch_of(root, press, phase)
        && let Some(touched) = node.handlers.get().and_then(|h| h.touch.as_ref())
    {
        told.extend(touched(touch));
    }
}

pub(super) fn felt_touch<M>(
    root: &Node<M>,
    press: &mut Press,
    phase: Phase,
    felt: &mut Vec<Haptic>,
) {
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

pub(super) fn set_share<M>(root: &Node<M>, target: NodeId) -> Option<f32> {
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

fn drag_velocity(recent: &[(Instant, (f32, f32))], now: Instant) -> (f32, f32) {
    let Some((first_pos, last_pos, took)) = latest_span(recent, now) else {
        return (0.0, 0.0);
    };
    (
        (last_pos.0 - first_pos.0) / took,
        (last_pos.1 - first_pos.1) / took,
    )
}

pub(super) fn dragged<M>(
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

pub(super) fn moved<M: Clone>(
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
        && !find(root, press.target, Frame::SURFACE)
            .is_some_and(|(node, _)| takes_text_pointer(node))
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
    carries: &Carries<M>,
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

pub(super) fn ended<M: Clone>(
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
                Phase::Canceled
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
    handlers: &Handlers<M>,
    told: &mut Vec<M>,
) -> bool {
    let by_finger = handlers
        .finger_press
        .as_ref()
        .filter(|_| matches!(press.by, Finger::Touch(_)));
    let with_keys = handlers.press_with.as_ref().filter(|_| by_finger.is_none());
    let run = handlers.run.as_deref();
    let dragged_selection = matches!(&node.shown, Shown::Label(text) if text.label.selectable && text.selected_range().is_some());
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

impl Fingers {
    pub(super) fn pinch_with<M: Clone>(
        &mut self,
        root: &mut Node<M>,
        by: Finger,
        at: (f32, f32),
        (happened, now): (Instant, Instant),
        told: &mut Vec<M>,
    ) -> bool {
        if self.pinching.is_some() {
            return true;
        }
        let mut fingers = self
            .presses
            .iter()
            .filter(|press| press.by != Finger::Pointer);
        let (Some(other), None) = (fingers.next(), fingers.next()) else {
            return false;
        };
        let pinching = Pinching {
            fingers: [(other.by, other.at), (by, at)],
            apart: 0.0,
        };
        let apart = pinching.apart();
        let middle = pinching.middle();
        if apart < NEAR || (zoomed(root, middle).is_none() && pinch_taker(root, middle).is_none()) {
            return false;
        }
        let other = other.by;
        let (cancelled, kept) = std::mem::take(&mut self.presses)
            .into_iter()
            .partition(|press| press.by == other);
        self.presses = kept;
        let pace = self.motion_pace();
        for press in cancelled {
            ended(
                root,
                &press,
                true,
                (happened, now),
                pace,
                told,
                &mut self.felt,
            );
        }
        self.pinching = Some(Pinching { apart, ..pinching });
        self.pinch_steps = 0;
        true
    }

    pub(super) fn pinch_moved<M>(
        &mut self,
        root: &Node<M>,
        by: Finger,
        at: (f32, f32),
        told: &mut Vec<M>,
    ) -> bool {
        let Some(pinching) = &mut self.pinching else {
            return false;
        };
        let Some(finger) = pinching.fingers.iter_mut().find(|(f, _)| *f == by) else {
            return false;
        };
        finger.1 = at;
        let (scale, middle) = (pinching.apart() / pinching.apart, pinching.middle());
        self.pinched(root, scale, middle, told);
        true
    }

    pub(super) fn pinched<M>(
        &mut self,
        root: &Node<M>,
        scale: f32,
        at: (f32, f32),
        told: &mut Vec<M>,
    ) {
        if let Some(pinched) = pinch_taker(root, at) {
            let phase = if self.followed_pinch.is_some() {
                Phase::Moved
            } else {
                Phase::Down
            };
            let pinch = Pinch {
                phase,
                scale,
                x: at.0,
                y: at.1,
            };
            self.followed_pinch = Some(pinch);
            told.push(pinched(pinch));
            return;
        }
        let Some(zoomed) = zoomed(root, at) else {
            return;
        };
        let steps = (scale.max(f32::EPSILON).ln() / PINCH_STEP.ln()).trunc() as i32;
        if steps != self.pinch_steps {
            told.push(zoomed((steps - self.pinch_steps) as f32));
            self.pinch_steps = steps;
        }
    }

    pub(super) fn end_pinch<M>(&mut self, root: &Node<M>, phase: Phase, told: &mut Vec<M>) {
        self.pinch_steps = 0;
        if let Some(last) = self.followed_pinch.take()
            && let Some(pinched) = pinch_taker(root, (last.x, last.y))
        {
            told.push(pinched(Pinch { phase, ..last }));
        }
    }
}
