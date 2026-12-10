//! Reorderable lists: drag a row by its grip handle to lift it off the block,
//! spring-shuffle neighbors around a clean recessed slot, auto-scroll at
//! scroll edges, and drop into a new position or container row.

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::Hash;
use std::rc::Rc;

use meridian_motion::Spring;
use meridian_style::Scheme;

use crate::{
    Align, Cursor, Drag, DragPhase, Insets, IntoView, Paint, Placed, View, Widget, WidgetAccess,
    WidgetInput, WidgetLayout, WidgetLook, WidgetMotion,
    controls::{LIST_RADIUS, cast},
    paint,
    rows::{ROW_SIDES, row_height},
    view::{column, empty, icon},
};

pub(crate) const LIFT_SCALE: f32 = 1.015;
/// Horizontal slack beyond a card's sides before a drag leaves the list.
const HORIZONTAL_SLACK: f32 = 48.0;
const SLOT_FILL: f32 = 0.04;
const HANDLE_ICON: f32 = 16.0;
const HANDLE_OPACITY: f32 = 0.45;
const HANDLE_SLOP: f32 = 8.0;

/// Standard leading grip handle for reorderable rows.
#[track_caller]
pub fn drag_handle<M>() -> View<M> {
    icon("list-drag-handle-symbolic", HANDLE_ICON)
        .opacity(HANDLE_OPACITY)
        .drag_handle()
        .cursor(Cursor::Grab)
        .hit_slop(Insets::all(HANDLE_SLOP))
        .into()
}

/// Events routed from reorderable rows and cards into [`Reorder::update`].
///
/// [`Reorder::card`] records row and group geometry automatically; construct
/// [`ReorderEvent::RowPlaced`] and [`ReorderEvent::GroupPlaced`] only when
/// driving [`Reorder`] from a custom manual layout.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub enum ReorderEvent<K> {
    /// Manual-layout hook reporting a row's bounding box; [`Reorder::card`] tracks this internally.
    RowPlaced(K, Placed),
    /// Manual-layout hook reporting a group card's bounding box; [`Reorder::card`] tracks this internally.
    GroupPlaced(usize, Placed),
    /// Handle drag movement or completion forwarded from a reorderable group.
    Dragged(Drag),
}

/// One item in a reorderable group, describing whether it can move and
/// whether another item can be dropped onto its body.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReorderItem<K> {
    pub id: K,
    pub movable: bool,
    pub accepts_into: bool,
}

impl<K> ReorderItem<K> {
    /// A movable row that reorders before or after its neighbors.
    pub fn movable(id: K) -> Self {
        Self {
            id,
            movable: true,
            accepts_into: false,
        }
    }

    /// A non-movable row (such as a locked header or pinned prefix item).
    pub fn pinned(id: K) -> Self {
        Self {
            id,
            movable: false,
            accepts_into: false,
        }
    }

    /// A movable container row that also accepts drops onto its middle band
    /// when `accepts_into` is true for the active drag.
    pub fn container(id: K, accepts_into: bool) -> Self {
        Self {
            id,
            movable: true,
            accepts_into,
        }
    }
}

/// Where a dragged row is aimed or landed.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReorderTarget<K> {
    /// Inserted at `index` among the non-dragged items of `group`.
    Slot { group: usize, index: usize },
    /// Dropped onto the body of container item `K`.
    Into(K),
}

/// Completed reorder returned by [`Reorder::update`] when the drag ends on a
/// valid target.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReorderDrop<K> {
    pub item: K,
    pub from_group: usize,
    pub target: ReorderTarget<K>,
}

#[derive(Debug, Clone)]
struct ActiveDrag<K> {
    item: K,
    from_group: usize,
    from_index: usize,
    grab_offset_y: f32,
    pointer: (f32, f32),
    x: f32,
    width: f32,
    height: f32,
    target: Option<ReorderTarget<K>>,
}

#[derive(Debug, Clone)]
struct ReorderLayout<K> {
    rows: HashMap<K, Placed>,
    groups: Vec<Option<Placed>>,
}

impl<K> Default for ReorderLayout<K> {
    fn default() -> Self {
        Self {
            rows: HashMap::new(),
            groups: Vec::new(),
        }
    }
}

