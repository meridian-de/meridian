//! Band-selection rectangles on lazy grids and edge auto-scrolling during drags.

use std::time::{Duration, Instant};

use meridian_canvas::{NodeId, Rect};

use super::{
    Frame, Held, Press,
    gestures::dragged,
    hit::{find, find_mut, scroll_at_edge, scrolled},
};
use crate::{
    tree::{Node, Scrolled, Shown},
    view::{Axis, Band, DragPhase, Modifiers},
};

/// How near an end of a scroll view the pointer drawing a band in it, or
/// what a drag carries over it, scrolls it on, and how fast for each
/// logical pixel it is that far in or past it, in logical pixels a second.
const EDGE: f32 = 30.0;
const EDGE_SPEED: f32 = 15.0;

pub(super) const EDGE_TICK: Duration = Duration::from_millis(16);

pub(super) fn edge_depth(along: f32, length: f32) -> f32 {
    if along < EDGE {
        along - EDGE
    } else {
        (along - (length - EDGE)).max(0.0)
    }
}

pub(super) fn scroll_on(scrolled: &mut Scrolled, depth: f32, since: Instant, now: Instant) {
    scrolled.glide = None;
    let speed = depth.clamp(-2.0 * EDGE, 2.0 * EDGE) * EDGE_SPEED;
    let by = speed * now.duration_since(since).as_secs_f32();
    scrolled.offset = (scrolled.offset + by).clamp(0.0, scrolled.most);
}

/// Scrolls the view the band of `press` is in while its pointer is at
/// that view's edge, as far as the time since it last did at `now` takes
/// it, and draws the band on: when to again, none once the pointer left
/// the edge.
pub(super) fn band_at_edge<M>(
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

pub(super) fn drag_at_edge<M>(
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

pub(super) fn band<M>(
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

pub(super) fn banded<M>(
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

pub(super) fn band_moved<M>(root: &mut Node<M>, press: &mut Press, far: bool, told: &mut Vec<M>) {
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
