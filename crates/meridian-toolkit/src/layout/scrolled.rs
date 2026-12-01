//! Scroll views laid out, their pages, and the cells of lazy grids in them.

use std::time::Instant;

use meridian_motion::Spring;
use meridian_text::Typesetter;

use super::largest;
use crate::{
    tree::{Lazy, LazyRows, Node, Place, Scrolled, Shown},
    view::{Axis, ScrollTo},
};

impl<M> Node<M> {
    pub(super) fn measure_scrolled(
        &mut self,
        axis: Axis,
        (along, grows, paged): (Axis, Option<f32>, bool),
        for_size: Option<f32>,
        typesetter: &mut Typesetter,
    ) -> (f32, f32) {
        if axis == along {
            let Some(most) = grows else {
                return (0.0, 0.0);
            };
            let natural = self
                .children
                .iter_mut()
                .map(|child| child.measure(axis, for_size, typesetter).1)
                .fold(0.0, f32::max);
            return (0.0, natural.min(most));
        }
        self.children
            .iter_mut()
            .map(|child| {
                let count = child.children.len().max(1) as f32;
                let length = for_size.filter(|_| paged).map(|shown| shown * count);
                child.measure(axis, length, typesetter)
            })
            .fold((0.0, 0.0), largest)
    }

    fn scroll_target(&mut self, axis: Axis) -> Option<(f32, f32, bool)> {
        if !self.holds.seeks {
            return None;
        }
        let target = self.sought(axis);
        self.sum();
        target
    }

    fn sought(&mut self, axis: Axis) -> Option<(f32, f32, bool)> {
        let revealed = std::mem::take(&mut self.revealed);
        if std::mem::take(&mut self.reveal) || revealed {
            let length = match axis {
                Axis::Across => self.place.width,
                Axis::Down => self.place.height,
            };
            return Some((0.0, length, !revealed));
        }
        match &mut self.shown {
            Shown::LazyGrid(lazy) => {
                let (generation, to) = lazy.scroll_to?;
                if lazy.scrolled == Some(generation) {
                    return None;
                }
                lazy.scrolled = Some(generation);
                let columns = lazy.laid_columns.max(1);
                let at = match axis {
                    Axis::Across => 0,
                    Axis::Down => 1,
                };
                let line = |index: usize| match axis {
                    Axis::Across => index % columns,
                    Axis::Down => index / columns,
                };
                let step = lazy.cell[at] + lazy.spacing[at];
                let (first, last, sight) = match to {
                    ScrollTo::Start(index) => (index, index, false),
                    ScrollTo::Sight(first, last) => (first, last, true),
                };
                // The first and last lines come into sight with the room
                // around them in the scroll view, kept around a list.
                let start = if sight && line(first) == 0 {
                    f32::NEG_INFINITY
                } else {
                    line(first) as f32 * step
                };
                let end = if sight && line(last) >= line(lazy.count.saturating_sub(1)) {
                    f32::INFINITY
                } else {
                    line(last) as f32 * step + lazy.cell[at]
                };
                Some((start, end, sight))
            }
            Shown::LazyList(lazy) => {
                let (generation, to) = lazy.scroll_to?;
                if lazy.scrolled == Some(generation) || axis != Axis::Down {
                    return None;
                }
                lazy.scrolled = Some(generation);
                let (first, last, sight) = match to {
                    ScrollTo::Start(index) => (index, index, false),
                    ScrollTo::Sight(first, last) => (first, last, true),
                };
                let start = if sight && first == 0 {
                    f32::NEG_INFINITY
                } else {
                    lazy.offset_of(first)
                };
                let end = if sight && last >= lazy.count.saturating_sub(1) {
                    f32::INFINITY
                } else {
                    lazy.offset_of(last) + lazy.row_height(last)
                };
                Some((start, end, sight))
            }
            // One in a scroll view of its own moves that one.
            Shown::Scroll(_) => None,
            _ => self.children.iter_mut().find_map(|child| {
                let start = match axis {
                    Axis::Across => child.place.x,
                    Axis::Down => child.place.y,
                };
                child
                    .scroll_target(axis)
                    .map(|(first, last, sight)| (start + first, start + last, sight))
            }),
        }
    }
}