/// Controller for handle-dragged row reordering with live spring shuffle,
/// across one or more grouped cards.
#[derive(Debug, Clone)]
pub struct Reorder<K> {
    layout: Rc<RefCell<ReorderLayout<K>>>,
    dragging: Option<ActiveDrag<K>>,
}

impl<K> Default for Reorder<K> {
    fn default() -> Self {
        Self {
            layout: Rc::new(RefCell::new(ReorderLayout::default())),
            dragging: None,
        }
    }
}

impl<K: Clone + Eq + Hash> Reorder<K> {
    /// Creates an idle reorder controller with no active drag.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The item currently lifted and dragged, if any.
    #[must_use]
    pub fn dragging(&self) -> Option<&K> {
        self.dragging.as_ref().map(|drag| &drag.item)
    }

    /// Current live target while dragging, if over a valid slot or container.
    #[must_use]
    pub fn target(&self) -> Option<&ReorderTarget<K>> {
        self.dragging.as_ref().and_then(|drag| drag.target.as_ref())
    }

    /// Cancels an active drag without emitting a drop.
    pub fn cancel(&mut self) {
        self.dragging = None;
    }

    /// Processes a [`ReorderEvent`] against a single flat list of movable item
    /// keys, delegating to [`Self::update`].
    pub fn update_list(&mut self, event: &ReorderEvent<K>, items: &[K]) -> Option<ReorderDrop<K>> {
        let group: Vec<ReorderItem<K>> = items.iter().cloned().map(ReorderItem::movable).collect();
        self.update(event, &[group])
    }

    /// Processes a [`ReorderEvent`] against the current `groups` layout.
    /// Returns [`Some`] with a [`ReorderDrop`] when a drag ends on a valid target.
    pub fn update(
        &mut self,
        event: &ReorderEvent<K>,
        groups: &[Vec<ReorderItem<K>>],
    ) -> Option<ReorderDrop<K>> {
        match event {
            ReorderEvent::RowPlaced(id, place) => {
                let changed =
                    self.layout.borrow_mut().rows.insert(id.clone(), *place) != Some(*place);
                if let Some(active) = &mut self.dragging {
                    if active.item == *id {
                        active.width = place.width;
                        active.height = place.height;
                    } else if changed {
                        self.recompute_target(groups);
                    }
                }
                None
            }
            ReorderEvent::GroupPlaced(group, place) => {
                {
                    let mut layout = self.layout.borrow_mut();
                    if layout.groups.len() <= *group {
                        layout.groups.resize(*group + 1, None);
                    }
                    layout.groups[*group] = Some(*place);
                }
                if self.dragging.is_some() {
                    self.recompute_target(groups);
                }
                None
            }
            ReorderEvent::Dragged(drag) => match drag.phase {
                DragPhase::Began => {
                    self.begin(drag, groups);
                    None
                }
                DragPhase::Moved => {
                    if let Some(active) = &mut self.dragging {
                        active.pointer = (drag.x, drag.y);
                        self.recompute_target(groups);
                    }
                    None
                }
                DragPhase::Ended => self.finish(groups),
                DragPhase::Refused => {
                    self.dragging = None;
                    None
                }
            },
        }
    }

    fn begin(&mut self, drag: &Drag, groups: &[Vec<ReorderItem<K>>]) {
        let (start_x, start_y) = (drag.x - drag.dx, drag.y - drag.dy);
        let found = {
            let layout = self.layout.borrow();
            groups.iter().enumerate().find_map(|(group_idx, items)| {
                items.iter().enumerate().find_map(|(item_idx, item)| {
                    if !item.movable {
                        return None;
                    }
                    let place = *layout.rows.get(&item.id)?;
                    let hit = (place.x..=place.x + place.width).contains(&start_x)
                        && (place.y..=place.y + place.height).contains(&start_y);
                    hit.then_some((group_idx, item_idx, item.id.clone(), place))
                })
            })
        };
        let Some((from_group, from_index, item, place)) = found else {
            return;
        };
        let grab_offset_y = (start_y - place.y).clamp(0.0, place.height);
        self.dragging = Some(ActiveDrag {
            item,
            from_group,
            from_index,
            grab_offset_y,
            pointer: (drag.x, drag.y),
            x: place.x,
            width: place.width,
            height: place.height,
            target: Some(ReorderTarget::Slot {
                group: from_group,
                index: from_index,
            }),
        });
        self.recompute_target(groups);
    }

