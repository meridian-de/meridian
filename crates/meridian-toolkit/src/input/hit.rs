//! What lies under a point of a surface, and what in it takes a press, a drag or a scroll.

use std::{rc::Rc, time::Instant};

use meridian_canvas::NodeId;

use super::{Frame, Held, Hit, LONG_PRESS, along, band::edge_depth};
use crate::{
    surface::Bounds,
    tree::{Node, Place, Scrolled, Shown},
    view::{Axis, Cursor, Finger},
};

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

pub(super) fn drawn_over<M>(node: &Node<M>, frame: Frame) -> [f32; 4] {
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
    if !node.holds.solid {
        return;
    }
    let frame = parent.of(node);
    if node.handlers.solid() {
        let (left, top) = (frame.x.floor(), frame.y.floor());
        let (right, bottom) = (
            (frame.x + node.place.width * frame.scale).ceil(),
            (frame.y + node.place.height * frame.scale).ceil(),
        );
        found.push((
            left as i32,
            top as i32,
            (right - left) as i32,
            (bottom - top) as i32,
        ));
        return;
    }
    for (idx, child) in node
        .children
        .iter()
        .enumerate()
        .filter(|(_, child)| node.shown.shows(child))
    {
        solid(child, frame.within_child(node, idx), found);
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
    node.children
        .iter()
        .enumerate()
        .find_map(|(idx, child)| find(child, id, frame.within_child(node, idx)))
}

pub(crate) fn find_mut<M>(
    node: &mut Node<M>,
    id: NodeId,
    parent: Frame,
) -> Option<(&mut Node<M>, Frame)> {
    let frame = parent.of(node);
    if id_of(node) == Some(id) {
        return Some((node, frame));
    }
    let is_scroll = matches!(node.shown, Shown::Scroll(_));
    let scrolled = frame.within(node);
    node.children
        .iter_mut()
        .enumerate()
        .find_map(|(idx, child)| {
            let child_frame = if idx > 0 && is_scroll {
                frame
            } else {
                scrolled
            };
            find_mut(child, id, child_frame)
        })
}

pub(super) fn scrolled<M>(node: &mut Node<M>, id: NodeId) -> Option<&mut Scrolled> {
    match &mut node_of(node, id)?.shown {
        Shown::Scroll(scrolled) => Some(scrolled),
        _ => None,
    }
}

pub(super) fn node_of<M>(node: &mut Node<M>, id: NodeId) -> Option<&mut Node<M>> {
    if id_of(node) == Some(id) {
        return Some(node);
    }
    node.children
        .iter_mut()
        .find_map(|child| node_of(child, id))
}

pub(super) fn scroller<M>(node: &Node<M>, id: NodeId) -> Option<(NodeId, Axis)> {
    fn walk<M>(node: &Node<M>, id: NodeId) -> (bool, Option<(NodeId, Axis)>) {
        let mut holds = id_of(node) == Some(id);
        for child in &node.children {
            let (child_holds, found) = walk(child, id);
            if found.is_some() {
                return (true, found);
            }
            if child_holds {
                holds = true;
                break;
            }
        }
        if !holds {
            return (false, None);
        }
        let own = match &node.shown {
            Shown::Scroll(scrolled) => id_of(node).map(|own| (own, scrolled.axis)),
            _ => None,
        };
        (true, own)
    }
    walk(node, id).1
}

pub(super) fn holder<M>(node: &Node<M>, id: NodeId) -> Option<NodeId> {
    fn walk<M>(node: &Node<M>, id: NodeId) -> (bool, Option<NodeId>) {
        let mut holds = id_of(node) == Some(id);
        for child in &node.children {
            let (child_holds, found) = walk(child, id);
            if found.is_some() {
                return (true, found);
            }
            if child_holds {
                holds = true;
                break;
            }
        }
        if !holds {
            return (false, None);
        }
        let own =
            id_of(node).filter(|_| node.handlers.get().is_some_and(|h| h.long_press.is_some()));
        (true, own)
    }
    walk(node, id).1
}

pub(super) fn drag_matches<M>(
    handlers: &crate::view::Handlers<M>,
    frame: Frame,
    by: Finger,
    from: (f32, f32),
    to: (f32, f32),
) -> bool {
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    if let Some(edge) = handlers.drag_edge
        && (by == Finger::Pointer
            || dx <= 0.0
            || !frame.local(from).is_some_and(|(x, _)| x <= edge))
    {
        return false;
    }
    handlers.drag_along.is_none_or(|axis| match axis {
        Axis::Across => dx.abs() >= dy.abs(),
        Axis::Down => dy.abs() > dx.abs(),
    })
}

pub(super) fn dragger<M>(
    node: &Node<M>,
    id: NodeId,
    handle: Option<NodeId>,
    by: Finger,
    from: (f32, f32),
    to: (f32, f32),
) -> Option<NodeId> {
    fn walk<M>(
        node: &Node<M>,
        parent: Frame,
        id: NodeId,
        handle: Option<NodeId>,
        by: Finger,
        from: (f32, f32),
        to: (f32, f32),
    ) -> (bool, bool, Option<NodeId>) {
        let frame = parent.of(node);
        let mut holds_id = id_of(node) == Some(id);
        let mut holds_handle = handle.is_some() && id_of(node) == handle;
        for (idx, child) in node.children.iter().enumerate() {
            let (child_id, child_handle, found) = walk(
                child,
                frame.within_child(node, idx),
                id,
                handle,
                by,
                from,
                to,
            );
            if found.is_some() {
                return (true, true, found);
            }
            holds_id |= child_id;
            holds_handle |= child_handle;
            if holds_id && (handle.is_none() || holds_handle) {
                break;
            }
        }
        if !holds_id {
            return (false, holds_handle, None);
        }
        let own = id_of(node).filter(|_| {
            node.handlers.get().is_some_and(|h| {
                ((h.drag.is_some() || h.run.as_deref().is_some_and(|r| r.drag.is_some()))
                    && (!h.dragged_by_handle || holds_handle)
                    && drag_matches(h, frame, by, from, to))
                    || h.carries.is_some()
                    || h.moves_window
            })
        });
        (true, holds_handle, own)
    }
    walk(node, Frame::SURFACE, id, handle, by, from, to).2
}

fn edge_dragger<M>(root: &Node<M>, at: (f32, f32)) -> Option<NodeId> {
    let id = deepest(root, Frame::SURFACE, at, &|node| {
        node.handlers.get().is_some_and(|h| {
            h.drag_edge.is_some()
                && (h.drag.is_some() || h.run.as_deref().is_some_and(|r| r.drag.is_some()))
        })
    })?;
    let (node, frame) = find(root, id, Frame::SURFACE)?;
    let edge = node.handlers.get()?.drag_edge?;
    frame
        .local(at)
        .is_some_and(|(x, _)| x <= edge)
        .then_some(id)
}

pub(super) fn handle_under<M>(root: &Node<M>, at: (f32, f32)) -> Option<NodeId> {
    deepest(root, Frame::SURFACE, at, &|node| {
        node.handlers.get().is_some_and(|h| h.drag_handle)
    })
}

pub(super) fn handled<M>(node: &Node<M>, handle: Option<NodeId>) -> bool {
    !node.handlers.get().is_some_and(|h| h.dragged_by_handle)
        || handle.is_some_and(|handle| {
            id_of(node) == Some(handle)
                || node
                    .children
                    .iter()
                    .any(|child| find(child, handle, Frame::SURFACE).is_some())
        })
}

pub(super) fn reading_fingers<M>(root: &Node<M>, at: (f32, f32)) -> Option<NodeId> {
    let touched = touchable(root, Frame::SURFACE, at)?;
    let topmost = deepest(root, Frame::SURFACE, at, &|node| {
        node.handlers
            .get()
            .is_some_and(|h| h.gestures() || h.touch.is_some())
    })?;
    find(root, touched, Frame::SURFACE)
        .is_some_and(|(node, frame)| find(node, topmost, frame).is_some())
        .then_some(touched)
}

fn touchable<M>(node: &Node<M>, parent: Frame, at: (f32, f32)) -> Option<NodeId> {
    let frame = parent.of(node);
    if !frame.may_hold(node, at) || node.handlers.insensitive() {
        return None;
    }
    if node.handlers.get().is_some_and(|h| h.touch.is_some()) && frame.covers(node, at) {
        return id_of(node);
    }
    topmost_first_indexed(node)
        .find_map(|(idx, child)| touchable(child, frame.within_child(node, idx), at))
}

pub(super) fn pointer_taker_path<M>(root: &Node<M>, at: (f32, f32)) -> Vec<usize> {
    fn walk<M>(node: &Node<M>, parent: Frame, at: (f32, f32), path: &mut Vec<usize>) -> Hit {
        let frame = parent.of(node);
        if !frame.may_hold(node, at) || node.handlers.insensitive() || node.handlers.inert() {
            return Hit::Missed;
        }
        let covers = frame.covers(node, at);
        let mut under = Hit::Missed;
        for (idx, child) in topmost_first_indexed(node) {
            let h = walk(child, frame.within_child(node, idx), at, path);
            if !matches!(h, Hit::Missed) {
                path.push(idx);
                under = h;
                break;
            }
        }
        match (
            under,
            id_of(node).filter(|_| covers && node.handlers.gestures()),
        ) {
            (Hit::Found(id), _) | (_, Some(id)) => Hit::Found(id),
            (Hit::Blocked, None) => Hit::Blocked,
            (Hit::Missed, None) if node.handlers.solid() && covers => Hit::Blocked,
            (Hit::Missed, None) => Hit::Missed,
        }
    }
    let mut path = Vec::new();
    walk(root, Frame::SURFACE, at, &mut path);
    path.reverse();
    path
}

pub(super) fn drawn_under<M>(node: &Node<M>, index: usize, over: usize) -> bool {
    if index == over {
        return false;
    }
    let a = &node.children[index];
    let b = &node.children[over];
    if !node.shown.shows(a) || !node.shown.shows(b) {
        return !node.shown.shows(a) && node.shown.shows(b);
    }
    match (a.stuck.is_some(), b.stuck.is_some()) {
        (true, true) => index > over,
        (false, true) => true,
        (true, false) => false,
        (false, false) => index < over,
    }
}

fn topmost_first_indexed<M>(node: &Node<M>) -> impl Iterator<Item = (usize, &Node<M>)> {
    let shown = || {
        node.children
            .iter()
            .enumerate()
            .filter(|(_, child)| node.shown.shows(child))
    };
    let sticky = shown().filter(|(_, child)| child.stuck.is_some());
    sticky.chain(shown().rev().filter(|(_, child)| child.stuck.is_none()))
}

pub(crate) fn pressed_within<M>(node: &Node<M>, parent: Frame, at: (f32, f32), told: &mut Vec<M>) {
    let frame = parent.of(node);
    if !frame.may_hold(node, at) || node.handlers.insensitive() {
        return;
    }
    if let Some(pressed) = node
        .handlers
        .get()
        .and_then(|h| h.press_within.as_ref())
        .filter(|_| frame.covers(node, at))
    {
        told.push(pressed(at.0, at.1));
    }
    for (idx, child) in node
        .children
        .iter()
        .enumerate()
        .filter(|(_, child)| node.shown.shows(child))
    {
        pressed_within(child, frame.within_child(node, idx), at, told);
    }
}

fn linked<M>(root: &Node<M>, at: (f32, f32)) -> Option<NodeId> {
    let id = deepest(root, Frame::SURFACE, at, &|node| {
        node.handlers.get().is_some_and(|h| {
            h.gestures() || h.link.is_some() || h.run.as_deref().is_some_and(|r| r.link.is_some())
        })
    })?;
    let (node, frame) = find(root, id, Frame::SURFACE)?;
    link_under(node, frame, at).map(|_| id)
}

pub(super) fn link_under<M>(node: &Node<M>, frame: Frame, at: (f32, f32)) -> Option<usize> {
    let (Shown::Label(text), Some((x, y))) = (&node.shown, frame.local(at)) else {
        return None;
    };
    let handlers = node.handlers.get()?;
    if handlers.link.is_none() && handlers.run.as_deref().is_none_or(|r| r.link.is_none()) {
        return None;
    }
    let (left, top) = text.origin(node.place.width, node.place.height, node.layout.align[0])?;
    text.link_at((x - left, y - top))
}

pub(super) fn cursor<M>(root: &Node<M>, at: (f32, f32)) -> Cursor {
    let Some(id) = deepest(root, Frame::SURFACE, at, &|node| {
        node.handlers
            .get()
            .is_some_and(|h| h.cursor.is_some() || h.dynamic_cursor.is_some())
            || matches!(node.shown, Shown::Entry(_))
    }) else {
        return Cursor::Default;
    };
    find(root, id, Frame::SURFACE)
        .and_then(|(node, frame)| {
            if link_under(node, frame, at).is_some() {
                return Some(Cursor::Pointer);
            }
            let handlers = node.handlers.get()?;
            handlers
                .dynamic_cursor
                .as_ref()
                .map(crate::view::CursorHandle::get)
                .or(handlers.cursor)
        })
        .unwrap_or(Cursor::Text)
}

pub(super) fn takes_text_pointer<M>(node: &Node<M>) -> bool {
    matches!(node.shown, Shown::Entry(_))
        || matches!(&node.shown, Shown::Label(text) if text.label.selectable)
}

pub(super) fn pressable<M>(root: &Node<M>, at: (f32, f32)) -> Option<NodeId> {
    deepest(root, Frame::SURFACE, at, &|node| {
        node.handlers.gestures() || takes_text_pointer(node)
    })
}

pub(crate) enum Secondary<M> {
    Tell(M),
    Menu(NodeId, (f32, f32)),
}

pub(crate) fn secondary<M>(root: &Node<M>, x: f32, y: f32) -> Option<Secondary<M>> {
    let id = deepest(root, Frame::SURFACE, (x, y), &|node| {
        node.handlers
            .get()
            .is_some_and(|h| h.secondary.is_some() || h.context_menu.is_some())
    })?;
    let (node, frame) = find(root, id, Frame::SURFACE)?;
    let handlers = node.handlers.get()?;
    if let Some(pressed) = &handlers.secondary {
        return Some(Secondary::Tell(pressed(x, y)));
    }
    if handlers.context_menu.is_some() {
        let local = frame.local((x, y)).unwrap_or((0.0, 0.0));
        return Some(Secondary::Menu(id, local));
    }
    None
}

fn finger_menu_holder<M>(root: &Node<M>, at: (f32, f32)) -> Option<NodeId> {
    deepest(root, Frame::SURFACE, at, &|node| {
        node.handlers.get().is_some_and(|h| {
            h.finger_menu.is_some() || h.secondary.is_some() || h.context_menu.is_some()
        })
    })
}

pub(super) fn finger_menu<M>(root: &Node<M>, x: f32, y: f32) -> Option<Secondary<M>> {
    let id = finger_menu_holder(root, (x, y))?;
    let (node, frame) = find(root, id, Frame::SURFACE)?;
    let handlers = node.handlers.get()?;
    if let Some(opened) = handlers
        .finger_menu
        .as_ref()
        .or(handlers.secondary.as_ref())
    {
        return Some(Secondary::Tell(opened(x, y)));
    }
    if handlers.context_menu.is_some() {
        let local = frame.local((x, y)).unwrap_or((0.0, 0.0));
        return Some(Secondary::Menu(id, local));
    }
    None
}

pub(crate) fn other_menu<M: Clone>(
    root: &Node<M>,
    at: (f32, f32),
    open: &[NodeId],
) -> Option<(Option<NodeId>, M)> {
    let id = pressable(root, at)?;
    let (node, _) = find(root, id, Frame::SURFACE)?;
    let drawn_as = node.sent.group.as_ref().map(|(group, _)| *group);
    let handlers = node.handlers.get()?;
    if !handlers.opens_menu || drawn_as.is_some_and(|group| open.contains(&group)) {
        return None;
    }
    Some((drawn_as, handlers.press.clone()?))
}

pub(crate) fn drawn_as<M>(root: &Node<M>, at: (f32, f32)) -> Option<NodeId> {
    let id = pressable(root, at)?;
    let (node, _) = find(root, id, Frame::SURFACE)?;
    node.sent.group.as_ref().map(|(group, _)| *group)
}

pub(crate) fn submenu_anchor<M>(root: &Node<M>, at: (f32, f32)) -> Option<NodeId> {
    let id = pressable(root, at)?;
    let (node, _) = find(root, id, Frame::SURFACE)?;
    if !node.has_submenu_popover() || node.handlers.insensitive() {
        return None;
    }
    node.sent.group.as_ref().map(|(group, _)| *group)
}

pub(crate) fn middle<M: Clone>(root: &Node<M>, at: (f32, f32)) -> Option<M> {
    let id = deepest(root, Frame::SURFACE, at, &|node| {
        node.handlers.get().is_some_and(|h| h.middle.is_some())
    })?;
    let (node, _) = find(root, id, Frame::SURFACE)?;
    node.handlers.get()?.middle.clone()
}

pub(super) fn turned<M>(root: &Node<M>, at: (f32, f32)) -> Option<Rc<dyn Fn(f32, f32) -> M>> {
    let id = deepest(root, Frame::SURFACE, at, &|node| {
        node.handlers.get().is_some_and(|h| h.wheel.is_some())
            || matches!(node.shown, Shown::Scroll(_))
    })?;
    let (node, _) = find(root, id, Frame::SURFACE)?;
    node.handlers.get()?.wheel.clone()
}

pub(super) fn scroll_taker<M>(
    root: &Node<M>,
    at: (f32, f32),
) -> Option<Rc<dyn Fn(crate::view::ScrollDelta) -> M>> {
    let id = deepest(root, Frame::SURFACE, at, &|node| {
        node.handlers.get().is_some_and(|h| h.scroll.is_some())
            || matches!(node.shown, Shown::Scroll(_))
    })?;
    let (node, _) = find(root, id, Frame::SURFACE)?;
    node.handlers.get()?.scroll.clone()
}

pub(super) fn pinch_taker<M>(
    root: &Node<M>,
    at: (f32, f32),
) -> Option<Rc<dyn Fn(crate::view::Pinch) -> M>> {
    let id = deepest(root, Frame::SURFACE, at, &|node| {
        node.handlers.get().is_some_and(|h| h.pinch.is_some())
    })?;
    let (node, _) = find(root, id, Frame::SURFACE)?;
    node.handlers.get()?.pinch.clone()
}

pub(super) fn zoomed<M>(root: &Node<M>, at: (f32, f32)) -> Option<Rc<dyn Fn(f32) -> M>> {
    let id = deepest(root, Frame::SURFACE, at, &|node| {
        node.handlers.get().is_some_and(|h| h.zoom.is_some())
    })?;
    let (node, _) = find(root, id, Frame::SURFACE)?;
    node.handlers.get()?.zoom.clone()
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
        node.handlers.get().is_some_and(|h| h.cursor.is_some())
            || node.look.focus_within
            || takes_text_pointer(node)
    });
    id_of(root).filter(|_| root.handlers.backdrop() && text.is_none())
}

