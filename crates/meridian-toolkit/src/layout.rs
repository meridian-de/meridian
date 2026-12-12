//! Laying views out: each asked how much room it takes, then given its
//! place, a width first and the height it takes at that width.

mod centred;
mod containers;
pub(crate) mod form;
mod measure;
mod scrolled;
#[cfg(test)]
#[expect(
    clippy::allow_attributes,
    reason = "float_cmp in tests differs across clippy versions"
)]
#[allow(clippy::float_cmp, reason = "layout on whole pixels gives exact sizes")]
mod tests;
pub(crate) mod text;

pub(crate) use self::text::LabelKey;

use std::cell::Cell as Shared;

use meridian_text::Typesetter;

use self::{
    containers::{Grows, Lines, column_width, edges, in_columns, share, spanned, wrap_places},
    scrolled::{lay_out_cells, lay_out_rows, lay_out_scrolled},
};
use crate::{
    tree::{Node, Place, Shown},
    view::{Align, Axis, Corner, Insets, Key, Slide, When},
};

const MEASURES: usize = 4;

const SPINNER: f32 = 16.0;

/// How fast a line slides in a marquee too narrow for it, in logical
/// pixels a second, and how far past the marquee it reaches before it
/// slides.
const SLIDE_SPEED: f32 = 30.0;
const SLIDES_PAST: f32 = 0.5;

#[derive(Clone, Copy)]
enum ParentWindow {
    Direct,
    Clear,
    Clipped(Axis, f32, f32),
}

thread_local! {
    static SURFACE_WIDTH: Shared<f32> = const { Shared::new(f32::INFINITY) };
    static INHERITED_WINDOW: Shared<ParentWindow> = const { Shared::new(ParentWindow::Direct) };
    static LAYOUT_CHILDREN_CHANGED: Shared<bool> = const { Shared::new(false) };
}

struct WindowGuard(ParentWindow);

impl WindowGuard {
    fn set(next: ParentWindow) -> Self {
        Self(INHERITED_WINDOW.with(|slot| slot.replace(next)))
    }
}

impl Drop for WindowGuard {
    fn drop(&mut self) {
        INHERITED_WINDOW.with(|slot| slot.set(self.0));
    }
}

fn clip_window(window: Option<(Axis, f32, f32)>, place: Place) -> Option<(Axis, f32, f32)> {
    let (axis, start, end) = window?;
    let (origin, span) = match axis {
        Axis::Across => (place.x, place.width),
        Axis::Down => (place.y, place.height),
    };
    Some((
        axis,
        (start - origin).clamp(0.0, span),
        (end - origin).clamp(0.0, span),
    ))
}

fn surface_width() -> f32 {
    SURFACE_WIDTH.with(Shared::get)
}

fn shown_by_width(below: f32) -> Key {
    Key::of(if surface_width() < below {
        crate::view::NARROW
    } else {
        crate::view::WIDE
    })
}