    fn finish(&mut self, groups: &[Vec<ReorderItem<K>>]) -> Option<ReorderDrop<K>> {
        self.recompute_target(groups);
        let active = self.dragging.take()?;
        let target = active.target?;
        if matches!(
            &target,
            ReorderTarget::Slot { group, index }
                if *group == active.from_group && *index == active.from_index
        ) {
            return None;
        }
        Some(ReorderDrop {
            item: active.item,
            from_group: active.from_group,
            target,
        })
    }

    fn nearest_group(
        &self,
        groups: &[Vec<ReorderItem<K>>],
        active: &ActiveDrag<K>,
        lifted_mid_y: f32,
        default_h: f32,
    ) -> Option<(usize, f32)> {
        let layout = self.layout.borrow();
        let mut rest_heights: Vec<f32> = Vec::with_capacity(groups.len());
        let mut holder: Option<(usize, Placed, f32)> = None;
        for (group_idx, items) in groups.iter().enumerate() {
            let mut h = 0.0_f32;
            let mut count = 0_usize;
            for item in items {
                if item.id == active.item {
                    continue;
                }
                if count > 0 {
                    h += 1.0;
                }
                h += layout.rows.get(&item.id).map_or(default_h, |p| p.height);
                count += 1;
            }
            rest_heights.push(h);
            if let Some(Some(gp)) = layout.groups.get(group_idx) {
                let diff = gp.height - h;
                if diff >= active.height * 0.5 && holder.is_none_or(|(_, _, best)| diff > best) {
                    holder = Some((group_idx, *gp, diff));
                }
            }
        }

        let pointer_x = active.pointer.0;
        let mut best: Option<(usize, f32, f32)> = None;
        for (group_idx, _) in groups.iter().enumerate() {
            let Some(Some(gp)) = layout.groups.get(group_idx) else {
                continue;
            };
            if pointer_x < gp.x - HORIZONTAL_SLACK || pointer_x > gp.x + gp.width + HORIZONTAL_SLACK
            {
                continue;
            }
            let top = if let Some((holder_idx, hp, extra)) = holder
                && group_idx != holder_idx
                && gp.y > hp.y
                && gp.x < hp.x + hp.width
                && hp.x < gp.x + gp.width
            {
                gp.y - extra
            } else {
                gp.y
            };
            let bottom = top + rest_heights[group_idx];
            let dist = (top - lifted_mid_y).max(lifted_mid_y - bottom).max(0.0);
            if best.is_none_or(|(_, best_dist, _)| dist < best_dist) {
                best = Some((group_idx, dist, top));
            }
        }
        best.map(|(idx, _, top)| (idx, top))
    }

    fn recompute_target(&mut self, groups: &[Vec<ReorderItem<K>>]) {
        let Some(active) = &self.dragging else {
            return;
        };
        let lifted_mid_y = active.pointer.1 - active.grab_offset_y + active.height / 2.0;
        let default_h = row_height();

        let Some((group_idx, group_top)) =
            self.nearest_group(groups, active, lifted_mid_y, default_h)
        else {
            if let Some(active) = &mut self.dragging {
                active.target = None;
            }
            return;
        };

        let layout = self.layout.borrow();
        let items = &groups[group_idx];
        let remaining: Vec<&ReorderItem<K>> =
            items.iter().filter(|item| item.id != active.item).collect();

        // Walk unshifted rest spans from the group's normalized top edge so
        // sibling shuffle animations never cause target oscillation.
        let mut cursor_y = group_top;
        let mut pinned_prefix = 0_usize;
        let mut seen_movable = false;
        let mut rest_spans: Vec<(f32, f32, &ReorderItem<K>)> = Vec::with_capacity(remaining.len());
        for item in &remaining {
            if !seen_movable && !item.movable {
                pinned_prefix += 1;
            } else {
                seen_movable = true;
            }
            let h = layout.rows.get(&item.id).map_or(default_h, |p| p.height);
            rest_spans.push((cursor_y, h, item));
            cursor_y += h + 1.0;
        }

        let mut next_target = None;
        for &(_, _, item) in &rest_spans {
            if item.accepts_into
                && let Some(drawn) = layout.rows.get(&item.id)
            {
                let band_top = drawn.y + drawn.height * 0.25;
                let band_bottom = drawn.y + drawn.height * 0.75;
                if lifted_mid_y >= band_top && lifted_mid_y <= band_bottom {
                    next_target = Some(ReorderTarget::Into(item.id.clone()));
                    break;
                }
            }
        }
        drop(layout);

        if next_target.is_none() {
            // Threshold for crossing remaining row `k` of height `h` with a
            // dragged row of height `active.height` is the midpoint of their
            // combined span `base_k + midpoint(active.height, h)`.
            let dragged_h = active.height;
            let slot_index = rest_spans
                .iter()
                .enumerate()
                .skip(pinned_prefix)
                .find_map(|(idx, &(base, h, _))| {
                    (lifted_mid_y < base + f32::midpoint(dragged_h, h)).then_some(idx)
                })
                .unwrap_or(rest_spans.len())
                .max(pinned_prefix);
            next_target = Some(ReorderTarget::Slot {
                group: group_idx,
                index: slot_index,
            });
        }

        if let Some(active) = &mut self.dragging {
            active.target = next_target;
        }
    }