pub(super) fn lay_out_scrolled<M>(
    scrolled: &mut Scrolled,
    children: &mut [Node<M>],
    whole: Place,
    typesetter: &mut Typesetter,
) {
    let Some((content, rest_children)) = children.split_first_mut() else {
        return;
    };
    let Place { width, height, .. } = whole;
    let pinned_h = if scrolled.axis == Axis::Down
        && let Some(pinned) = rest_children.first_mut()
    {
        let top = scrolled.base_covered;
        pinned.allocate(
            Place {
                x: 0.0,
                y: top,
                width,
                height: (height - top).max(0.0),
            },
            typesetter,
        );
        pinned.place.height + pinned.layout.margin.along(Axis::Down)
    } else {
        0.0
    };
    scrolled.pinned_height = pinned_h;
    scrolled.covered = scrolled.base_covered + pinned_h;
    scrolled.bar_ends.0 = scrolled.base_bar_start + pinned_h;

    let (shown, across) = match scrolled.axis {
        Axis::Across => (width, height),
        Axis::Down => (height, width),
    };
    let mut length = match scrolled.paged {
        Some(_) => shown * content.children.len().max(1) as f32,
        None => (content.measure(scrolled.axis, Some(across), typesetter).1 + pinned_h).max(shown),
    };
    // One at its end stays there as its room changes, showing what it
    // leads to, as a path does.
    let ended = scrolled.paged.is_none()
        && scrolled.glide.is_none()
        && scrolled.most > 0.0
        && scrolled.offset >= scrolled.most - 0.5
        && (shown - scrolled.shown).abs() > 0.5;
    let was_laid = scrolled.shown > 0.0;
    let was_offset = scrolled.offset;
    scrolled.shown = shown;
    scrolled.most = length - shown;
    scrolled.offset = if ended {
        scrolled.most
    } else {
        scrolled.offset.clamp(0.0, scrolled.most)
    };
    rest(scrolled, shown, was_offset);
    place_scrolled(scrolled, content, whole, length, typesetter);
    for _ in 0..2 {
        if !content.take_lazy_resized() {
            break;
        }
        length = (content.measure(scrolled.axis, Some(across), typesetter).1 + pinned_h).max(shown);
        scrolled.most = length - shown;
        scrolled.offset = scrolled.offset.clamp(0.0, scrolled.most);
        place_scrolled(scrolled, content, whole, length, typesetter);
    }
    scrolled.record_laid();
    // A lazy grid or list in it asking for cells is laid out first to find them.
    if let Some((start, end, sight)) = content.scroll_target(scrolled.axis) {
        let target = if !sight || start < scrolled.offset {
            start
        } else if end + pinned_h > scrolled.offset + shown {
            end + pinned_h - shown
        } else {
            scrolled.offset
        };
        let clamped = target.clamp(0.0, scrolled.most);
        if was_laid && (clamped - scrolled.offset).abs() > 0.5 {
            let spring = if sight { Spring::QUICK } else { Spring::SMOOTH };
            scrolled.glide_to_spring(clamped, None, spring, Instant::now());
        } else {
            scrolled.offset = clamped;
            if !was_laid
                || scrolled
                    .glide
                    .is_some_and(|glide| (glide.to - clamped).abs() > 0.5)
            {
                scrolled.glide = None;
            }
        }
        place_scrolled(scrolled, content, whole, length, typesetter);
        for _ in 0..2 {
            if !content.take_lazy_resized() {
                break;
            }
            length =
                (content.measure(scrolled.axis, Some(across), typesetter).1 + pinned_h).max(shown);
            scrolled.most = length - shown;
            scrolled.offset = scrolled.offset.clamp(0.0, scrolled.most);
            if let Some(glide) = &mut scrolled.glide {
                glide.to = scrolled.offset;
            }
            place_scrolled(scrolled, content, whole, length, typesetter);
        }
        scrolled.record_laid();
    }
}

fn rest(scrolled: &mut Scrolled, shown: f32, was_offset: f32) {
    let last = (scrolled.most / shown.max(1.0)).round() as usize;
    let Some(paged) = &mut scrolled.paged else {
        return;
    };
    let laid = std::mem::replace(&mut paged.laid, true);
    if std::mem::take(&mut paged.turning) {
        paged.page = paged.asked.min(last);
        paged.told = paged.page;
        let to = paged.page as f32 * shown;
        if laid {
            if scrolled
                .glide
                .is_some_and(|glide| (glide.to - to).abs() < 0.5)
            {
                scrolled.offset = to;
            } else {
                if scrolled.glide.is_none() {
                    scrolled.offset = was_offset;
                }
                scrolled.glide_to(to, None, Instant::now());
            }
        } else {
            scrolled.offset = to;
            scrolled.glide = None;
        }
        return;
    }
    let prev = paged.page;
    paged.page = paged.page.min(last);
    // Where a finger left them is theirs until they are let go of.
    if !paged.held && scrolled.glide.is_none() {
        let to = paged.page as f32 * shown;
        if laid && paged.page != prev {
            scrolled.offset = was_offset;
            scrolled.glide_to(to, None, Instant::now());
        } else {
            scrolled.offset = to;
        }
    }
}

fn place_scrolled<M>(
    scrolled: &Scrolled,
    content: &mut Node<M>,
    whole: Place,
    length: f32,
    typesetter: &mut Typesetter,
) {
    let shown = match scrolled.axis {
        Axis::Across => whole.width,
        Axis::Down => whole.height,
    };
    let (start, end) = scrolled
        .glide
        .map_or((scrolled.offset, scrolled.offset), |glide| glide.span());
    let pinned_h = scrolled.pinned_height;
    content.window = Some((
        scrolled.axis,
        (start - pinned_h).max(0.0),
        (end + shown - pinned_h).max(0.0),
    ));
    // Moved by whole pixels, so that what is in it stays sharp.
    let moved = -scrolled.offset.round();
    let place = match scrolled.axis {
        Axis::Across => Place {
            x: moved,
            width: length,
            ..whole
        },
        Axis::Down => Place {
            y: pinned_h + moved,
            height: (length - pinned_h).max(0.0),
            ..whole
        },
    };
    content.allocate(place, typesetter);
}