fn index(axis: Axis) -> usize {
    match axis {
        Axis::Across => 0,
        Axis::Down => 1,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Restless {
    Clean,
    Updated,
    Relayout,
}

impl<M> Node<M> {
    pub(crate) fn allocate(&mut self, given: Place, typesetter: &mut Typesetter) {
        self.take_shape();
        if let Some(corner) = self.layout.corner {
            self.window = None;
            let _window = WindowGuard::set(ParentWindow::Clear);
            self.allocate_at(corner, given, typesetter);
            return;
        }
        let margin = self.layout.margin;
        let room = Place {
            x: given.x + margin.left,
            y: given.y + margin.top,
            width: (given.width - margin.along(Axis::Across)).max(0.0),
            height: (given.height - margin.along(Axis::Down)).max(0.0),
        };
        let [align_across, align_down] = self.layout.align;
        let (width, spare) = self.resolve_width(room.width, margin, align_across, typesetter);
        let height = self.resolve_height(room.height, width, margin, align_down, typesetter);
        let laid = match self.layout.cut {
            Some(_) => self
                .measure_padded(Axis::Down, Some(width), typesetter)
                .1
                .max(self.layout.least[1])
                .max(height),
            None => height,
        };
        let was = self.place;
        self.place = Place {
            x: room.x + spare + offset(align_across, room.width - width - 2.0 * spare),
            y: room.y + offset(align_down, room.height - height),
            width,
            height: laid,
        };
        match INHERITED_WINDOW.with(Shared::get) {
            ParentWindow::Direct => {
                if let Some((axis, start, end)) = self.window {
                    let moved = match axis {
                        Axis::Across => self.place.x - given.x,
                        Axis::Down => self.place.y - given.y,
                    };
                    self.window = Some((axis, start - moved, end - moved));
                }
            }
            ParentWindow::Clear => self.window = None,
            ParentWindow::Clipped(axis, start, end) => {
                self.window = clip_window(Some((axis, start, end)), self.place);
            }
        }
        self.lay_out_content(typesetter);
        self.place.height = height;
        if self.place != was {
            self.sent.subtree_clean = false;
        }
        if self.sent.index.is_some() && LAYOUT_CHILDREN_CHANGED.with(|flag| flag.replace(false)) {
            self.sent.invalidate_index();
        }
    }

    fn resolve_width(
        &mut self,
        room_width: f32,
        margin: Insets,
        align_across: Align,
        typesetter: &mut Typesetter,
    ) -> (f32, f32) {
        if let Some(share) = self.layout.share {
            return (room_width * share, 0.0);
        }
        if let Some((most, tightening)) = self.layout.clamp {
            let least = self.measure(Axis::Across, None, typesetter).0 - margin.along(Axis::Across);
            let width = clamped(room_width, least, most, tightening);
            let spare = if align_across == Align::Start {
                0.0
            } else {
                ((room_width - width) / 2.0).floor()
            };
            return (width, spare);
        }
        if align_across == Align::Fill {
            let width = match self.layout.most[0] {
                Some(most) => {
                    let least = self.measure(Axis::Across, None, typesetter).0;
                    room_width.min(most.max(least - margin.along(Axis::Across)))
                }
                None => room_width,
            };
            return (width, 0.0);
        }
        let natural = self.measure(Axis::Across, None, typesetter).1 - margin.along(Axis::Across);
        (natural.min(room_width), 0.0)
    }

    fn resolve_height(
        &mut self,
        room_height: f32,
        width: f32,
        margin: Insets,
        align_down: Align,
        typesetter: &mut Typesetter,
    ) -> f32 {
        if align_down == Align::Fill {
            return self
                .layout
                .cut
                .map_or(room_height, |cut| room_height.min(cut));
        }
        let for_width = width + margin.along(Axis::Across);
        (self.measure(Axis::Down, Some(for_width), typesetter).1 - margin.along(Axis::Down))
            .min(room_height)
    }

    fn allocate_at(&mut self, corner: Corner, given: Place, typesetter: &mut Typesetter) {
        let margin = self.layout.margin;
        let width = self
            .measure(Axis::Across, None, typesetter)
            .1
            .min(given.width);
        let height = self
            .measure(Axis::Down, Some(width), typesetter)
            .1
            .min(given.height);
        let Corner { at: (x, y), edge } = corner;
        let along = |at: f32, size: f32, room: f32| {
            let backward = at + size > room - edge && at - size >= edge;
            if backward {
                at - size
            } else {
                at.min(room - size - edge).max(edge)
            }
        };
        let was = self.place;
        self.place = Place {
            x: given.x + along(x, width, given.width) + margin.left,
            y: given.y + along(y, height, given.height) + margin.top,
            width: (width - margin.along(Axis::Across)).max(0.0),
            height: (height - margin.along(Axis::Down)).max(0.0),
        };
        self.lay_out_content(typesetter);
        if self.place != was {
            self.sent.subtree_clean = false;
        }
    }

    fn surface_laid_out(&self) -> u32 {
        if self.holds.breaks {
            surface_width().to_bits()
        } else {
            0
        }
    }

    pub(super) fn take_shape(&mut self) {
        let Some(shapes) = &self.shapes else {
            return;
        };
        let When::Below(below) = shapes.when;
        if (surface_width() < below) != shapes.taken {
            self.swap_shape();
        }
    }

    fn lay_out_content(&mut self, typesetter: &mut Typesetter) {
        let surface = self.surface_laid_out();
        let size = [
            self.place.width.to_bits(),
            self.place.height.to_bits(),
            surface,
        ];
        if self.laid_in == Some(size) {
            if !self.restless {
                return;
            }
            if self.lay_out_restless(typesetter) != Restless::Relayout {
                return;
            }
        }
        self.allocate_content(typesetter);
        self.sent.subtree_clean = false;
        self.laid_in = Some(size);
        self.restless = matches!(
            self.shown,
            Shown::Scroll(_) | Shown::Entry(_) | Shown::LazyGrid(_) | Shown::LazyList(_)
        ) || self.children.iter().any(|child| child.restless);
        // The cells a lazy grid made, and what a scroll view brought into
        // sight.
        self.sum();
    }

    fn lay_out_restless(&mut self, typesetter: &mut Typesetter) -> Restless {
        let size = [
            self.place.width.to_bits(),
            self.place.height.to_bits(),
            self.surface_laid_out(),
        ];
        if self.laid_in != Some(size) {
            return Restless::Relayout;
        }
        let padding = self.layout.padding;
        let inner_w = (self.place.width - padding.along(Axis::Across)).max(0.0);
        let inner_h = (self.place.height - padding.along(Axis::Down)).max(0.0);
        let win_bits = self
            .window
            .map(|(axis, start, end)| (axis, start.to_bits(), end.to_bits()));
        let active_only = match &mut self.shown {
            Shown::Scroll(scrolled) => {
                let seeks = self.children.first().is_some_and(|c| c.holds.seeks);
                if !scrolled.layout_settled() || seeks {
                    if scrolled.grows.is_some() {
                        return Restless::Relayout;
                    }
                    self.allocate_content(typesetter);
                    self.sent.subtree_clean = false;
                    self.restless = true;
                    self.sum();
                    return Restless::Updated;
                }
                None
            }
            Shown::Entry(field) => {
                let was = (field.scroll.to_bits(), field.scroll_down.to_bits());
                field.fit_scroll(inner_w, inner_h, self.touched.typing, typesetter);
                let now = (field.scroll.to_bits(), field.scroll_down.to_bits());
                return if was == now {
                    Restless::Clean
                } else {
                    self.sent.subtree_clean = false;
                    Restless::Updated
                };
            }
            Shown::LazyGrid(lazy) => {
                let columns = lazy.columns_in(Some(inner_w));
                if lazy.rebuild
                    || lazy.laid_columns != columns
                    || lazy.laid_window != win_bits
                    || lazy.laid_raised != lazy.raised
                {
                    self.allocate_content(typesetter);
                    self.sent.subtree_clean = false;
                    self.restless = true;
                    self.sum();
                    return Restless::Updated;
                }
                None
            }
            Shown::LazyList(lazy) => {
                if lazy.rebuild
                    || lazy.laid_width != Some(inner_w.to_bits())
                    || lazy.laid_window != win_bits
                {
                    return Restless::Relayout;
                }
                None
            }
            Shown::Stack {
                owned: true,
                size_to_active: true,
                shown,
                ..
            } => Some(*shown),
            _ => None,
        };
        let propagates = self.propagates_window();
        let is_boxed = matches!(self.shown, Shown::Boxed { .. });
        let mut result = Restless::Clean;
        for child in &mut self.children {
            if !child.restless
                || (is_boxed && child.left_out)
                || active_only.is_some_and(|shown| child.key != Some(shown))
            {
                continue;
            }
            if propagates {
                child.window = clip_window(self.window, child.place);
            }
            match child.lay_out_restless(typesetter) {
                Restless::Clean => {}
                Restless::Updated => result = Restless::Updated,
                Restless::Relayout => return Restless::Relayout,
            }
        }
        if result == Restless::Updated {
            self.sent.subtree_clean = false;
            self.sum();
        }
        result
    }

    pub(crate) fn allocate_root(&mut self, given: Place, typesetter: &mut Typesetter) {
        #[cfg(feature = "verify-layout")]
        assert!(self.sums_cover(), "a view holds what its sums miss");
        let width = if self.handlers.whole_window() {
            f32::INFINITY
        } else {
            given.width
        };
        let outer = SURFACE_WIDTH.replace(width);
        let _window = WindowGuard::set(ParentWindow::Clear);
        self.sync_live_aspect();
        self.allocate(given, typesetter);
        #[cfg(feature = "verify-layout")]
        {
            let mut laid = Vec::new();
            self.places_in(&mut laid);
            self.unlay();
            self.allocate(given, typesetter);
            let mut afresh = Vec::new();
            self.places_in(&mut afresh);
            let moved = laid.iter().zip(&afresh).position(|(was, is)| was != is);
            assert!(
                laid.len() == afresh.len() && moved.is_none(),
                "views passed over as laid out moved: {:?}",
                moved.map(|at| (laid[at], afresh[at]))
            );
        }
        SURFACE_WIDTH.set(outer);
    }

    fn unlay(&mut self) {
        self.laid_in = None;
        for child in &mut self.children {
            child.unlay();
        }
    }

    #[cfg(feature = "verify-layout")]
    fn places_in(&self, places: &mut Vec<(Place, bool)>) {
        places.push((self.place, self.left_out));
        for child in &self.children {
            child.places_in(places);
        }
    }

    fn propagates_window(&self) -> bool {
        matches!(
            self.shown,
            Shown::Boxed {
                axis: Axis::Down,
                ..
            } | Shown::Overlay
                | Shown::Stack { .. }
                | Shown::Centred(_)
        )
    }

    fn inner_window(&self) -> Option<(Axis, f32, f32)> {
        let (axis, start, end) = self.window?;
        let pad = match axis {
            Axis::Across => self.layout.padding.left,
            Axis::Down => self.layout.padding.top,
        };
        Some((axis, start - pad, end - pad))
    }

    fn allocate_content(&mut self, typesetter: &mut Typesetter) {
        let padding = self.layout.padding;
        if padding == Insets::default() {
            self.allocate_inside(typesetter);
            return;
        }
        let place = self.place;
        self.place.width = (place.width - padding.along(Axis::Across)).max(0.0);
        self.place.height = (place.height - padding.along(Axis::Down)).max(0.0);
        self.allocate_inside(typesetter);
        self.place = place;
        for child in &mut self.children {
            child.place.x += padding.left;
            child.place.y += padding.top;
        }
    }

    fn show_fitting(&mut self, whole: Place, typesetter: &mut Typesetter) {
        if !matches!(self.shown, Shown::Stack { fits: true, .. }) {
            return;
        }
        let fitting = self.children.iter_mut().find_map(|child| {
            let natural = child
                .measure(Axis::Across, Some(whole.height), typesetter)
                .1;
            (natural <= whole.width + 0.5)
                .then_some(child.key)
                .flatten()
        });
        let last = self.children.last().and_then(|child| child.key);
        if let (Shown::Stack { shown, .. }, Some(key)) = (&mut self.shown, fitting.or(last)) {
            *shown = key;
        }
    }

    fn allocate_layered(&mut self, whole: Place, typesetter: &mut Typesetter) {
        if let Shown::Stack {
            shown,
            narrow: Some(below),
            ..
        } = &mut self.shown
        {
            *shown = shown_by_width(*below);
        }
        self.show_fitting(whole, typesetter);
        #[cfg(debug_assertions)]
        if let Shown::Stack {
            shown,
            narrow: None,
            owned,
            size_to_active,
            ..
        } = self.shown
            && !(owned && size_to_active)
            && !self.children.is_empty()
            && !self.children.iter().any(|child| child.key == Some(shown))
        {
            tracing::warn!(
                "stack at {} has {} children, none matching active key {shown:?}",
                self.site,
                self.children.len()
            );
        }
        let active_only = match self.shown {
            Shown::Stack {
                owned: true,
                size_to_active: true,
                shown,
                ..
            } => Some(shown),
            _ => None,
        };
        for child in &mut self.children {
            if active_only.is_none_or(|shown| child.key == Some(shown)) {
                child.allocate(whole, typesetter);
            }
        }
    }

    fn allocate_lazy_grid(&mut self, width: f32, typesetter: &mut Typesetter) {
        let Shown::LazyGrid(lazy) = &mut self.shown else {
            return;
        };
        let columns = lazy.columns_in(Some(width));
        lazy.laid_columns = columns;
        if lay_out_cells(lazy, &mut self.children, &mut self.dropped, self.window) {
            LAYOUT_CHILDREN_CHANGED.with(|flag| flag.set(true));
        }
        let cell_w = lazy.cell_width(width, columns);
        let cell_h = lazy.cell[1];
        let [across, down] = lazy.spacing;
        for (child, &at) in self.children.iter_mut().zip(&lazy.built) {
            let (row, column) = (at / columns, at % columns);
            let place = Place {
                x: column as f32 * (cell_w + across),
                y: row as f32 * (cell_h + down),
                width: cell_w,
                height: cell_h,
            };
            child.allocate(place, typesetter);
        }
    }

    fn allocate_inside(&mut self, typesetter: &mut Typesetter) {
        let Place { width, height, .. } = self.place;
        let whole = Place {
            x: 0.0,
            y: 0.0,
            width,
            height,
        };
        let next_window = if matches!(self.shown, Shown::Scroll(_)) {
            ParentWindow::Direct
        } else if self.propagates_window() {
            match self.inner_window() {
                Some((axis, start, end)) => ParentWindow::Clipped(axis, start, end),
                None => ParentWindow::Clear,
            }
        } else {
            ParentWindow::Clear
        };
        let _window = WindowGuard::set(next_window);
        match &mut self.shown {
            Shown::Empty
            | Shown::Icon(_)
            | Shown::Picture(_)
            | Shown::Spinner
            | Shown::Path(_)
            | Shown::Levels(_) => {}
            Shown::Scroll(scrolled) => {
                lay_out_scrolled(scrolled, &mut self.children, whole, typesetter);
            }
            Shown::Marquee(_) => {
                if let Some(line) = self.children.first_mut() {
                    lay_out_marquee(line, whole, typesetter);
                }
            }
            Shown::LazyGrid(_) => self.allocate_lazy_grid(width, typesetter),
            Shown::LazyList(lazy) => {
                if lay_out_rows(
                    lazy,
                    &mut self.children,
                    &mut self.dropped,
                    self.window,
                    width,
                    typesetter,
                ) {
                    LAYOUT_CHILDREN_CHANGED.with(|flag| flag.set(true));
                }
            }
            Shown::Label(text) => text.fit(width, typesetter),
            Shown::Entry(field) => field.fit_scroll(width, height, self.touched.typing, typesetter),
            Shown::Overlay | Shown::Stack { .. } => self.allocate_layered(whole, typesetter),
            Shown::Centred(_) => self.allocate_centred(whole, typesetter),
            &mut Shown::Columns { count, spacing } => {
                self.allocate_columns(width, count, spacing, typesetter);
            }
            &mut Shown::Wrap {
                spacing,
                item_width,
            } => self.allocate_wrap(width, spacing, item_width, typesetter),
            &mut Shown::Boxed {
                axis: along,
                spacing,
                homogeneous,
            } => self.allocate_boxed((along, spacing, homogeneous), whole, typesetter),
            Shown::Form(_) => self.allocate_form(whole, typesetter),
            &mut Shown::Grid {
                spacing,
                homogeneous,
            } => self.allocate_grid(spacing, homogeneous, whole, typesetter),
        }
        if self.restless {
            self.sum();
        }
    }
}

fn lay_out_marquee<M>(line: &mut Node<M>, whole: Place, typesetter: &mut Typesetter) {
    let long = line.measure(Axis::Across, None, typesetter).1;
    line.allocate(
        Place {
            width: long.max(whole.width),
            ..whole
        },
        typesetter,
    );
    let span = long - whole.width;
    line.slide = (span > SLIDES_PAST).then(|| Slide {
        span,
        travel: span / SLIDE_SPEED,
    });
}

fn largest((a, b): (f32, f32), (c, d): (f32, f32)) -> (f32, f32) {
    (a.max(c), b.max(d))
}

fn clamped(room: f32, least: f32, most: f32, tightening: f32) -> f32 {
    let lower = tightening.min(most).max(least);
    let most = lower.max(most);
    let upper = lower + 3.0 * (most - lower);
    if room <= lower {
        return room;
    }
    if room >= upper {
        return most;
    }
    let progress = (room - lower) / (upper - lower);
    let eased = 1.0 - (1.0 - progress).powi(3);
    (eased * (most - lower) + lower).floor()
}

/// Where something aligned `align` starts in room `spare` larger than it.
fn offset(align: Align, spare: f32) -> f32 {
    match align {
        Align::Fill | Align::Start => 0.0,
        Align::Center => (spare / 2.0).floor(),
        Align::End => spare,
        Align::Fraction(fraction) => spare * fraction.clamp(0.0, 1.0),
    }
}