    /// Renders one reorderable group card. Rows omit the actively dragged item,
    /// spring-shuffle around a recessed drop slot, highlight container targets,
    /// and report live placement and handle drags through `on_event`.
    #[track_caller]
    pub fn card<M: 'static>(
        &self,
        group: usize,
        items: impl IntoIterator<Item = (K, impl IntoView<M>)>,
        on_event: impl Fn(ReorderEvent<K>) -> M + 'static,
    ) -> View<M>
    where
        K: 'static,
    {
        let dragged = self.dragging.as_ref();
        let active_slot = dragged.and_then(|d| match &d.target {
            Some(ReorderTarget::Slot { group: g, index }) if *g == group => Some(*index),
            None if d.from_group == group => Some(d.from_index),
            _ => None,
        });
        let into_target = dragged.and_then(|d| match &d.target {
            Some(ReorderTarget::Into(id)) => Some(id),
            _ => None,
        });

        let mut visible: Vec<View<M>> = Vec::new();
        for (id, row) in items {
            let row: View<M> = row.into();
            if dragged.is_some_and(|d| d.item == id) {
                continue;
            }
            let highlighted = into_target.is_some_and(|target| *target == id);
            let layout = Rc::clone(&self.layout);
            let row_id = id.clone();
            let mut row = row
                .on_placed_run(move |place| {
                    layout.borrow_mut().rows.insert(row_id.clone(), place);
                })
                .animate(Spring::SWIFT)
                .key(("reorder-row", id));
            if highlighted {
                row = row.background(paint::ACCENT_SOFT);
            }
            visible.push(row);
        }

        let slot_pos = if let (Some(d), Some(at)) = (dragged, active_slot) {
            let at = at.min(visible.len());
            let slot: View<M> = crate::overlay![empty().margin(Insets::x(ROW_SIDES))]
                .min_size(0.0, d.height)
                .background(Paint::Foreground(SLOT_FILL))
                .key(("reorder-slot", d.item.clone()))
                .into();
            visible.insert(at, slot);
            Some(at)
        } else {
            None
        };

        let count = visible.len();
        let last = count.saturating_sub(1);
        let mut lined: Vec<View<M>> = Vec::with_capacity(count.saturating_mul(2));
        for (at, row) in visible.into_iter().enumerate() {
            if at > 0 && slot_pos != Some(at) && slot_pos != Some(at - 1) {
                lined.push(
                    empty()
                        .min_size(0.0, 1.0)
                        .background(paint::LIST_SEPARATOR)
                        .hidden_from_access()
                        .key(("reorder-sep", at)),
                );
            }
            let top = if at == 0 { LIST_RADIUS } else { 0.0 };
            let bottom = if at == last { LIST_RADIUS } else { 0.0 };
            lined.push(row.radii([top, top, bottom, bottom]));
        }
        if lined.is_empty() {
            lined.push(empty().margin(Insets::x(ROW_SIDES)));
        }

        let layout = Rc::clone(&self.layout);
        let on_drag = on_event;
        let has_rows = count > 0;
        let card: View<M> = View::from(column(lined))
            .radius(LIST_RADIUS)
            .clip()
            .styled(move |look, style| {
                if has_rows {
                    look.fill = Some(style.list.background.into());
                    look.border = Some((1.0, style.card.rim.into()));
                    if style.shadows_enabled {
                        look.box_shadow = Some(cast(style.list.shadow));
                    }
                }
            })
            .on_placed_run(move |place| {
                let mut layout = layout.borrow_mut();
                if layout.groups.len() <= group {
                    layout.groups.resize(group + 1, None);
                }
                layout.groups[group] = Some(place);
            })
            .on_drag_by_handle(move |drag| on_drag(ReorderEvent::Dragged(drag)));
        card
    }

    /// The lifted row floating over the window while a drag is active. Place
    /// this in the window's overlay layer ([`Body::over`](crate::Body::over)
    /// or equivalent).
    #[track_caller]
    pub fn lifted<M: 'static>(&self, build_row: impl FnOnce(&K) -> View<M>) -> Option<View<M>> {
        let active = self.dragging.as_ref()?;
        let row = build_row(&active.item).radius(LIST_RADIUS);
        let y = active.pointer.1 - active.grab_offset_y;
        let card: View<M> = View::from(crate::overlay![row])
            .min_size(active.width, active.height)
            .max_width(active.width)
            .radius(LIST_RADIUS)
            .clip()
            .styled(|look, style| {
                let fill = match style.scheme {
                    Scheme::Light => style.list.background,
                    Scheme::Dark => style.overlay.background,
                };
                look.fill = Some(fill.into());
                look.border = Some((1.0, style.card.rim.into()));
                if style.shadows_enabled {
                    look.box_shadow = Some(cast(style.shadows.card));
                }
            })
            .scale(LIFT_SCALE)
            .animate(Spring::SWIFT);
        let lifted: View<M> = View::from(crate::overlay![card])
            .inert()
            .align(Align::Start, Align::Start)
            .position(active.x, y)
            .key("reorder-lifted");
        Some(lifted)
    }
}