pub(super) fn gesture<M>(
    root: &Node<M>,
    by: Finger,
    at: (f32, f32),
    (happened, now): (Instant, Instant),
) -> Option<(NodeId, Held)> {
    let target = linked(root, at)
        .or_else(|| press_target(root, at))
        .or_else(|| {
            (by != Finger::Pointer)
                .then(|| finger_menu_holder(root, at))
                .flatten()
        })
        .or_else(|| {
            (by != Finger::Pointer)
                .then(|| edge_dragger(root, at))
                .flatten()
        })
        .or_else(|| backdrop(root, at))?;
    let (node, _) = find(root, target, Frame::SURFACE)?;
    let opens_menu = by != Finger::Pointer && finger_menu_holder(root, at).is_some();
    let long = (node.handlers.get().is_some_and(|h| h.carries.is_some())
        || holder(root, target).is_some()
        || opens_menu)
        .then_some(now + LONG_PRESS);
    let held = Held::Gesture {
        dragging: false,
        done: false,
        long,
        held_long: false,
        edged: None,
        recent: vec![(happened, at)],
    };
    Some((target, held))
}

pub(super) fn band_under<M>(root: &Node<M>, at: (f32, f32)) -> Option<(NodeId, Held)> {
    let Hit::Found(grid) = banding(root, Frame::SURFACE, at, false) else {
        return None;
    };
    let (_, frame) = find(root, grid, Frame::SURFACE)?;
    let pressed_elsewhere = pressable(root, at).is_some_and(|pressed| {
        find(root, pressed, Frame::SURFACE)
            .is_none_or(|(holder, frame)| find(holder, grid, frame).is_none())
    });
    if pressed_elsewhere {
        return None;
    }
    let held = Held::Band {
        grid,
        from: frame.local(at)?,
        drawn: false,
        cells: Vec::new(),
        scroll: scroller(root, grid),
        edged: None,
    };
    Some((grid, held))
}