/// Makes the cells of `lazy` in `window`, or all of them without one, as
/// `children`, kept in the order of their indices but for the raised one,
/// last so that it is drawn over the rest; those it no longer shows go to
/// `dropped`, and those kept are made again from a new description.
pub(super) fn lay_out_cells<M>(
    lazy: &mut Lazy<M>,
    children: &mut Vec<Node<M>>,
    dropped: &mut Vec<Node<M>>,
    window: Option<(Axis, f32, f32)>,
) {
    let rows = lazy.count.div_ceil(lazy.laid_columns);
    let (first, last) = match window {
        Some((Axis::Down, start, end)) => {
            let row = lazy.cell[1] + lazy.spacing[1];
            let first = (start / row).floor().max(0.0) as usize;
            let last = (end / row).ceil().max(0.0) as usize;
            (first.min(rows), last.min(rows))
        }
        _ => (0, rows),
    };
    let wanted = first * lazy.laid_columns..(last * lazy.laid_columns).min(lazy.count);
    let (mut kept, left): (Vec<_>, Vec<_>) = lazy
        .built
        .drain(..)
        .zip(children.drain(..))
        .partition(|(at, _)| wanted.contains(at));
    kept.sort_by_key(|(at, _)| *at);
    dropped.extend(left.into_iter().map(|(_, node)| node));
    let rebuild = std::mem::take(&mut lazy.rebuild);
    let mut kept = kept.into_iter().peekable();
    for at in wanted {
        let node = match kept.next_if(|(index, _)| *index == at) {
            Some((_, mut node)) => {
                if rebuild {
                    node.update((lazy.build)(at), dropped);
                }
                node
            }
            None => Node::new((lazy.build)(at)),
        };
        lazy.built.push(at);
        children.push(node);
    }
    if let Some(raised) = lazy.built.iter().position(|&at| Some(at) == lazy.raised) {
        let at = lazy.built.remove(raised);
        let node = children.remove(raised);
        lazy.built.push(at);
        children.push(node);
    }
    lazy.laid_window = window.map(|(axis, start, end)| (axis, start.to_bits(), end.to_bits()));
    lazy.laid_raised = lazy.raised;
}

/// Builds visible rows of a variable-height [`LazyRows`], caches their measured
/// heights at `width`, and allocates them at their cumulative y offsets.
pub(super) fn lay_out_rows<M>(
    lazy: &mut LazyRows<M>,
    children: &mut Vec<Node<M>>,
    dropped: &mut Vec<Node<M>>,
    window: Option<(Axis, f32, f32)>,
    width: f32,
    typesetter: &mut Typesetter,
) {
    if lazy.laid_width != Some(width.to_bits()) {
        lazy.clear_heights();
        lazy.laid_width = Some(width.to_bits());
    }
    let wanted = match window {
        Some((Axis::Down, start, end)) => lazy.visible_range(start, end),
        _ => 0..lazy.count,
    };
    let (mut kept, left): (Vec<_>, Vec<_>) = lazy
        .built
        .drain(..)
        .zip(children.drain(..))
        .partition(|(at, _)| wanted.contains(at));
    kept.sort_by_key(|(at, _)| *at);
    dropped.extend(left.into_iter().map(|(_, node)| node));
    let rebuild = std::mem::take(&mut lazy.rebuild);
    let mut kept = kept.into_iter().peekable();
    for at in wanted {
        let mut node = match kept.next_if(|(index, _)| *index == at) {
            Some((_, mut node)) => {
                if rebuild {
                    node.update((lazy.build)(at), dropped);
                }
                node
            }
            None => Node::new((lazy.build)(at)),
        };
        let h = node.measure(Axis::Down, Some(width), typesetter).1;
        lazy.set_height(at, h);
        lazy.built.push(at);
        children.push(node);
    }
    if let Some(&first) = lazy.built.first() {
        let mut y = lazy.offset_of(first);
        for (child, &at) in children.iter_mut().zip(&lazy.built) {
            let height = lazy.row_height(at);
            child.allocate(
                Place {
                    x: 0.0,
                    y,
                    width,
                    height,
                },
                typesetter,
            );
            y += height + lazy.spacing;
        }
    }
    lazy.laid_window = window.map(|(axis, start, end)| (axis, start.to_bits(), end.to_bits()));
}

impl<M> Node<M> {
    pub(super) fn take_lazy_resized(&mut self) -> bool {
        if !self.holds.lazy_list {
            return false;
        }
        let mut resized = match &mut self.shown {
            Shown::LazyList(lazy) => std::mem::take(&mut lazy.heights_changed),
            Shown::Scroll(_) => return false,
            _ => false,
        };
        for child in &mut self.children {
            resized |= child.take_lazy_resized();
        }
        if resized {
            self.measured.clear();
        }
        resized
    }
}