#[cfg(test)]
mod tests {
    use super::{Reorder, ReorderDrop, ReorderEvent, ReorderItem, ReorderTarget};
    use crate::view::{Drag, DragPhase, Finger, Modifiers, Placed};

    fn placed(x: f32, y: f32, h: f32) -> Placed {
        Placed {
            x,
            y,
            width: 300.0,
            height: h,
        }
    }

    fn drag(phase: DragPhase, x: f32, y: f32, dx: f32, dy: f32) -> Drag {
        Drag {
            finger: Finger::Pointer,
            phase,
            dx,
            dy,
            x,
            y,
            vx: 0.0,
            vy: 0.0,
            keys: Modifiers::default(),
        }
    }

    #[test]
    fn dragging_a_row_past_neighbours_updates_slot_and_emits_drop() {
        let mut reorder = Reorder::new();
        let groups = vec![vec![
            ReorderItem::movable("a"),
            ReorderItem::movable("b"),
            ReorderItem::movable("c"),
        ]];
        reorder.update(
            &ReorderEvent::GroupPlaced(0, placed(100.0, 50.0, 152.0)),
            &groups,
        );
        reorder.update(
            &ReorderEvent::RowPlaced("a", placed(100.0, 50.0, 50.0)),
            &groups,
        );
        reorder.update(
            &ReorderEvent::RowPlaced("b", placed(100.0, 101.0, 50.0)),
            &groups,
        );
        reorder.update(
            &ReorderEvent::RowPlaced("c", placed(100.0, 152.0, 50.0)),
            &groups,
        );

        assert_eq!(
            reorder.update(
                &ReorderEvent::Dragged(drag(DragPhase::Began, 116.0, 75.0, 0.0, 0.0)),
                &groups
            ),
            None
        );
        assert_eq!(reorder.dragging(), Some(&"a"));
        assert_eq!(
            reorder.target(),
            Some(&ReorderTarget::Slot { group: 0, index: 0 })
        );

        // Move past "b"'s swap threshold (50 + 50 = 100) and "c"'s (101 + 50 = 151).
        reorder.update(
            &ReorderEvent::Dragged(drag(DragPhase::Moved, 116.0, 160.0, 0.0, 85.0)),
            &groups,
        );
        assert_eq!(
            reorder.target(),
            Some(&ReorderTarget::Slot { group: 0, index: 2 })
        );

        let dropped = reorder.update(
            &ReorderEvent::Dragged(drag(DragPhase::Ended, 116.0, 160.0, 0.0, 85.0)),
            &groups,
        );
        assert_eq!(
            dropped,
            Some(ReorderDrop {
                item: "a",
                from_group: 0,
                target: ReorderTarget::Slot { group: 0, index: 2 },
            })
        );
        assert!(reorder.dragging().is_none());
    }