fn banding<M>(node: &Node<M>, parent: Frame, at: (f32, f32), scrolled: bool) -> Hit {
    let frame = parent.of(node);
    let covers = frame.covers(node, at);
    let scrolled = match node.shown {
        Shown::Scroll(_) => covers,
        _ => scrolled,
    };
    if (!scrolled && !frame.may_hold(node, at))
        || node.handlers.insensitive()
        || node.handlers.inert()
    {
        return Hit::Missed;
    }
    let under = node
        .children
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, child)| node.shown.shows(child))
        .map(|(idx, child)| banding(child, frame.within_child(node, idx), at, scrolled))
        .find(|hit| !matches!(hit, Hit::Missed))
        .unwrap_or(Hit::Missed);
    let grid = id_of(node)
        .filter(|_| node.handlers.get().is_some_and(|h| h.band.is_some()) && (covers || scrolled));
    match (under, grid) {
        (Hit::Found(id), _) | (_, Some(id)) => Hit::Found(id),
        (Hit::Blocked, None) => Hit::Blocked,
        (Hit::Missed, None) if node.handlers.solid() && covers => Hit::Blocked,
        (Hit::Missed, None) => Hit::Missed,
    }
}

pub(super) fn take_thumb<M>(root: &mut Node<M>, at: (f32, f32)) -> Option<(NodeId, Held)> {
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

pub(super) fn bar_at<M>(root: &Node<M>, at: (f32, f32), thumb: bool) -> Option<NodeId> {
    fn search<M>(
        node: &Node<M>,
        parent: Frame,
        at: (f32, f32),
        thumb: bool,
        scroll_behind: bool,
    ) -> Hit {
        if !node.holds.scroll && !scroll_behind {
            return Hit::Missed;
        }
        let frame = parent.of(node);
        if !frame.may_hold(node, at) || node.handlers.insensitive() || node.handlers.inert() {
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
        let first_scroll = node
            .children
            .iter()
            .position(|child| node.shown.shows(child) && child.holds.scroll);
        let inner_behind = scroll_behind && !matches!(node.shown, Shown::Scroll(_));
        let under = node
            .children
            .iter()
            .enumerate()
            .filter(|(_, child)| node.shown.shows(child))
            .rev()
            .map(|(idx, child)| {
                let behind = inner_behind || first_scroll.is_some_and(|first| first < idx);
                search(child, frame.within_child(node, idx), at, thumb, behind)
            })
            .find(|hit| !matches!(hit, Hit::Missed))
            .unwrap_or(Hit::Missed);
        match under {
            Hit::Missed if covers && (node.handlers.gestures() || node.handlers.solid()) => {
                Hit::Blocked
            }
            under => under,
        }
    }
    if !root.holds.scroll {
        return None;
    }
    let Hit::Found(id) = search(root, Frame::SURFACE, at, thumb, false) else {
        return None;
    };
    find(root, id, Frame::SURFACE)
        .is_some_and(|(node, _)| matches!(node.shown, Shown::Scroll(_)))
        .then_some(id)
}

pub(super) fn scrollable<M>(root: &Node<M>, at: (f32, f32)) -> Option<NodeId> {
    deepest(root, Frame::SURFACE, at, &|node| {
        matches!(node.shown, Shown::Scroll(_))
    })
}

pub(super) fn scrollable_on<M>(root: &Node<M>, at: (f32, f32), axis: Axis) -> Option<NodeId> {
    deepest(
        root,
        Frame::SURFACE,
        at,
        &|node| matches!(&node.shown, Shown::Scroll(scrolled) if scrolled.axis == axis),
    )
}

pub(super) fn scroll_at_edge<M>(
    node: &Node<M>,
    parent: Frame,
    at: (f32, f32),
) -> Option<(NodeId, f32)> {
    if !node.holds.scroll {
        return None;
    }
    let frame = parent.of(node);
    if !frame.may_hold(node, at) || node.handlers.insensitive() || node.handlers.inert() {
        return None;
    }
    if let Some(deeper) = topmost_first_indexed(node)
        .find_map(|(idx, child)| scroll_at_edge(child, frame.within_child(node, idx), at))
    {
        return Some(deeper);
    }
    let id = id_of(node).filter(|_| frame.covers(node, at))?;
    edge_in(node, frame, at).map(|depth| (id, depth))
}

pub(super) fn edge_in<M>(node: &Node<M>, frame: Frame, at: (f32, f32)) -> Option<f32> {
    let Shown::Scroll(scrolled) = &node.shown else {
        return None;
    };
    let (x, y) = frame.local(at)?;
    let (along, length) = match scrolled.axis {
        Axis::Across => (x, node.place.width),
        Axis::Down => (y, node.place.height),
    };
    let depth = edge_depth(along, length);
    let room = if depth < 0.0 {
        scrolled.offset > 0.0
    } else {
        scrolled.offset < scrolled.most
    };
    (depth != 0.0 && room).then_some(depth)
}

pub(crate) fn deepest<M>(
    node: &Node<M>,
    parent: Frame,
    at: (f32, f32),
    wanted: &dyn Fn(&Node<M>) -> bool,
) -> Option<NodeId> {
    match hit(node, parent, at, wanted, false) {
        Hit::Found(id) => Some(id),
        Hit::Blocked | Hit::Missed => None,
    }
}

fn hit<M>(
    node: &Node<M>,
    parent: Frame,
    at: (f32, f32),
    wanted: &dyn Fn(&Node<M>) -> bool,
    hover_revealed: bool,
) -> Hit {
    let frame = parent.of(node);
    if !frame.may_hold(node, at)
        || node.handlers.insensitive()
        || node.handlers.inert()
        || (node.look.reveal_on_hover
            && !(hover_revealed
                || node.touched.hovered
                || node.touched.pressed
                || node.touched.focused))
    {
        return Hit::Missed;
    }
    let covers = frame.covers(node, at);
    let child_hover = if node.look.hover_scope {
        node.touched.hovered
    } else {
        hover_revealed
    };
    let under = topmost_first_indexed(node)
        .map(|(idx, child)| {
            hit(
                child,
                frame.within_child(node, idx),
                at,
                wanted,
                child_hover,
            )
        })
        .find(|hit| !matches!(hit, Hit::Missed))
        .unwrap_or(Hit::Missed);
    match (under, id_of(node).filter(|_| covers && wanted(node))) {
        (Hit::Found(id), _) | (_, Some(id)) => Hit::Found(id),
        (Hit::Blocked, None) => Hit::Blocked,
        (Hit::Missed, None) if node.handlers.solid() && covers => Hit::Blocked,
        (Hit::Missed, None) => Hit::Missed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        WidgetInput, WidgetLayout,
        draw::drawn,
        view::{View, empty, label},
    };

    #[test]
    fn solid_skips_non_solid_subtrees_and_finds_nested_solid_nodes() {
        let plain: Node<()> = drawn(crate::column![label("a"), empty()], 200.0, 100.0);
        assert!(!plain.holds.solid);
        let mut found = Vec::new();
        solid(&plain, Frame::SURFACE, &mut found);
        assert_eq!(found, []);

        let nested: View<()> = crate::column![
            empty().min_size(200.0, 20.0),
            crate::row![
                empty().min_size(30.0, 40.0),
                empty().min_size(50.0, 40.0).input_region(),
            ],
        ]
        .into();
        let root = drawn(nested, 200.0, 100.0);
        assert!(root.holds.solid);
        assert!(!root.children[0].holds.solid);
        assert!(root.children[1].holds.solid);
        solid(&root, Frame::SURFACE, &mut found);
        assert_eq!(found, vec![(30, 20, 50, 40)]);
    }
}
