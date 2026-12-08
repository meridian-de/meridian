//! Pointer hover transitions, tooltip rest timers, and touched-state marking.

use std::time::Instant;

use meridian_canvas::NodeId;

use super::{
    Frame, Held, Press, TOOLTIP_WAIT,
    hit::{self, id_of},
};
use crate::tree::{Node, Rest};

pub(super) fn pointed<M>(
    node: &mut Node<M>,
    parent: Frame,
    pointer: Option<(f32, f32)>,
    told: &mut Vec<M>,
) {
    let mut path = None;
    pointed_with(node, parent, pointer, &mut path, told);
}

pub(super) fn pointed_with<M>(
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

pub(super) fn left_tooltips<M>(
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

pub(super) fn resting_in<M>(node: &Node<M>) -> bool {
    node.rest.is_some() || node.tooltip.is_some() || node.children.iter().any(resting_in)
}

pub(super) struct Resting {
    pub(super) at: (f32, f32),
    pub(super) pressed: bool,
    pub(super) now: Instant,
    pub(super) since: Instant,
}

pub(super) fn rested<M>(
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

pub(super) fn rested_long<M>(node: &mut Node<M>, now: Instant) -> Option<Instant> {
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

pub(super) fn mark<M>(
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