    #[test]
    fn pinned_prefix_prevents_dropping_above_locked_rows() {
        let mut reorder = Reorder::new();
        let groups = vec![vec![
            ReorderItem::pinned("master"),
            ReorderItem::movable("mod-a"),
            ReorderItem::movable("mod-b"),
        ]];
        reorder.update(
            &ReorderEvent::GroupPlaced(0, placed(0.0, 0.0, 152.0)),
            &groups,
        );
        reorder.update(
            &ReorderEvent::RowPlaced("master", placed(0.0, 0.0, 50.0)),
            &groups,
        );
        reorder.update(
            &ReorderEvent::RowPlaced("mod-a", placed(0.0, 51.0, 50.0)),
            &groups,
        );
        reorder.update(
            &ReorderEvent::RowPlaced("mod-b", placed(0.0, 102.0, 50.0)),
            &groups,
        );

        // Grabbing a pinned row starts nothing.
        reorder.update(
            &ReorderEvent::Dragged(drag(DragPhase::Began, 16.0, 20.0, 0.0, 0.0)),
            &groups,
        );
        assert!(reorder.dragging().is_none());

        // Dragging "mod-b" all the way to the top clamps to index 1 (after "master").
        reorder.update(
            &ReorderEvent::Dragged(drag(DragPhase::Began, 16.0, 125.0, 0.0, 0.0)),
            &groups,
        );
        reorder.update(
            &ReorderEvent::Dragged(drag(DragPhase::Moved, 16.0, 5.0, 0.0, -120.0)),
            &groups,
        );
        assert_eq!(
            reorder.target(),
            Some(&ReorderTarget::Slot { group: 0, index: 1 })
        );
    }

    #[test]
    fn container_middle_band_targets_into_and_scroll_updates_slots() {
        let mut reorder = Reorder::new();
        let groups = vec![vec![
            ReorderItem::container("group-1", true),
            ReorderItem::movable("mod-1"),
        ]];
        reorder.update(
            &ReorderEvent::GroupPlaced(0, placed(0.0, 100.0, 101.0)),
            &groups,
        );
        reorder.update(
            &ReorderEvent::RowPlaced("group-1", placed(0.0, 100.0, 50.0)),
            &groups,
        );
        reorder.update(
            &ReorderEvent::RowPlaced("mod-1", placed(0.0, 151.0, 50.0)),
            &groups,
        );

        reorder.update(
            &ReorderEvent::Dragged(drag(DragPhase::Began, 16.0, 176.0, 0.0, 0.0)),
            &groups,
        );
        // Middle of group-1 is at y = 125 (band 112.5..137.5).
        reorder.update(
            &ReorderEvent::Dragged(drag(DragPhase::Moved, 16.0, 125.0, 0.0, -51.0)),
            &groups,
        );
        assert_eq!(reorder.target(), Some(&ReorderTarget::Into("group-1")));

        // After the page scrolls down 50 px, group-1 shifts to y = 50 (band 62.5..87.5),
        // so the same pointer y = 125 is now past group-1 (slot 1).
        reorder.update(
            &ReorderEvent::GroupPlaced(0, placed(0.0, 50.0, 101.0)),
            &groups,
        );
        reorder.update(
            &ReorderEvent::RowPlaced("group-1", placed(0.0, 50.0, 50.0)),
            &groups,
        );
        assert_eq!(
            reorder.target(),
            Some(&ReorderTarget::Slot { group: 0, index: 1 })
        );
    }

    #[test]
    fn cross_group_drag_lands_in_empty_target_group() {
        let mut reorder = Reorder::new();
        let groups = vec![vec![ReorderItem::movable("clock")], vec![]];
        reorder.update(
            &ReorderEvent::GroupPlaced(0, placed(0.0, 50.0, 50.0)),
            &groups,
        );
        reorder.update(
            &ReorderEvent::RowPlaced("clock", placed(0.0, 50.0, 50.0)),
            &groups,
        );
        reorder.update(
            &ReorderEvent::GroupPlaced(1, placed(0.0, 180.0, 50.0)),
            &groups,
        );

        reorder.update(
            &ReorderEvent::Dragged(drag(DragPhase::Began, 16.0, 75.0, 0.0, 0.0)),
            &groups,
        );
        reorder.update(
            &ReorderEvent::Dragged(drag(DragPhase::Moved, 16.0, 200.0, 0.0, 125.0)),
            &groups,
        );
        let dropped = reorder.update(
            &ReorderEvent::Dragged(drag(DragPhase::Ended, 16.0, 200.0, 0.0, 125.0)),
            &groups,
        );
        assert_eq!(
            dropped,
            Some(ReorderDrop {
                item: "clock",
                from_group: 0,
                target: ReorderTarget::Slot { group: 1, index: 0 },
            })
        );
    }

    #[test]
    fn stacked_groups_normalize_vertical_shift_when_dragging_across_middle_group() {
        let mut reorder = Reorder::new();
        let groups = vec![
            vec![ReorderItem::movable("search"), ReorderItem::movable("ws")],
            vec![ReorderItem::movable("clock")],
            vec![ReorderItem::movable("tray")],
        ];
        // Group 0: y=100..201 (2 rows), gap 40, Group 1: y=241..291, gap 40, Group 2: y=331..381.
        reorder.update(
            &ReorderEvent::GroupPlaced(0, placed(0.0, 100.0, 101.0)),
            &groups,
        );
        reorder.update(
            &ReorderEvent::RowPlaced("search", placed(0.0, 100.0, 50.0)),
            &groups,
        );
        reorder.update(
            &ReorderEvent::RowPlaced("ws", placed(0.0, 151.0, 50.0)),
            &groups,
        );
        reorder.update(
            &ReorderEvent::GroupPlaced(1, placed(0.0, 241.0, 50.0)),
            &groups,
        );
        reorder.update(
            &ReorderEvent::RowPlaced("clock", placed(0.0, 241.0, 50.0)),
            &groups,
        );
        reorder.update(
            &ReorderEvent::GroupPlaced(2, placed(0.0, 331.0, 50.0)),
            &groups,
        );
        reorder.update(
            &ReorderEvent::RowPlaced("tray", placed(0.0, 331.0, 50.0)),
            &groups,
        );

        // Grab "search" at its vertical center (y = 125) and move directly to
        // tray.y - row_step + 8 = 331 - 51 + 8 = 288 (top of group 2 once group 0 shrinks).
        reorder.update(
            &ReorderEvent::Dragged(drag(DragPhase::Began, 16.0, 125.0, 0.0, 0.0)),
            &groups,
        );
        reorder.update(
            &ReorderEvent::Dragged(drag(DragPhase::Moved, 16.0, 288.0, 0.0, 163.0)),
            &groups,
        );
        assert_eq!(
            reorder.target(),
            Some(&ReorderTarget::Slot { group: 2, index: 0 })
        );
    }

    #[test]
    fn card_records_layout_without_emitting_messages() {
        use crate::WidgetLayout;
        use crate::tree::{Node, Place};
        use meridian_text::Typesetter;

        let mut reorder = Reorder::new();
        let view = reorder.card(
            0,
            [
                ("a", crate::empty().min_size(200.0, 44.0)),
                ("b", crate::empty().min_size(200.0, 44.0)),
            ],
            |event| event,
        );
        let mut node = Node::new(view);
        node.allocate(
            Place {
                x: 0.0,
                y: 0.0,
                width: 200.0,
                height: 200.0,
            },
            &mut Typesetter::default(),
        );
        let mut told = Vec::new();
        node.tell_laid_out(&mut told);
        assert!(
            told.is_empty(),
            "card layout should not emit component messages, got {}",
            told.len()
        );

        let groups = vec![vec![ReorderItem::movable("a"), ReorderItem::movable("b")]];
        reorder.update(
            &ReorderEvent::Dragged(drag(DragPhase::Began, 16.0, 20.0, 0.0, 0.0)),
            &groups,
        );
        assert_eq!(reorder.dragging(), Some(&"a"));
    }
}
