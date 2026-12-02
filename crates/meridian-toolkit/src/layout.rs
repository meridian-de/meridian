//! Laying views out: each asked how much room it takes, then given its
//! place, a width first and the height it takes at that width.

mod centred;
pub(crate) mod form;
mod measure;
mod scrolled;
pub(crate) mod text;

pub(crate) use self::text::LabelKey;

use std::cell::Cell as Shared;

use meridian_text::Typesetter;

use self::scrolled::{lay_out_cells, lay_out_rows, lay_out_scrolled};
use crate::{
    tree::{Node, Place, Shown},
    view::{Align, Axis, Cell, Corner, Insets, Key, Slide, When},
};

const MEASURES: usize = 4;

const SPINNER: f32 = 16.0;

/// How fast a line slides in a marquee too narrow for it, in logical
/// pixels a second, and how far past the marquee it reaches before it
/// slides.
const SLIDE_SPEED: f32 = 30.0;
const SLIDES_PAST: f32 = 0.5;

thread_local! {
    static SURFACE_WIDTH: Shared<f32> = const { Shared::new(f32::INFINITY) };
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

pub(super) fn wrap_places<M>(
    children: &mut [Node<M>],
    width: f32,
    spacing: [f32; 2],
    item_width: Option<(f32, f32)>,
    typesetter: &mut Typesetter,
) -> (Vec<Place>, f32) {
    if children.is_empty() {
        return (Vec::new(), 0.0);
    }
    let [gap_x, gap_y] = spacing;
    if let Some((min_w, max_w)) = item_width {
        let min_w = min_w.max(1.0);
        let max_w = max_w.max(min_w);
        let fit = if width.is_finite() {
            ((width + gap_x) / (min_w + gap_x)).floor().max(1.0) as usize
        } else {
            children.len()
        };
        let cols = fit.min(children.len()).max(1);
        let col_w = if width.is_finite() {
            ((width - gap_x * (cols - 1) as f32) / cols as f32).clamp(0.0, max_w)
        } else {
            max_w
        };
        let mut places: Vec<Place> = Vec::with_capacity(children.len());
        let mut y = 0.0_f32;
        for (row_idx, chunk) in children.chunks_mut(cols).enumerate() {
            if row_idx > 0 {
                y += gap_y;
            }
            let row_h = chunk
                .iter_mut()
                .map(|child| child.measure(Axis::Down, Some(col_w), typesetter).1)
                .fold(0.0_f32, f32::max);
            for col_idx in 0..chunk.len() {
                places.push(Place {
                    x: col_idx as f32 * (col_w + gap_x),
                    y,
                    width: col_w,
                    height: row_h,
                });
            }
            y += row_h;
        }
        return (places, y);
    }

    let mut places: Vec<Place> = Vec::with_capacity(children.len());
    let mut y = 0.0_f32;
    let mut line_x = 0.0_f32;
    let mut line_h = 0.0_f32;
    let mut line_start = 0_usize;
    let mut first_line = true;
    for child in children.iter_mut() {
        let w = child.measure(Axis::Across, None, typesetter).1.min(width);
        let next_x = if places.len() == line_start {
            0.0
        } else {
            line_x + gap_x
        };
        if places.len() > line_start && next_x + w > width + 0.5 {
            if !first_line {
                y += gap_y;
            }
            first_line = false;
            for place in &mut places[line_start..] {
                place.y = y;
                place.height = line_h;
            }
            y += line_h;
            line_start = places.len();
            line_x = 0.0;
            line_h = 0.0;
        }
        let x = if places.len() == line_start {
            0.0
        } else {
            line_x + gap_x
        };
        let h = child.measure(Axis::Down, Some(w), typesetter).1;
        places.push(Place {
            x,
            y: 0.0,
            width: w,
            height: h,
        });
        line_x = x + w;
        line_h = line_h.max(h);
    }
    if places.len() > line_start {
        if !first_line {
            y += gap_y;
        }
        for place in &mut places[line_start..] {
            place.y = y;
            place.height = line_h;
        }
        y += line_h;
    }
    (places, y)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Restless {
    Clean,
    Updated,
    Relayout,
}

impl<M> Node<M> {
    fn allocate_columns(
        &mut self,
        width: f32,
        count: usize,
        spacing: [f32; 2],
        typesetter: &mut Typesetter,
    ) {
        let width = column_width(width, count, spacing[0]);
        let (placed, _) = in_columns(
            &mut self.children,
            count,
            Some(width),
            spacing[1],
            typesetter,
        );
        for (child, (column, y, height)) in self.children.iter_mut().zip(placed) {
            let place = Place {
                x: column as f32 * (width + spacing[0]),
                y,
                width,
                height,
            };
            child.allocate(place, typesetter);
        }
    }

    pub(crate) fn allocate(&mut self, given: Place, typesetter: &mut Typesetter) {
        self.take_shape();
        if let Some(corner) = self.layout.corner {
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
        let mut spare = 0.0;
        let width = if let Some(share) = self.layout.share {
            room.width * share
        } else if let Some((most, tightening)) = self.layout.clamp {
            let least = self.measure(Axis::Across, None, typesetter).0 - margin.along(Axis::Across);
            let width = clamped(room.width, least, most, tightening);
            if align_across != Align::Start {
                spare = ((room.width - width) / 2.0).floor();
            }
            width
        } else if align_across == Align::Fill {
            match self.layout.most[0] {
                Some(most) => {
                    let least = self.measure(Axis::Across, None, typesetter).0;
                    room.width.min(most.max(least - margin.along(Axis::Across)))
                }
                None => room.width,
            }
        } else {
            (self.measure(Axis::Across, None, typesetter).1 - margin.along(Axis::Across))
                .min(room.width)
        };
        let height = if align_down == Align::Fill {
            self.layout
                .cut
                .map_or(room.height, |cut| room.height.min(cut))
        } else {
            let for_width = width + margin.along(Axis::Across);
            (self.measure(Axis::Down, Some(for_width), typesetter).1 - margin.along(Axis::Down))
                .min(room.height)
        };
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
        if let Some((axis, start, end)) = self.window {
            let moved = match axis {
                Axis::Across => self.place.x - given.x,
                Axis::Down => self.place.y - given.y,
            };
            self.window = Some((axis, start - moved, end - moved));
        }
        self.lay_out_content(typesetter);
        self.place.height = height;
        if self.place != was {
            self.sent.subtree_clean = false;
        }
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

    fn take_shape(&mut self) {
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
        let is_boxed = matches!(self.shown, Shown::Boxed { .. });
        let mut result = Restless::Clean;
        for child in &mut self.children {
            if !child.restless
                || (is_boxed && child.left_out)
                || active_only.is_some_and(|shown| child.key != Some(shown))
            {
                continue;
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
        #[cfg(debug_assertions)]
        assert!(self.sums_cover(), "a view holds what its sums miss");
        let width = if self.handlers.whole_window() {
            f32::INFINITY
        } else {
            given.width
        };
        let outer = SURFACE_WIDTH.replace(width);
        self.sync_live_aspect();
        self.allocate(given, typesetter);
        #[cfg(debug_assertions)]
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

    #[cfg(debug_assertions)]
    fn places_in(&self, places: &mut Vec<(Place, bool)>) {
        places.push((self.place, self.left_out));
        for child in &self.children {
            child.places_in(places);
        }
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

    #[expect(
        clippy::too_many_lines,
        reason = "layout dispatch across Shown variants"
    )]
    fn allocate_inside(&mut self, typesetter: &mut Typesetter) {
        let Place { width, height, .. } = self.place;
        let whole = Place {
            x: 0.0,
            y: 0.0,
            width,
            height,
        };
        match &mut self.shown {
            Shown::Empty | Shown::Icon(_) | Shown::Picture(_) | Shown::Spinner | Shown::Path(_) => {
            }
            Shown::Scroll(scrolled) => {
                lay_out_scrolled(scrolled, &mut self.children, whole, typesetter);
            }
            Shown::Marquee(_) => {
                if let Some(line) = self.children.first_mut() {
                    lay_out_marquee(line, whole, typesetter);
                }
            }
            Shown::LazyGrid(lazy) => {
                let columns = lazy.columns_in(Some(width));
                lazy.laid_columns = columns;
                lay_out_cells(lazy, &mut self.children, &mut self.dropped, self.window);
                let width = lazy.cell_width(width, columns);
                let height = lazy.cell[1];
                let [across, down] = lazy.spacing;
                for (child, &at) in self.children.iter_mut().zip(&lazy.built) {
                    let (row, column) = (at / columns, at % columns);
                    let place = Place {
                        x: column as f32 * (width + across),
                        y: row as f32 * (height + down),
                        width,
                        height,
                    };
                    child.allocate(place, typesetter);
                }
            }
            Shown::LazyList(lazy) => {
                lay_out_rows(
                    lazy,
                    &mut self.children,
                    &mut self.dropped,
                    self.window,
                    width,
                    typesetter,
                );
            }
            Shown::Label(text) => text.fit(width, typesetter),
            Shown::Entry(field) => field.fit_scroll(width, height, self.touched.typing, typesetter),
            Shown::Overlay | Shown::Stack { .. } => {
                if let Shown::Stack {
                    shown,
                    narrow: Some(below),
                    ..
                } = &mut self.shown
                {
                    *shown = shown_by_width(*below);
                }
                self.show_fitting(whole, typesetter);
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
            Shown::Centred => self.allocate_centred(whole, typesetter),
            &mut Shown::Columns { count, spacing } => {
                self.allocate_columns(width, count, spacing, typesetter);
            }
            &mut Shown::Wrap {
                spacing,
                item_width,
            } => {
                let (places, _) =
                    wrap_places(&mut self.children, width, spacing, item_width, typesetter);
                for (child, place) in self.children.iter_mut().zip(places) {
                    child.allocate(place, typesetter);
                }
            }
            &mut Shown::Boxed {
                axis: along,
                spacing,
                homogeneous,
            } => self.allocate_boxed((along, spacing, homogeneous), whole, typesetter),
            Shown::Form(_) => self.allocate_form(whole, typesetter),
            &mut Shown::Grid {
                spacing,
                homogeneous,
            } => {
                let [across, down] = spacing;
                let columns = self.lines(Axis::Across, &[], spacing, homogeneous, typesetter);
                let columns = edges(&columns.share(width, across, homogeneous[0]), across);
                let widths: Vec<Option<f32>> = self
                    .children
                    .iter()
                    .map(|child| Some(spanned(&columns, child.layout.cell, Axis::Across)))
                    .collect();
                let rows = self.lines(Axis::Down, &widths, spacing, homogeneous, typesetter);
                let rows = edges(&rows.share(height, down, homogeneous[1]), down);
                for child in &mut self.children {
                    let at = child.layout.cell.at;
                    let place = Place {
                        x: columns[at[0]].0,
                        y: rows[at[1]].0,
                        width: spanned(&columns, child.layout.cell, Axis::Across),
                        height: spanned(&rows, child.layout.cell, Axis::Down),
                    };
                    child.allocate(place, typesetter);
                }
            }
        }
        if self.restless {
            self.sum();
        }
    }
}

impl<M> Node<M> {
    fn allocate_boxed(
        &mut self,
        (along, spacing, homogeneous): (Axis, f32, bool),
        whole: Place,
        typesetter: &mut Typesetter,
    ) {
        let Place { width, height, .. } = whole;
        let (room, across) = match along {
            Axis::Across => (width, height),
            Axis::Down => (height, width),
        };
        if self.layout.leaves_out {
            self.leave_out_overflow(along, room, spacing, typesetter);
        }
        let sizes = self.distribute(
            along,
            room,
            Some(across),
            (spacing, homogeneous),
            |child| !child.left_out,
            typesetter,
        );
        for (child, (start, end)) in self
            .children
            .iter_mut()
            .filter(|child| !child.left_out)
            .zip(edges(&sizes, spacing))
        {
            let place = match along {
                Axis::Across => Place {
                    x: start,
                    width: end - start,
                    ..whole
                },
                Axis::Down => Place {
                    y: start,
                    height: end - start,
                    ..whole
                },
            };
            child.allocate(place, typesetter);
        }
    }
}

impl<M> Node<M> {
    fn leave_out_overflow(
        &mut self,
        along: Axis,
        room: f32,
        spacing: f32,
        typesetter: &mut Typesetter,
    ) {
        let mut giving: Vec<(u32, usize)> = self
            .children
            .iter()
            .enumerate()
            .filter_map(|(at, child)| child.layout.gives_way.map(|rank| (rank, at)))
            .collect();
        giving.sort_by_key(|&(rank, at)| (rank, std::cmp::Reverse(at)));
        let leasts: Vec<f32> = self
            .children
            .iter_mut()
            .map(|child| child.measure(along, None, typesetter).0)
            .collect();
        let gaps = spacing * self.children.len().saturating_sub(1) as f32;
        let mut taken = leasts.iter().sum::<f32>() + gaps;
        let mut left = Vec::new();
        for (_, at) in giving {
            if taken <= room {
                break;
            }
            taken -= leasts[at] + spacing;
            left.push(at);
        }
        let mut changed = false;
        for (at, child) in self.children.iter_mut().enumerate() {
            let left_out = left.contains(&at);
            changed |= child.left_out != left_out;
            child.left_out = left_out;
        }
        if changed {
            self.measured.clear();
        }
    }
}

fn column_width(width: f32, count: usize, spacing: f32) -> f32 {
    ((width - spacing * (count - 1) as f32) / count as f32).max(0.0)
}

fn in_columns<M>(
    children: &mut [Node<M>],
    count: usize,
    width: Option<f32>,
    spacing: f32,
    typesetter: &mut Typesetter,
) -> (Vec<(usize, f32, f32)>, f32) {
    // Where each column ends, none while it is empty.
    let mut ends: Vec<Option<f32>> = vec![None; count];
    let placed = children
        .iter_mut()
        .map(|child| {
            let height = child.measure(Axis::Down, width, typesetter).1;
            let (column, end) = ends
                .iter()
                .copied()
                .enumerate()
                .min_by(|(_, one), (_, other)| one.unwrap_or(0.0).total_cmp(&other.unwrap_or(0.0)))
                .unwrap_or((0, None));
            let y = end.map_or(0.0, |end| end + spacing);
            ends[column] = Some(y + height);
            (column, y, height)
        })
        .collect();
    (placed, ends.into_iter().flatten().fold(0.0, f32::max))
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

struct Lines {
    least: Vec<f32>,
    natural: Vec<f32>,
    expand: Vec<bool>,
}

impl Lines {
    fn share(&self, room: f32, spacing: f32, homogeneous: bool) -> Vec<f32> {
        let count = self.least.len();
        let free = (room - spacing * count.saturating_sub(1) as f32).max(0.0);
        if homogeneous {
            return vec![free / count as f32; count];
        }
        let measures: Vec<(f32, f32)> = self
            .least
            .iter()
            .copied()
            .zip(self.natural.iter().copied())
            .collect();
        let expand: Vec<Grows> = self
            .expand
            .iter()
            .map(|&expand| if expand { Grows::Freely } else { Grows::Not })
            .collect();
        share(free, &measures, &expand)
    }
}

#[derive(Debug, Clone, Copy)]
enum Grows {
    Not,
    UpTo(f32),
    Freely,
}

/// Room `free` shared among things measured as `measures`: each its least,
/// then what is left shared toward each natural size, none given more
/// than it lacks, then the rest shared by those that `expand`, each as
/// far as it grows.
fn share(free: f32, measures: &[(f32, f32)], expand: &[Grows]) -> Vec<f32> {
    let count = measures.len();
    let mut sizes: Vec<f32> = measures.iter().map(|&(least, _)| least).collect();
    let mut extra = (free - sizes.iter().sum::<f32>()).max(0.0);
    let gap = |at: usize| measures[at].1 - measures[at].0;
    let mut nearest: Vec<usize> = (0..count).collect();
    nearest.sort_by(|&a, &b| gap(a).total_cmp(&gap(b)).then(a.cmp(&b)));
    for (given, &at) in nearest.iter().enumerate() {
        let share = (extra / (count - given) as f32).min(gap(at));
        sizes[at] += share;
        extra -= share;
    }
    // Those that reach the most they take leave the rest to the others.
    let mut growing: Vec<usize> = (0..count)
        .filter(|&at| !matches!(expand[at], Grows::Not))
        .collect();
    while !growing.is_empty() && extra > 0.0 {
        let share = extra / growing.len() as f32;
        let before = growing.len();
        growing.retain(|&at| {
            let Grows::UpTo(most) = expand[at] else {
                return true;
            };
            if sizes[at] + share < most {
                return true;
            }
            extra -= (most - sizes[at]).max(0.0);
            sizes[at] = sizes[at].max(most);
            false
        });
        if growing.len() == before {
            for &at in &growing {
                sizes[at] += share;
            }
            break;
        }
    }
    sizes
}

/// Where each of `sizes` starts and ends, `spacing` between them, rounded
/// as they add up so that they meet on whole pixels with nothing lost
/// between them.
fn edges(sizes: &[f32], spacing: f32) -> Vec<(f32, f32)> {
    let mut at = 0.0;
    sizes
        .iter()
        .map(|size| {
            let edge = (f32::round(at), f32::round(at + size));
            at += size + spacing;
            edge
        })
        .collect()
}

fn spanned(edges: &[(f32, f32)], cell: Cell, axis: Axis) -> f32 {
    let (first, span) = (cell.at[index(axis)], cell.span[index(axis)]);
    edges[first + span - 1].1 - edges[first].0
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

#[cfg(test)]
#[expect(clippy::float_cmp, reason = "layout on whole pixels gives exact sizes")]
mod tests {
    use meridian_text::{Font, Typesetter};

    use crate::{
        Widget, WidgetLayout,
        tree::{Node, Place},
        view::{
            Align, Axis, Insets, Placed, centered_row, column, columns, empty, grid, label,
            lazy_grid, memo, responsive, row, scroll, stack,
        },
    };

    fn laid_out<M>(view: impl Into<crate::View<M>>, width: f32, height: f32) -> Node<M> {
        let view = view.into();
        let mut node = Node::new(view);
        node.allocate(
            Place {
                x: 0.0,
                y: 0.0,
                width,
                height,
            },
            &mut Typesetter::default(),
        );
        node
    }

    fn places(node: &Node<()>) -> Vec<(f32, f32, f32, f32)> {
        node.children
            .iter()
            .map(|child| {
                (
                    child.place.x,
                    child.place.y,
                    child.place.width,
                    child.place.height,
                )
            })
            .collect()
    }

    #[test]
    fn a_scroll_view_in_a_view_held_to_a_height_scrolls_in_what_is_left() {
        let list =
            scroll(Axis::Down, empty::<()>().min_size(0.0, 500.0)).max_content_size(f32::INFINITY);
        let view = crate::column![empty().min_size(0.0, 100.0), list].max_height(300.0);
        let mut node = laid_out(
            crate::overlay![view.align(Align::Fill, Align::Start)],
            200.0,
            800.0,
        );
        let mut typesetter = Typesetter::default();
        assert_eq!(
            node.measure(Axis::Down, Some(200.0), &mut typesetter).1,
            300.0
        );
        let held = &node.children[0];
        assert_eq!(held.place.height, 300.0);
        assert_eq!(places(held)[1], (0.0, 100.0, 200.0, 200.0));
    }

    #[test]
    fn a_view_takes_its_narrow_shape_while_its_surface_is_narrow_whatever_its_own_room() {
        let shaped = empty::<()>()
            .min_size(20.0, 20.0)
            .align(Align::Start, Align::Start)
            .below_width(
                300.0,
                empty().min_size(20.0, 20.0).align(Align::End, Align::End),
            );
        let switched = responsive(300.0, empty(), empty());
        // Held to one size, it is laid out at that size on any surface.
        let held = crate::overlay![shaped, switched]
            .min_size(100.0, 100.0)
            .max_width(100.0);
        let mut node = Node::new(crate::row![empty().expand_width(), held].into());
        let mut typesetter = Typesetter::default();
        let mut on = |width: f32| {
            let whole = Place {
                x: 0.0,
                y: 0.0,
                width,
                height: 100.0,
            };
            node.allocate_root(whole, &mut typesetter);
            let held = &node.children[1];
            let switched = &held.children[1];
            let narrow = switched.shown.shows(&switched.children[0]);
            (held.children[0].place.x, narrow)
        };
        assert_eq!(on(400.0), (0.0, false));
        assert_eq!(on(200.0), (80.0, true));
        assert_eq!(on(400.0), (0.0, false));
    }

    #[test]
    fn a_clamp_eases_toward_its_most_and_stays_in_the_middle() {
        let page = |width| {
            let node = laid_out(
                crate::column![empty::<()>().min_size(0.0, 10.0).clamp(600.0, 400.0)],
                width,
                100.0,
            );
            places(&node)[0]
        };
        assert_eq!(page(300.0), (0.0, 0.0, 300.0, 10.0));
        assert_eq!(page(720.0), (70.0, 0.0, 579.0, 10.0));
        assert_eq!(page(1400.0), (400.0, 0.0, 600.0, 10.0));
    }

    #[test]
    fn a_clamp_aligned_to_its_start_stays_there() {
        let node = laid_out(
            crate::column![
                empty::<()>()
                    .min_size(0.0, 10.0)
                    .clamp(600.0, 600.0)
                    .align(Align::Start, Align::Fill)
            ],
            1400.0,
            100.0,
        );
        assert_eq!(places(&node)[0], (0.0, 0.0, 600.0, 10.0));
    }

    #[test]
    fn the_middle_of_a_centred_row_moves_aside_for_an_end_it_would_cover() {
        let bar = |start: f32, end: f32, width: f32| {
            let node = laid_out(
                centered_row(
                    empty::<()>()
                        .min_size(start, 10.0)
                        .align(Align::Start, Align::Center),
                    empty()
                        .min_size(50.0, 10.0)
                        .align(Align::Center, Align::Center),
                    empty().min_size(end, 10.0).align(Align::End, Align::Center),
                ),
                width,
                10.0,
            );
            places(&node)
                .iter()
                .map(|&(x, _, width, _)| (x, width))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            bar(100.0, 100.0, 600.0),
            [(0.0, 100.0), (275.0, 50.0), (500.0, 100.0)],
            "in the middle"
        );
        assert_eq!(
            bar(100.0, 300.0, 600.0),
            [(0.0, 100.0), (250.0, 50.0), (300.0, 300.0)],
            "beside the end"
        );
        assert_eq!(
            bar(300.0, 100.0, 600.0),
            [(0.0, 300.0), (300.0, 50.0), (500.0, 100.0)],
            "beside the start"
        );
    }

    fn crowded(width: f32) -> Node<Vec<usize>> {
        let piece = |rank: Option<u32>| {
            let piece = empty()
                .min_size(40.0, 10.0)
                .align(Align::Start, Align::Center);
            match rank {
                Some(rank) => piece.overflow_priority(rank),
                None => piece,
            }
        };
        let start = crate::row![
            piece(None),
            piece(Some(2)),
            piece(Some(0)),
            empty().min_size(20.0, 10.0).overflow_indicator(),
        ]
        .spacing(2.0)
        .on_overflow(|left| left)
        .align(Align::Start, Align::Center);
        let middle = empty()
            .min_size(50.0, 10.0)
            .align(Align::Center, Align::Center);
        let end = crate::row![piece(Some(1)), piece(None)]
            .spacing(2.0)
            .align(Align::End, Align::Center);
        laid_out(centered_row(start, middle, end), width, 10.0)
    }

    fn shown_in(node: &Node<Vec<usize>>, lane: usize) -> Vec<(f32, f32)> {
        node.children[lane]
            .children
            .iter()
            .filter(|child| !child.left_out)
            .map(|child| (child.place.x, child.place.width))
            .collect()
    }

    fn limited(width: f32) -> Vec<(f32, f32)> {
        let start = crate::row![
            empty::<()>().min_size(40.0, 10.0).overflow_priority(0),
            empty().min_size(40.0, 10.0),
        ]
        .spacing(2.0)
        .align(Align::Start, Align::Center);
        let middle = crate::view::first_fitting([
            empty().min_size(100.0, 10.0),
            empty().min_size(20.0, 10.0),
        ])
        .shrink_limit(80.0);
        let end = empty()
            .min_size(40.0, 10.0)
            .align(Align::End, Align::Center);
        let node = laid_out(centered_row(start, middle, end), width, 10.0);
        node.children
            .iter()
            .map(|lane| (lane.place.x, lane.place.width))
            .collect()
    }

    #[test]
    fn a_middle_keeps_its_limit_while_views_give_way_then_shrinks_past_its_least() {
        assert_eq!(
            limited(210.0),
            [(0.0, 82.0), (82.0, 88.0), (170.0, 40.0)],
            "all fit, the middle short of its natural"
        );
        assert_eq!(
            limited(180.0),
            [(0.0, 40.0), (40.0, 100.0), (140.0, 40.0)],
            "a view left so the middle keeps its limit"
        );
        assert_eq!(
            limited(80.0),
            [(0.0, 40.0), (40.0, 0.0), (40.0, 40.0)],
            "the ends keep what cannot leave"
        );
    }

    #[test]
    fn what_holds_a_view_left_out_takes_only_the_room_of_those_left() {
        let pill = crate::overlay![
            crate::row![
                empty::<()>().min_size(40.0, 10.0).overflow_priority(0),
                empty().min_size(40.0, 10.0),
            ]
            .spacing(2.0)
        ];
        let end = crate::row![pill, empty().min_size(30.0, 10.0)]
            .spacing(2.0)
            .align(Align::End, Align::Center);
        let mut node = laid_out(centered_row(empty(), empty(), end), 114.0, 10.0);
        let mut typesetter = Typesetter::default();
        let mut pill = |width: f32| {
            let place = Place {
                width,
                ..node.place
            };
            node.allocate(place, &mut typesetter);
            node.children[2].children[0].place.width
        };
        assert_eq!(pill(114.0), 82.0);
        assert_eq!(pill(80.0), 40.0);
        assert_eq!(pill(114.0), 82.0, "back as it was");
    }

    #[test]
    fn a_row_leaving_out_its_overflow_drops_the_last_that_give_way_and_brings_them_back() {
        let row = crate::row![
            empty::<()>().min_size(100.0, 10.0).expand_width(),
            empty().min_size(50.0, 10.0).overflow_priority(1),
            empty().min_size(50.0, 10.0).overflow_priority(1),
        ]
        .spacing(2.0)
        .leave_out_overflow();
        let mut node = laid_out(row, 204.0, 10.0);
        let mut typesetter = Typesetter::default();
        let mut shown = |width: f32| {
            let place = Place {
                width,
                ..node.place
            };
            node.allocate(place, &mut typesetter);
            node.children
                .iter()
                .map(|child| (!child.left_out).then_some(child.place.width))
                .collect::<Vec<_>>()
        };
        assert_eq!(shown(204.0), [Some(100.0), Some(50.0), Some(50.0)]);
        assert_eq!(
            shown(203.0),
            [Some(151.0), Some(50.0), None],
            "the last leaves, and the first takes its room"
        );
        assert_eq!(shown(152.0), [Some(100.0), Some(50.0), None]);
        assert_eq!(shown(151.0), [Some(151.0), None, None], "both leave");
        assert_eq!(
            shown(204.0),
            [Some(100.0), Some(50.0), Some(50.0)],
            "back as it was"
        );
    }

    #[test]
    fn a_centred_row_short_of_room_leaves_out_what_gives_way_lowest_rank_first() {
        // 124 + 50 + 82 across at least.
        let roomy = crowded(256.0);
        assert_eq!(
            shown_in(&roomy, 0),
            [(0.0, 40.0), (42.0, 40.0), (84.0, 40.0)]
        );
        let mut told = Vec::new();
        let mut node = crowded(240.0);
        node.tell_laid_out(&mut told);
        assert_eq!(told, [vec![2]], "the lowest rank goes first");
        assert_eq!(
            shown_in(&node, 0),
            [(0.0, 40.0), (42.0, 40.0), (84.0, 20.0)],
            "what stands for it is in its place"
        );
        assert_eq!(shown_in(&node, 2).len(), 2);
        let node = crowded(200.0);
        assert_eq!(shown_in(&node, 0).len(), 3);
        assert_eq!(shown_in(&node, 2), [(0.0, 40.0)], "then the end's");
        let node = crowded(150.0);
        assert_eq!(shown_in(&node, 0), [(0.0, 40.0), (42.0, 20.0)]);
    }

    fn islands(width: f32) -> Node<Vec<usize>> {
        let piece = |rank: u32| {
            empty()
                .min_size(40.0, 10.0)
                .align(Align::Start, Align::Center)
                .overflow_priority(rank)
        };
        let island = |pieces: Vec<crate::View<Vec<usize>>>| {
            crate::overlay![
                row(pieces)
                    .on_overflow(|left| left)
                    .margin(Insets::all(2.0))
                    .align(Align::Start, Align::Center)
            ]
            .collapse_when_empty()
        };
        let start = crate::row![
            island(vec![
                piece(1),
                empty().min_size(20.0, 10.0).overflow_indicator()
            ]),
            island(vec![piece(0), piece(2)]),
        ]
        .align(Align::Start, Align::Center);
        let end = empty()
            .min_size(40.0, 10.0)
            .align(Align::End, Align::Center);
        laid_out(centered_row(start, empty(), end), width, 10.0)
    }

    #[test]
    fn rows_of_one_end_give_way_together_and_an_island_left_empty_collapses() {
        let shown = |node: &Node<Vec<usize>>| -> Vec<bool> {
            node.children[0]
                .children
                .iter()
                .map(|island| !island.left_out)
                .collect()
        };
        // 44 + 84 + 40 across at least.
        let roomy = islands(170.0);
        assert_eq!(shown(&roomy), [true, true]);
        assert!(roomy.children[0].children[0].children[0].children[1].left_out);
        let mut told = Vec::new();
        let mut node = islands(160.0);
        node.tell_laid_out(&mut told);
        assert_eq!(told, [vec![], vec![0]], "the lowest rank goes first");
        let first = &node.children[0].children[0].children[0];
        assert!(
            !first.children[1].left_out,
            "what stands for those left out shows in the other island"
        );
        let mut told = Vec::new();
        let mut node = islands(100.0);
        node.tell_laid_out(&mut told);
        assert_eq!(told, [vec![0], vec![0, 1]]);
        assert_eq!(shown(&node), [true, false], "the island left empty goes");
    }

    #[test]
    fn what_stands_for_views_left_out_takes_no_room_while_none_are() {
        let node = laid_out(
            crate::row![
                empty::<()>().min_size(40.0, 10.0),
                empty().min_size(20.0, 10.0).overflow_indicator(),
            ]
            .spacing(2.0)
            .align(Align::Start, Align::Start),
            200.0,
            10.0,
        );
        assert!((node.place.width - 40.0).abs() < f32::EPSILON);
        assert!(node.children[1].left_out);
    }

    #[test]
    fn room_left_over_goes_to_the_children_that_expand() {
        let node = laid_out(
            crate::row![
                empty().min_size(10.0, 10.0),
                empty().min_size(20.0, 10.0).expand_width(),
                empty().min_size(10.0, 10.0).expand_width(),
            ]
            .spacing(5.0),
            100.0,
            30.0,
        );
        assert_eq!(
            places(&node),
            [
                (0.0, 0.0, 10.0, 30.0),
                (15.0, 0.0, 45.0, 30.0),
                (65.0, 0.0, 35.0, 30.0)
            ]
        );
    }

    #[test]
    fn a_child_expanding_makes_the_box_it_is_in_expand() {
        let node = laid_out(
            crate::row![
                empty().min_size(10.0, 10.0),
                crate::column![empty().expand_width()],
            ],
            100.0,
            10.0,
        );
        assert_eq!(places(&node)[1], (10.0, 0.0, 90.0, 10.0));
    }

    #[test]
    fn a_box_said_not_to_expand_keeps_its_room_whatever_its_children_take() {
        let node = laid_out(
            crate::row![
                empty().min_size(10.0, 10.0).expand_width(),
                crate::column![empty().expand_width()]
                    .min_size(30.0, 10.0)
                    .no_expand(),
            ],
            100.0,
            10.0,
        );
        assert_eq!(places(&node)[1], (70.0, 0.0, 30.0, 10.0));
    }

    #[test]
    fn what_expands_only_so_far_leaves_the_rest_to_what_expands_further() {
        let node = laid_out(
            crate::row![
                empty().min_size(10.0, 10.0).expand_width(),
                empty().min_size(10.0, 10.0).max_width(20.0).expand_width(),
                crate::row![
                    empty().min_size(10.0, 10.0),
                    crate::overlay![empty().expand_width()].max_width(15.0),
                ],
            ],
            100.0,
            10.0,
        );
        assert_eq!(
            places(&node),
            [
                (0.0, 0.0, 55.0, 10.0),
                (55.0, 0.0, 20.0, 10.0),
                (75.0, 0.0, 25.0, 10.0)
            ]
        );
    }

    #[test]
    fn room_short_of_natural_sizes_is_shared_none_given_more_than_it_lacks() {
        let mut typesetter = Typesetter::default();
        let mut long = Node::<()>::new(
            label("A label far too long for its room")
                .ellipsize()
                .into(),
        );
        let mut short = Node::<()>::new(label("Short").ellipsize().into());
        let (long_least, long_natural) = long.measure(Axis::Across, None, &mut typesetter);
        let (short_least, short_natural) = short.measure(Axis::Across, None, &mut typesetter);
        assert!(long_least < long_natural && short_least < short_natural);
        let short_lacks = short_natural - short_least;
        let width = long_least + short_least + 2.0 * short_lacks + 10.0;
        let node = laid_out(
            crate::row![
                label("A label far too long for its room").ellipsize(),
                label("Short").ellipsize(),
            ],
            width,
            20.0,
        );
        let placed = places(&node);
        assert!(long_natural - long_least > short_lacks + 10.0);
        assert_eq!(placed[0].2, long_least + short_lacks + 10.0);
        assert_eq!(placed[1].2, short_natural);
    }

    #[test]
    fn a_view_keeps_its_corner_at_a_point_opening_away_from_a_side_it_would_cross() {
        let card = |x, y| {
            crate::overlay![
                empty()
                    .min_size(40.0, 20.0)
                    .margin(Insets::all(5.0))
                    .anchor(x, y, 10.0)
            ]
        };
        // Its margins' top left at the point, the card inside them.
        assert_eq!(
            places(&laid_out(card(30.0, 30.0), 200.0, 100.0))[0],
            (35.0, 35.0, 40.0, 20.0)
        );
        // Too near the right and the bottom: it opens up and to the left.
        assert_eq!(
            places(&laid_out(card(190.0, 95.0), 200.0, 100.0))[0],
            (145.0, 70.0, 40.0, 20.0)
        );
        // Room on neither side: as near as it is all in, clear of the edge.
        assert_eq!(
            places(&laid_out(card(40.0, 2.0), 60.0, 100.0))[0],
            (15.0, 15.0, 40.0, 20.0)
        );
    }

    #[test]
    fn a_scroll_view_grows_with_its_content_up_to_its_most() {
        let list = |rows: usize| column((0..rows).map(|_| empty::<()>().min_size(10.0, 20.0)));
        let grown = |rows| {
            let node = laid_out(
                crate::column![scroll(Axis::Down, list(rows)).max_content_size(70.0)]
                    .align(Align::Start, Align::Start),
                50.0,
                200.0,
            );
            node.children[0].place.height
        };
        assert_eq!(grown(2), 40.0);
        assert_eq!(grown(5), 70.0);
    }

    #[test]
    fn a_homogeneous_box_gives_each_child_as_much() {
        let node = laid_out(
            crate::row![empty().min_size(40.0, 10.0), empty().min_size(10.0, 10.0)]
                .homogeneous()
                .spacing(10.0),
            110.0,
            10.0,
        );
        assert_eq!(
            places(&node),
            [(0.0, 0.0, 50.0, 10.0), (60.0, 0.0, 50.0, 10.0)]
        );
    }

    #[test]
    fn an_aligned_view_takes_its_natural_size_inside_its_margins() {
        let node = laid_out(
            crate::overlay![
                empty()
                    .min_size(10.0, 20.0)
                    .margin(Insets::all(5.0))
                    .align(Align::Center, Align::End)
            ],
            100.0,
            100.0,
        );
        assert_eq!(places(&node), [(45.0, 75.0, 10.0, 20.0)]);
    }

    #[test]
    fn a_column_lays_its_views_out_inside_its_padding_and_takes_it_too() {
        let column = || {
            column([empty().min_size(10, 20), empty().min_size(30, 10)])
                .spacing(5)
                .padding(Insets::x(8).top(4).bottom(6))
        };
        let mut node = laid_out(crate::overlay![column().center()], 100.0, 100.0);
        let typesetter = &mut Typesetter::default();
        assert_eq!(node.measure(Axis::Across, None, typesetter), (46.0, 46.0));
        assert_eq!(
            node.measure(Axis::Down, Some(100.0), typesetter),
            (45.0, 45.0)
        );
        let inner = &node.children[0];
        assert_eq!(
            (
                inner.place.x,
                inner.place.y,
                inner.place.width,
                inner.place.height
            ),
            (27.0, 27.0, 46.0, 45.0)
        );
        assert_eq!(
            places(inner),
            [(8.0, 4.0, 30.0, 20.0), (8.0, 29.0, 30.0, 10.0)]
        );
    }

    #[test]
    fn a_cell_spanning_columns_widens_them_all_alike() {
        let mut node = laid_out(
            grid([
                empty().min_size(30.0, 10.0).cell(0, 0, 1, 1),
                empty().min_size(10.0, 10.0).cell(1, 0, 1, 1),
                empty().min_size(100.0, 10.0).cell(0, 1, 2, 1),
            ]),
            100.0,
            20.0,
        );
        assert_eq!(
            places(&node),
            [
                (0.0, 0.0, 60.0, 10.0),
                (60.0, 0.0, 40.0, 10.0),
                (0.0, 10.0, 100.0, 10.0)
            ]
        );
        let measure = node.measure(Axis::Across, None, &mut Typesetter::default());
        assert_eq!(measure, (100.0, 100.0));
    }

    #[test]
    fn columns_take_each_view_in_turn_under_the_shortest() {
        let tall = |height: f32| empty::<()>().min_size(0.0, height);
        let view =
            columns(2, [tall(50.0), tall(20.0), tall(10.0), tall(40.0)]).grid_spacing(10.0, 4.0);
        let node = laid_out(view, 210.0, 300.0);
        assert_eq!(
            places(&node),
            [
                (0.0, 0.0, 100.0, 50.0),
                (110.0, 0.0, 100.0, 20.0),
                (110.0, 24.0, 100.0, 10.0),
                (110.0, 38.0, 100.0, 40.0),
            ]
        );
        let mut node = node;
        assert_eq!(
            node.measure(Axis::Down, Some(210.0), &mut Typesetter::default()),
            (78.0, 78.0)
        );
    }

    #[test]
    fn a_homogeneous_grid_spans_whole_columns_and_the_spacing_between() {
        let node = laid_out(
            grid([
                empty().min_size(10.0, 10.0).cell(0, 0, 1, 1),
                empty().min_size(10.0, 10.0).cell(1, 0, 3, 1),
            ])
            .homogeneous()
            .spacing(2.0),
            46.0,
            10.0,
        );
        assert_eq!(
            places(&node),
            [(0.0, 0.0, 10.0, 10.0), (12.0, 0.0, 34.0, 10.0)]
        );
    }

    #[test]
    fn a_homogeneous_grid_shares_its_room_alike_whatever_its_cells_take() {
        let node = laid_out(
            grid([
                empty().min_size(10.0, 10.0).cell(0, 0, 1, 1),
                empty().min_size(30.0, 10.0).cell(1, 0, 1, 1),
                empty().min_size(10.0, 10.0).cell(0, 1, 2, 1),
            ])
            .grid_homogeneous(true, true),
            100.0,
            40.0,
        );
        assert_eq!(
            places(&node),
            [
                (0.0, 0.0, 50.0, 20.0),
                (50.0, 0.0, 50.0, 20.0),
                (0.0, 20.0, 100.0, 20.0)
            ]
        );
    }

    #[test]
    fn a_stack_takes_the_room_of_its_largest_view() {
        let mut node = Node::<()>::new(
            stack(
                1,
                [
                    empty().key(1).min_size(10.0, 40.0),
                    empty().key(2).min_size(30.0, 20.0),
                ],
            )
            .into(),
        );
        let mut typesetter = Typesetter::default();
        assert_eq!(
            node.measure(Axis::Across, None, &mut typesetter),
            (30.0, 30.0)
        );
        assert_eq!(
            node.measure(Axis::Down, None, &mut typesetter),
            (40.0, 40.0)
        );
    }

    #[test]
    fn a_lazy_grid_makes_only_the_cells_its_scroll_view_shows() {
        let made = std::rc::Rc::new(std::cell::Cell::new(0));
        let counted = std::rc::Rc::clone(&made);
        let list = lazy_grid(1, 100, (50.0, 20.0), move |_| {
            counted.set(counted.get() + 1);
            empty::<()>()
        });
        let mut node = laid_out(scroll(Axis::Down, list), 50.0, 100.0);
        assert_eq!(node.children[0].children.len(), 5);
        assert_eq!(made.get(), 5);
        let crate::tree::Shown::Scroll(scrolled) = &mut node.shown else {
            unreachable!("a scroll view");
        };
        assert_eq!(scrolled.most, 1900.0);
        scrolled.offset = 5000.0;
        let place = node.place;
        node.allocate(place, &mut Typesetter::default());
        let crate::tree::Shown::Scroll(scrolled) = &node.shown else {
            unreachable!("a scroll view");
        };
        assert_eq!(scrolled.offset, 1900.0);
        let list = &node.children[0];
        assert_eq!(places(list)[0], (0.0, 1900.0, 50.0, 20.0));
        assert_eq!((list.children.len(), list.dropped.len()), (5, 5));
        assert_eq!(made.get(), 10);
    }

    fn offset(node: &Node<()>) -> f32 {
        match &node.shown {
            crate::tree::Shown::Scroll(scrolled) => scrolled.offset,
            _ => unreachable!("a scroll view"),
        }
    }

    #[test]
    fn a_fitted_lazy_grid_takes_as_many_columns_as_fit_and_widens_its_cells() {
        let cells = || lazy_grid(1, 20, (48.0, 48.0), |_| empty::<()>()).fit_columns(2, 8);
        let node = laid_out(scroll(Axis::Down, cells()), 200.0, 100.0);
        let grid = &node.children[0];
        assert_eq!(
            places(grid)[..5],
            [
                (0.0, 0.0, 50.0, 48.0),
                (50.0, 0.0, 50.0, 48.0),
                (100.0, 0.0, 50.0, 48.0),
                (150.0, 0.0, 50.0, 48.0),
                (0.0, 48.0, 50.0, 48.0),
            ]
        );
        // Five rows of four, of which three show.
        assert_eq!(grid.place.height, 240.0);
        let narrow = laid_out(scroll(Axis::Down, cells()), 60.0, 100.0);
        assert_eq!(places(&narrow.children[0])[1], (30.0, 0.0, 30.0, 48.0));
    }

    #[test]
    fn a_lazy_grid_keeping_its_cells_width_widens_only_a_lone_column() {
        let cells = || {
            lazy_grid(1, 5, (60.0, 40.0), |_| empty::<()>())
                .grid_spacing(10.0, 10.0)
                .fit_columns(1, 4)
                .keep_cell_width()
        };
        let wide = laid_out(scroll(Axis::Down, cells()), 210.0, 100.0);
        assert_eq!(
            places(&wide.children[0])[..4],
            [
                (0.0, 0.0, 60.0, 40.0),
                (70.0, 0.0, 60.0, 40.0),
                (140.0, 0.0, 60.0, 40.0),
                (0.0, 50.0, 60.0, 40.0),
            ]
        );
        let narrow = laid_out(scroll(Axis::Down, cells()), 100.0, 100.0);
        assert_eq!(places(&narrow.children[0])[1], (0.0, 50.0, 100.0, 40.0));
    }

    #[test]
    fn a_lazy_grid_scrolled_to_a_cell_moves_its_scroll_view_there_once_a_generation() {
        let cells = |index, generation: u8| {
            scroll(
                Axis::Down,
                crate::column![
                    empty::<()>().min_size(0.0, 30.0),
                    lazy_grid(4, 100, (50.0, 20.0), |_| empty()).scroll_to(index, generation),
                ],
            )
        };
        let mut node = laid_out(cells(41, 1), 200.0, 100.0);
        // Row 10, under what is over the grid.
        assert_eq!(offset(&node), 230.0);
        let place = node.place;
        let mut typesetter = Typesetter::default();
        let crate::tree::Shown::Scroll(scrolled) = &mut node.shown else {
            unreachable!("a scroll view");
        };
        scrolled.offset = 0.0;
        node.update(cells(41, 1).into(), &mut Vec::new());
        node.allocate(place, &mut typesetter);
        assert_eq!(offset(&node), 0.0, "asked once");
        node.update(cells(8, 2).into(), &mut Vec::new());
        node.allocate(place, &mut typesetter);
        assert_eq!(offset(&node), 70.0);
    }

    #[test]
    fn a_scroll_view_at_its_end_stays_there_as_its_room_changes_and_one_short_of_it_stays_put() {
        let row = || {
            crate::overlay![scroll(
                Axis::Across,
                crate::row((0..10).map(|_| empty::<()>().min_size(50.0, 0.0))),
            )]
        };
        let mut typesetter = Typesetter::default();
        for (from, after) in [(300.0, 400.0), (100.0, 100.0)] {
            let mut node = laid_out(row(), 200.0, 40.0);
            let crate::tree::Shown::Scroll(scrolled) = &mut node.children[0].shown else {
                unreachable!("a scroll view");
            };
            scrolled.offset = from;
            node.allocate(
                Place {
                    width: 100.0,
                    ..node.place
                },
                &mut typesetter,
            );
            assert_eq!(offset(&node.children[0]), after, "scrolled to {from}");
        }
    }

    #[test]
    fn the_first_view_that_fits_its_room_shows_else_the_last() {
        let views = || {
            crate::view::first_fitting([
                empty::<()>().min_size(300.0, 20.0),
                empty::<()>().min_size(120.0, 20.0),
                empty::<()>().min_size(80.0, 20.0),
            ])
        };
        let shown = |width| {
            let node = laid_out(views(), width, 40.0);
            node.children
                .iter()
                .position(|child| node.shown.shows(child))
        };
        assert_eq!(shown(400.0), Some(0));
        assert_eq!(shown(200.0), Some(1));
        assert_eq!(shown(100.0), Some(2));
        assert_eq!(shown(50.0), Some(2), "the last when none fits");
    }

    #[test]
    fn a_lazy_grid_brings_cells_into_sight_scrolling_as_little_as_that_takes() {
        let cells = |first, last, generation: u8| {
            scroll(
                Axis::Down,
                lazy_grid(1, 100, (50.0, 20.0), |_| empty())
                    .scroll_into_view(first, last, generation),
            )
        };
        let mut node = laid_out(cells(2, 3, 1), 200.0, 100.0);
        assert_eq!(offset(&node), 0.0, "in sight already");
        let place = node.place;
        let mut typesetter = Typesetter::default();
        node.update(cells(9, 10, 2).into(), &mut Vec::new());
        node.allocate(place, &mut typesetter);
        assert_eq!(offset(&node), 120.0, "the last at the bottom");
        node.update(cells(3, 4, 3).into(), &mut Vec::new());
        node.allocate(place, &mut typesetter);
        assert_eq!(offset(&node), 60.0, "the first at the top");
    }

    #[test]
    fn the_first_and_last_cells_come_into_sight_with_the_room_around_them() {
        let cells = |first, last, generation: u8| {
            scroll(
                Axis::Down,
                crate::overlay![
                    lazy_grid(1, 10, (50.0, 20.0), |_| empty())
                        .scroll_into_view(first, last, generation)
                        .margin(Insets::all(8.0))
                ],
            )
        };
        let mut node = laid_out(cells(9, 9, 1), 200.0, 100.0);
        assert_eq!(offset(&node), 116.0, "to the end, past the last");
        let place = node.place;
        let mut typesetter = Typesetter::default();
        node.update(cells(5, 5, 2).into(), &mut Vec::new());
        node.allocate(place, &mut typesetter);
        assert_eq!(offset(&node), 108.0, "in sight already");
        node.update(cells(0, 0, 3).into(), &mut Vec::new());
        node.allocate(place, &mut typesetter);
        assert_eq!(offset(&node), 0.0, "to the start, before the first");
    }

    #[test]
    #[expect(
        clippy::trivially_copy_pass_by_ref,
        reason = "a kept view's maker takes what it is made of by reference"
    )]
    fn a_kept_view_is_made_again_only_once_what_it_is_made_of_changes() {
        thread_local! {
            static MADE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        }
        #[expect(
            clippy::trivially_copy_pass_by_ref,
            reason = "memo takes fn(&D) -> View<M>"
        )]
        fn made(width: &f32) -> crate::View<()> {
            MADE.with(|made| made.set(made.get() + 1));
            empty()
                .min_size(*width, 10.0)
                .align(Align::Start, Align::Start)
        }
        fn taller(width: &f32) -> crate::View<()> {
            empty()
                .min_size(*width, 20.0)
                .align(Align::Start, Align::Start)
        }
        let mut node = laid_out(memo(30.0, made), 200.0, 100.0);
        let place = node.place;
        let mut update = |view| {
            node.update(view, &mut Vec::new());
            node.allocate(place, &mut Typesetter::default());
            places(&node)
        };
        assert_eq!(update(memo(30.0, made)), [(0.0, 0.0, 30.0, 10.0)]);
        assert_eq!(MADE.with(std::cell::Cell::get), 1, "made once");
        assert_eq!(update(memo(50.0, made)), [(0.0, 0.0, 50.0, 10.0)]);
        assert_eq!(MADE.with(std::cell::Cell::get), 2);
        assert_eq!(update(memo(50.0, taller)), [(0.0, 0.0, 50.0, 20.0)]);
    }

    #[test]
    fn a_memoized_view_rebuilds_when_its_style_changes() {
        use meridian_style::{Choices, Scheme, Style};
        thread_local! {
            static STYLED_MADE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        }
        #[expect(
            clippy::trivially_copy_pass_by_ref,
            reason = "memo takes fn(&D) -> View<M>"
        )]
        fn made(width: &f32) -> crate::View<()> {
            STYLED_MADE.with(|n| n.set(n.get() + 1));
            empty()
                .min_size(*width, 10.0)
                .align(Align::Start, Align::Start)
        }
        let light = Style::new(Choices::default());
        let dark = Style::new(Choices {
            scheme: Scheme::Dark,
            ..Choices::default()
        });
        let mut node = laid_out(memo(30.0, made).styled_in(&light), 200.0, 100.0);
        assert_eq!(STYLED_MADE.with(std::cell::Cell::get), 1);
        node.update(memo(30.0, made).styled_in(&light), &mut Vec::new());
        assert_eq!(STYLED_MADE.with(std::cell::Cell::get), 1);
        node.update(memo(30.0, made).styled_in(&dark), &mut Vec::new());
        assert_eq!(STYLED_MADE.with(std::cell::Cell::get), 2);
    }

    #[test]
    fn a_lazy_popover_is_not_built_until_opened() {
        use std::rc::Rc;

        struct Host {
            built: Rc<std::cell::Cell<usize>>,
        }

        impl crate::Component for Host {
            type Message = ();
            fn update(&mut self, (): ()) {}
            fn view(&self, _: &crate::Context) -> Vec<crate::Surface<()>> {
                let counter = Rc::clone(&self.built);
                vec![crate::window(
                    "main",
                    crate::WindowOptions {
                        size: (200, 120),
                        ..crate::WindowOptions::default()
                    },
                    crate::button("Open").popover_on_press_lazy(
                        crate::Side::Bottom,
                        move || {
                            counter.set(counter.get() + 1);
                            crate::label("Popover Body")
                        },
                        None,
                    ),
                )]
            }
        }

        let built = Rc::new(std::cell::Cell::new(0usize));
        let host_built = Rc::clone(&built);
        let mut driver = crate::testing::Driver::new(move |_| Host { built: host_built });
        assert_eq!(built.get(), 0, "lazy popover not built before press");
        assert!(!driver.shows("Popover Body"));
        driver.press("Open");
        assert_eq!(built.get(), 1, "lazy popover built once when opened");
        assert!(driver.shows("Popover Body"));
    }

    #[test]
    fn a_view_tells_how_large_it_is_laid_out_once_each_time_that_changes() {
        let boxed = |width: f32| {
            crate::overlay![
                empty()
                    .min_size(width, 10.0)
                    .align(Align::Start, Align::Start)
                    .on_sized(|width, height| (width, height))
            ]
        };
        let mut node = laid_out(boxed(30.0), 200.0, 100.0);
        let mut told = Vec::new();
        node.tell_laid_out(&mut told);
        node.tell_laid_out(&mut told);
        assert_eq!(told, [(30.0, 10.0)]);
        let place = node.place;
        node.update(boxed(50.0).into(), &mut Vec::new());
        node.allocate(place, &mut Typesetter::default());
        node.tell_laid_out(&mut told);
        assert_eq!(told, [(30.0, 10.0), (50.0, 10.0)]);
    }

    #[test]
    fn a_view_tells_where_it_is_laid_out_on_its_surface_each_time_it_moves() {
        let boxed = |top: f32| {
            crate::column![
                empty().min_size(0.0, top),
                crate::overlay![
                    empty()
                        .min_size(20.0, 10.0)
                        .align(Align::Start, Align::Start)
                        .on_placed(|placed| placed)
                ]
                .margin(Insets {
                    left: 5.0,
                    ..Insets::default()
                }),
            ]
        };
        let mut node = laid_out(boxed(30.0), 200.0, 100.0);
        let mut told = Vec::new();
        node.tell_laid_out(&mut told);
        node.tell_laid_out(&mut told);
        let at = |x, y| Placed {
            x,
            y,
            width: 20.0,
            height: 10.0,
        };
        assert_eq!(told, [at(5.0, 30.0)]);
        let place = node.place;
        node.update(boxed(40.0).into(), &mut Vec::new());
        node.allocate(place, &mut Typesetter::default());
        node.tell_laid_out(&mut told);
        assert_eq!(told, [at(5.0, 30.0), at(5.0, 40.0)]);
    }

    #[test]
    fn a_scroll_view_tells_where_it_is_scrolled_to_once_each_time_it_moves() {
        let cells = |generation: u8| {
            scroll(
                Axis::Down,
                lazy_grid(1, 100, (50.0, 20.0), |_| empty()).scroll_to(10, generation),
            )
            .on_scrolled(|offset| offset)
        };
        let mut node = laid_out(cells(1), 200.0, 100.0);
        let mut told = Vec::new();
        node.tell_laid_out(&mut told);
        node.tell_laid_out(&mut told);
        assert_eq!(told, [200.0]);
        let place = node.place;
        node.update(cells(1).into(), &mut Vec::new());
        node.allocate(place, &mut Typesetter::default());
        node.tell_laid_out(&mut told);
        assert_eq!(told, [200.0], "not moved");
        let crate::tree::Shown::Scroll(scrolled) = &mut node.shown else {
            unreachable!("a scroll view");
        };
        scrolled.offset = 40.0;
        node.tell_laid_out(&mut told);
        assert_eq!(told, [200.0, 40.0]);
    }

    #[test]
    fn a_view_takes_no_more_than_its_most_and_wraps_its_text_there() {
        let text = "Words enough to go on well past the most it is to take";
        let mut typesetter = Typesetter::default();
        let mut whole = Node::<()>::new(label(text).wrap().into());
        let (_, natural) = whole.measure(Axis::Across, None, &mut typesetter);
        assert!(natural > 200.0, "{natural}");
        let mut held = laid_out(
            crate::column![
                label::<()>(text)
                    .wrap()
                    .max_width(100.0)
                    .margin(Insets::all(5.0))
            ],
            400.0,
            200.0,
        );
        assert_eq!(held.measure(Axis::Across, None, &mut typesetter).1, 110.0);
        let line = whole.measure(Axis::Down, None, &mut typesetter).1;
        assert_eq!(held.children[0].place.width, 100.0, "stretched no further");
        assert!(held.children[0].place.height > 2.0 * line, "wrapped");
    }

    #[test]
    fn a_fixed_width_holds_whatever_is_in_it() {
        let name = "Screenshot_20230528_232533_long_name_without_spaces.png";
        let held = |width: fn(crate::View<()>) -> crate::View<()>| {
            let column = crate::column![label::<()>(name).wrap_words()].into();
            laid_out(width(column).align(Align::End, Align::Fill), 400.0, 200.0)
        };
        let stretched = held(|column| column.max_width(150.0));
        assert!(stretched.place.width > 150.0, "{}", stretched.place.width);
        let fixed = held(|column| column.fixed_width(150.0));
        assert_eq!(fixed.place.width, 150.0, "its width");
        assert_eq!(fixed.place.x, 250.0, "at the end");
        assert_eq!(
            fixed.children[0].place.width, 150.0,
            "what is in it laid out in it"
        );
    }

    #[test]
    fn a_view_takes_its_share_of_the_room_across() {
        let node = laid_out(
            crate::overlay![
                empty::<()>().width_fraction(0.25),
                empty().width_fraction(0.5).align(Align::End, Align::Fill),
                empty().width_fraction(3.0),
            ],
            200.0,
            10.0,
        );
        let placed: Vec<(f32, f32)> = node
            .children
            .iter()
            .map(|child| (child.place.x, child.place.width))
            .collect();
        assert_eq!(placed, [(0.0, 50.0), (100.0, 100.0), (0.0, 200.0)]);
    }

    #[test]
    fn a_view_cut_down_takes_no_more_and_lays_out_what_is_in_it_whole() {
        let node = laid_out(
            crate::column![
                empty::<()>().min_size(0.0, 10.0),
                crate::column![
                    empty().min_size(0.0, 30.0),
                    scroll(Axis::Down, empty().min_size(0.0, 100.0)).max_content_size(20.0),
                ]
                .visible_height(5.0),
                empty().min_size(0.0, 10.0),
            ],
            100.0,
            100.0,
        );
        assert_eq!(
            places(&node),
            [
                (0.0, 0.0, 100.0, 10.0),
                (0.0, 10.0, 100.0, 5.0),
                (0.0, 15.0, 100.0, 10.0)
            ]
        );
        assert_eq!(
            places(&node.children[1]),
            [(0.0, 0.0, 100.0, 30.0), (0.0, 30.0, 100.0, 20.0)]
        );
    }

    #[test]
    fn an_ellipsized_label_takes_less_than_its_text() {
        let mut typesetter = Typesetter::default();
        let mut whole = Node::<()>::new(label("Something long to cut short").into());
        let mut cut = Node::<()>::new(label("Something long to cut short").ellipsize().into());
        let (least, natural) = whole.measure(Axis::Across, None, &mut typesetter);
        assert_eq!(least, natural);
        let (least, cut_natural) = cut.measure(Axis::Across, None, &mut typesetter);
        assert_eq!(cut_natural, natural);
        assert!(least > 0.0 && least < natural / 4.0);
    }

    #[test]
    fn a_label_cut_in_its_middle_keeps_the_end_of_its_text() {
        let mut typesetter = Typesetter::default();
        let text = "a-file-whose-name-is-much-too-long.pdf";
        let natural = Node::<()>::new(label(text).into())
            .measure(Axis::Across, None, &mut typesetter)
            .1;
        let mut last = |view: crate::View<()>, room: f32| {
            let mut node = Node::<()>::new(view);
            node.allocate(
                Place {
                    x: 0.0,
                    y: 0.0,
                    width: room,
                    height: 20.0,
                },
                &mut typesetter,
            );
            match &node.shown {
                crate::tree::Shown::Label(text) => text
                    .shown()
                    .and_then(|shown| shown.runs.last()?.glyphs.last().map(|glyph| glyph.id)),
                _ => unreachable!("a label"),
            }
        };
        let whole = last(label(text).ellipsize().into(), natural - 1.0);
        let middle = last(label(text).ellipsize_in_middle().into(), natural / 2.0);
        let end = last(label(text).ellipsize().into(), natural / 2.0);
        let ends_in = |cut: &str| {
            let set = Typesetter::default().set(cut, &Font::BODY, None);
            set.runs.last()?.glyphs.last().map(|glyph| glyph.id)
        };
        assert_eq!(middle, ends_in("f"));
        assert_eq!(end, ends_in("…"));
        assert_eq!(whole, end, "cut at its end by a pixel");
    }

    #[test]
    fn a_wrapped_label_is_as_tall_as_its_lines_at_the_width_it_is_given() {
        let mut typesetter = Typesetter::default();
        let text = "one one one one one one";
        let mut line = Node::<()>::new(label("one").into());
        let (width, _) = line.measure(Axis::Across, None, &mut typesetter);
        let (height, _) = line.measure(Axis::Down, None, &mut typesetter);
        let mut wrapped = Node::<()>::new(label(text).wrap().into());
        let (least, natural) = wrapped.measure(Axis::Across, None, &mut typesetter);
        assert!(least <= width && natural > 4.0 * width, "{least} {natural}");
        let (tall, _) = wrapped.measure(Axis::Down, Some(width + 1.0), &mut typesetter);
        assert!(
            (tall - 6.0 * height).abs() <= 1.0,
            "{tall} for {height} a line"
        );
        let (wide, _) = wrapped.measure(Axis::Down, Some(natural), &mut typesetter);
        assert_eq!(wide, height);

        let node = laid_out(
            crate::column![label::<()>(text).max_lines(2), empty()],
            width + 1.0,
            200.0,
        );
        assert!((node.children[0].place.height - 2.0 * height).abs() <= 1.0);
        assert!(node.children[1].place.y < 3.0 * height);
    }

    #[test]
    fn a_wrapped_label_narrower_than_its_room_is_as_tall_as_its_lines_at_its_own_width() {
        let text = "one one one one one one";
        let mut node = laid_out(
            crate::column![
                label::<()>(text)
                    .wrap()
                    .max_text_width(60.0)
                    .align(Align::Center, Align::Start),
                empty(),
            ],
            200.0,
            200.0,
        );
        let (height, below) = (node.children[0].place.height, node.children[1].place.y);
        let crate::tree::Shown::Label(text) = &mut node.children[0].shown else {
            unreachable!()
        };
        let lines = text.shown().map_or(0.0, |set| set.height).ceil();
        assert!(lines > 0.0);
        assert_eq!((height, below), (lines, lines));
    }

    #[test]
    fn pages_are_as_tall_as_their_text_wraps_at_their_width() {
        let mut typesetter = Typesetter::default();
        let mut line = Node::<()>::new(label("one").into());
        let (width, _) = line.measure(Axis::Across, None, &mut typesetter);
        let (height, _) = line.measure(Axis::Down, None, &mut typesetter);
        let text = "one one one";
        let node = laid_out(
            crate::column![
                crate::view::carousel(Axis::Across, [label::<()>(text).wrap().into(), empty()]),
                empty(),
            ],
            width + 1.0,
            200.0,
        );
        let tall = node.children[0].place.height;
        assert!(
            (tall - 3.0 * height).abs() <= 1.0,
            "{tall} for {height} a line"
        );
    }

    #[test]
    fn a_label_asks_for_no_more_than_it_takes_at_most_unless_it_cannot_be_narrower() {
        let mut typesetter = Typesetter::default();
        let text = "a long line of text to cut short";
        let mut measured = |view: crate::view::View<()>| {
            Node::new(view).measure(Axis::Across, None, &mut typesetter)
        };
        let (_, whole) = measured(label(text).into());
        assert!(whole > 100.0);
        assert_eq!(
            measured(label(text).ellipsize().max_text_width(100.0).into()).1,
            100.0
        );
        assert_eq!(
            measured(label("short").ellipsize().max_text_width(1000.0).into()),
            { measured(label("short").ellipsize().into()) }
        );
        // Neither cut short nor wrapped, it takes all of its line.
        assert_eq!(
            measured(label(text).max_text_width(100.0).into()),
            (whole, whole)
        );
    }

    #[test]
    fn a_fitting_label_is_as_large_as_it_may_be_unless_it_is_wider_than_high() {
        let mut typesetter = Typesetter::default();
        let mut font = |text: &str| {
            let mut node = Node::<()>::new(label(text).shrink_to_fit(40.0).into());
            let (width, _) = node.measure(Axis::Across, None, &mut typesetter);
            let (height, _) = node.measure(Axis::Down, None, &mut typesetter);
            match &node.shown {
                crate::tree::Shown::Label(text) => (text.font.pixels(), width, height),
                _ => unreachable!("a label"),
            }
        };
        let (narrow, _, _) = font("J");
        assert_eq!(narrow, 40.0);
        let (wide, width, height) = font("WWWW");
        assert!(wide < 40.0, "{wide}");
        assert!(
            (width - 40.0 * height / wide).abs() <= 2.0,
            "{width} wide, {height} high"
        );
    }

    #[test]
    fn wrap_box_flows_items_across_lines_and_fits_responsive_columns() {
        // Inline flow wrapping: 3 items of 80px with 10px gap in 200px width => 2 on line 1, 1 on line 2.
        let flow = crate::wrap_box![
            empty().min_size(80.0, 24.0),
            empty().min_size(80.0, 30.0),
            empty().min_size(80.0, 20.0),
        ]
        .grid_spacing(10.0, 8.0);
        let node = laid_out::<()>(flow, 200.0, 200.0);
        let places: Vec<_> = node.children.iter().map(|c| c.place).collect();
        assert!((places[0].x - 0.0).abs() < 0.01);
        assert!((places[0].y - 0.0).abs() < 0.01);
        assert!((places[1].x - 90.0).abs() < 0.01);
        assert!((places[1].y - 0.0).abs() < 0.01);
        assert!((places[2].x - 0.0).abs() < 0.01);
        assert!((places[2].y - 38.0).abs() < 0.01);

        // Height-for-width inside a vertical scroll container.
        let scrolled = scroll(
            Axis::Down,
            crate::wrap_box![
                empty().min_size(120.0, 40.0),
                empty().min_size(120.0, 40.0),
                empty().min_size(120.0, 40.0),
            ]
            .grid_spacing(10.0, 12.0)
            .item_width(120.0, 240.0),
        );
        let root = laid_out::<()>(scrolled, 300.0, 200.0);
        let wrapped = &root.children[0];
        // At 300px with min=120, gap=10: 2 columns of 145px each -> 2 rows = 40 + 12 + 40 = 92px.
        assert!((wrapped.children[0].place.width - 145.0).abs() < 0.01);
        assert!((wrapped.children[1].place.x - 155.0).abs() < 0.01);
        assert!((wrapped.children[2].place.y - 52.0).abs() < 0.01);
    }

    #[test]
    fn selectable_label_measures_natural_width_and_wraps() {
        let mut typesetter = Typesetter::default();
        let plain = Node::<()>::new(label("Meridian selectable text").into())
            .measure(Axis::Across, None, &mut typesetter)
            .1;
        let selectable = Node::<()>::new(label("Meridian selectable text").selectable().into())
            .measure(Axis::Across, None, &mut typesetter)
            .1;
        assert!((plain - selectable).abs() <= 2.0, "{plain} vs {selectable}");

        let wrapped = label("one two three four five six seven eight")
            .wrap()
            .selectable();
        let mut node = Node::<()>::new(wrapped.into());
        let one_line = node.measure(Axis::Down, Some(600.0), &mut typesetter).1;
        let multi = node.measure(Axis::Down, Some(60.0), &mut typesetter).1;
        assert!(multi > one_line * 1.5, "{one_line} vs {multi}");
    }

    #[test]
    fn lazy_list_virtualizes_variable_height_rows_and_scrolls_to_index() {
        let built = std::rc::Rc::new(std::cell::Cell::new(0_usize));
        let counter = std::rc::Rc::clone(&built);
        let list = crate::lazy_list(10_000, 40.0, move |at| {
            counter.set(counter.get() + 1);
            let h = match at % 3 {
                0 => 30.0,
                1 => 90.0,
                _ => 45.0,
            };
            empty().min_size(0.0, h)
        })
        .spacing(6.0);
        let root = laid_out::<()>(scroll(Axis::Down, list), 300.0, 200.0);
        let rows = &root.children[0];
        assert!(
            rows.children.len() < 20,
            "only visible rows + overscan built, got {}",
            rows.children.len()
        );
        assert!(built.get() < 20, "built {}", built.get());
        // Row 0 = 30px at y=0, row 1 = 90px at y=36, row 2 = 45px at y=132.
        assert!((rows.children[0].place.y - 0.0).abs() < 0.01);
        assert!((rows.children[0].place.height - 30.0).abs() < 0.01);
        assert!((rows.children[1].place.y - 36.0).abs() < 0.01);
        assert!((rows.children[1].place.height - 90.0).abs() < 0.01);
        assert!((rows.children[2].place.y - 132.0).abs() < 0.01);
        assert!((rows.children[2].place.height - 45.0).abs() < 0.01);

        // Scrolling directly to row 500 builds rows around 500, not 0..500.
        let jumped = crate::lazy_list(10_000, 40.0, |at| {
            empty().min_size(0.0, if at % 2 == 0 { 30.0 } else { 70.0 })
        })
        .scroll_to(500, 1_u32);
        let root = laid_out::<()>(scroll(Axis::Down, jumped), 300.0, 200.0);
        let crate::tree::Shown::LazyList(lazy) = &root.children[0].shown else {
            unreachable!("lazy list");
        };
        assert!(lazy.built.contains(&500), "built {:?}", lazy.built);
        assert!(!lazy.built.contains(&0));
        assert!(lazy.built.len() < 20);
    }

    #[test]
    fn scroll_bounds_reports_initial_state_end_detection_and_content_growth() {
        let make_scroll = |content_height: f32| {
            scroll(Axis::Down, empty().min_size(100.0, content_height))
                .on_scrolled_bounds(|bounds| bounds)
        };
        let mut node = Node::new(make_scroll(500.0).into());
        let mut typesetter = Typesetter::default();
        node.allocate_root(
            Place {
                x: 0.0,
                y: 0.0,
                width: 100.0,
                height: 200.0,
            },
            &mut typesetter,
        );
        let mut told = Vec::new();
        node.tell_laid_out(&mut told);
        assert_eq!(told.len(), 1);
        assert_eq!(told[0].offset, 0.0);
        assert_eq!(told[0].viewport, 200.0);
        assert_eq!(told[0].content, 500.0);
        assert_eq!(told[0].max_offset, 300.0);
        assert!(!told[0].at_end);

        // No duplicate message when nothing changed.
        told.clear();
        node.tell_laid_out(&mut told);
        assert!(told.is_empty());

        // Scrolling to the end reports at_end = true.
        if let crate::tree::Shown::Scroll(scrolled) = &mut node.shown {
            scrolled.offset = 300.0;
        }
        node.allocate_root(node.place, &mut typesetter);
        node.tell_laid_out(&mut told);
        assert_eq!(told.len(), 1);
        assert!(told[0].at_end);
        assert_eq!(told[0].offset, 300.0);

        // Growing content leaves offset at 300 while max_offset grows to 500 (at_end becomes false).
        node.update(make_scroll(700.0).into(), &mut Vec::new());
        node.allocate_root(node.place, &mut typesetter);
        told.clear();
        node.tell_laid_out(&mut told);
        assert_eq!(told.len(), 1);
        assert_eq!(told[0].content, 700.0);
        assert_eq!(told[0].max_offset, 500.0);
        assert!(!told[0].at_end);
    }

    #[test]
    fn scroll_to_and_jump_to_set_offset_per_generation_and_clamp() {
        let viewport = Place {
            x: 0.0,
            y: 0.0,
            width: 100.0,
            height: 200.0,
        };
        let make = |target: Option<(f32, u32, bool)>| {
            let view =
                scroll::<crate::view::ScrollBounds>(Axis::Down, empty().min_size(100.0, 600.0))
                    .on_scrolled_bounds(|bounds| bounds);
            match target {
                Some((offset, generation, true)) => view.scroll_to(offset, generation),
                Some((offset, generation, false)) => view.jump_to(offset, generation),
                None => view,
            }
        };

        let mut typesetter = Typesetter::default();
        let mut node = Node::new(make(Some((f32::INFINITY, 1, true))).into());
        node.allocate_root(viewport, &mut typesetter);
        let crate::tree::Shown::Scroll(scrolled) = &node.shown else {
            unreachable!("scroll");
        };
        assert_eq!(scrolled.offset, 400.0);
        assert!(scrolled.glide.is_none());

        // Same generation does not overwrite user scrolling.
        if let crate::tree::Shown::Scroll(scrolled) = &mut node.shown {
            scrolled.offset = 120.0;
        }
        node.update(make(Some((f32::INFINITY, 1, true))).into(), &mut Vec::new());
        node.allocate_root(viewport, &mut typesetter);
        let crate::tree::Shown::Scroll(scrolled) = &node.shown else {
            unreachable!("scroll");
        };
        assert_eq!(scrolled.offset, 120.0);

        // New generation with scroll_to glides smoothly after initial layout.
        node.update(make(Some((300.0, 2, true))).into(), &mut Vec::new());
        node.allocate_root(viewport, &mut typesetter);
        let crate::tree::Shown::Scroll(scrolled) = &node.shown else {
            unreachable!("scroll");
        };
        assert_eq!(scrolled.offset, 300.0);
        assert!(scrolled.glide.is_some());

        // jump_to snaps immediately and cancels active glide.
        node.update(make(Some((50.0, 3, false))).into(), &mut Vec::new());
        node.allocate_root(viewport, &mut typesetter);
        let crate::tree::Shown::Scroll(scrolled) = &node.shown else {
            unreachable!("scroll");
        };
        assert_eq!(scrolled.offset, 50.0);
        assert!(scrolled.glide.is_none());

        // NaN and negative offsets clamp safely to 0.0.
        node.update(make(Some((f32::NAN, 4, false))).into(), &mut Vec::new());
        node.allocate_root(viewport, &mut typesetter);
        let crate::tree::Shown::Scroll(scrolled) = &node.shown else {
            unreachable!("scroll");
        };
        assert_eq!(scrolled.offset, 0.0);

        node.update(make(Some((-40.0, 5, false))).into(), &mut Vec::new());
        node.allocate_root(viewport, &mut typesetter);
        let crate::tree::Shown::Scroll(scrolled) = &node.shown else {
            unreachable!("scroll");
        };
        assert_eq!(scrolled.offset, 0.0);
    }

    #[test]
    fn preserve_anchor_keeps_pixel_offset_on_prepend_spinner_removal_and_trim() {
        let viewport = Place {
            x: 0.0,
            y: 0.0,
            width: 200.0,
            height: 200.0,
        };
        let make = |items: &[(&str, f32)], jump: Option<(f32, u32)>| {
            let rows: Vec<crate::View<crate::view::ScrollBounds>> = items
                .iter()
                .map(|&(id, height)| {
                    crate::column![empty().min_size(200.0, height).key("body")]
                        .key(id)
                        .into()
                })
                .collect();
            let view = scroll(Axis::Down, crate::column(rows))
                .preserve_anchor()
                .on_scrolled_bounds(|bounds| bounds);
            match jump {
                Some((offset, generation)) => view.jump_to(offset, generation),
                None => view,
            }
        };

        let mut typesetter = Typesetter::default();
        let initial = [
            ("loading", 32.0),
            ("m10", 80.0),
            ("m11", 80.0),
            ("m12", 80.0),
            ("m13", 80.0),
        ];
        let mut node = Node::new(make(&initial, Some((10.0, 1))).into());
        node.allocate_root(viewport, &mut typesetter);

        let screen_y = |root: &Node<crate::view::ScrollBounds>, idx: usize| {
            root.children[0].place.y + root.children[0].children[idx].place.y
        };
        assert_eq!(screen_y(&node, 1), 22.0);

        // Remove top loading indicator and prepend three older messages (total 210 px).
        let prepended = [
            ("m7", 70.0),
            ("m8", 70.0),
            ("m9", 70.0),
            ("m10", 80.0),
            ("m11", 80.0),
            ("m12", 80.0),
            ("m13", 80.0),
        ];
        node.update(make(&prepended, Some((10.0, 1))).into(), &mut Vec::new());
        node.allocate_root(viewport, &mut typesetter);
        let crate::tree::Shown::Scroll(scrolled) = &node.shown else {
            unreachable!("scroll");
        };
        assert_eq!(scrolled.offset, 188.0);
        assert!(scrolled.glide.is_none());
        assert_eq!(screen_y(&node, 3), 22.0);

        // Evict two oldest messages from above the viewport while keeping m10 at the same pixel.
        let trimmed = [
            ("m9", 70.0),
            ("m10", 80.0),
            ("m11", 80.0),
            ("m12", 80.0),
            ("m13", 80.0),
        ];
        node.update(make(&trimmed, Some((10.0, 1))).into(), &mut Vec::new());
        node.allocate_root(viewport, &mut typesetter);
        let crate::tree::Shown::Scroll(scrolled) = &node.shown else {
            unreachable!("scroll");
        };
        assert_eq!(scrolled.offset, 48.0);
        assert_eq!(screen_y(&node, 1), 22.0);

        // An explicit new jump_to generation overrides anchor preservation.
        node.update(
            make(&trimmed, Some((f32::INFINITY, 2))).into(),
            &mut Vec::new(),
        );
        node.allocate_root(viewport, &mut typesetter);
        let crate::tree::Shown::Scroll(scrolled) = &node.shown else {
            unreachable!("scroll");
        };
        assert_eq!(scrolled.offset, 190.0);
    }

    #[test]
    fn preserve_anchor_works_from_top_with_scroll_insets_and_horizontal_axis() {
        let mut typesetter = Typesetter::default();
        let make_inset = |items: &[(&str, f32)]| {
            let rows: Vec<crate::View<()>> = items
                .iter()
                .map(|&(id, height)| empty().min_size(200.0, height).key(id))
                .collect();
            scroll(Axis::Down, crate::column(rows))
                .scroll_insets(56.0, 24.0)
                .preserve_anchor()
        };
        let viewport = Place {
            x: 0.0,
            y: 0.0,
            width: 200.0,
            height: 240.0,
        };
        let mut node = Node::new(make_inset(&[("m10", 80.0), ("m11", 80.0), ("m12", 80.0)]).into());
        node.allocate_root(viewport, &mut typesetter);
        assert_eq!(
            node.children[0].place.y + node.children[0].children[0].place.y,
            56.0
        );

        node.update(
            make_inset(&[
                ("m8", 90.0),
                ("m9", 60.0),
                ("m10", 80.0),
                ("m11", 80.0),
                ("m12", 80.0),
            ])
            .into(),
            &mut Vec::new(),
        );
        node.allocate_root(viewport, &mut typesetter);
        let crate::tree::Shown::Scroll(scrolled) = &node.shown else {
            unreachable!("scroll");
        };
        assert_eq!(scrolled.offset, 150.0);
        assert_eq!(
            node.children[0].place.y + node.children[0].children[2].place.y,
            56.0
        );

        // Horizontal scroll preserves x anchor on prepend as well.
        let make_across = |items: &[(&str, f32)]| {
            let cells: Vec<crate::View<()>> = items
                .iter()
                .map(|&(id, width)| empty().min_size(width, 100.0).key(id))
                .collect();
            scroll(Axis::Across, crate::row(cells)).preserve_anchor()
        };
        let mut horiz =
            Node::new(make_across(&[("c1", 100.0), ("c2", 100.0), ("c3", 100.0)]).into());
        horiz.allocate_root(
            Place {
                x: 0.0,
                y: 0.0,
                width: 150.0,
                height: 100.0,
            },
            &mut typesetter,
        );
        if let crate::tree::Shown::Scroll(scrolled) = &mut horiz.shown {
            scrolled.offset = 25.0;
        }
        horiz.allocate_root(horiz.place, &mut typesetter);
        horiz.update(
            make_across(&[("c0", 120.0), ("c1", 100.0), ("c2", 100.0), ("c3", 100.0)]).into(),
            &mut Vec::new(),
        );
        horiz.allocate_root(horiz.place, &mut typesetter);
        let crate::tree::Shown::Scroll(scrolled) = &horiz.shown else {
            unreachable!("scroll");
        };
        assert_eq!(scrolled.offset, 145.0);
        assert_eq!(
            horiz.children[0].place.x + horiz.children[0].children[1].place.x,
            -25.0
        );
    }

    #[test]
    fn scroll_offset_reapplies_after_none_and_defers_past_zero_sized_layout() {
        let make = |target: Option<(f32, u32)>| {
            let view = scroll::<()>(Axis::Down, empty().min_size(100.0, 600.0));
            match target {
                Some((offset, generation)) => view.jump_to(offset, generation),
                None => view,
            }
        };

        let mut typesetter = Typesetter::default();
        let mut node = Node::new(make(Some((f32::INFINITY, 1))).into());
        node.allocate_root(
            Place {
                x: 0.0,
                y: 0.0,
                width: 100.0,
                height: 0.0,
            },
            &mut typesetter,
        );
        let crate::tree::Shown::Scroll(scrolled) = &node.shown else {
            unreachable!("scroll");
        };
        assert_eq!(scrolled.applied_target, None);

        let viewport = Place {
            x: 0.0,
            y: 0.0,
            width: 100.0,
            height: 200.0,
        };
        node.allocate_root(viewport, &mut typesetter);
        let crate::tree::Shown::Scroll(scrolled) = &node.shown else {
            unreachable!("scroll");
        };
        assert_eq!(scrolled.offset, 400.0);

        if let crate::tree::Shown::Scroll(scrolled) = &mut node.shown {
            scrolled.offset = 120.0;
        }
        node.update(make(None).into(), &mut Vec::new());
        node.allocate_root(viewport, &mut typesetter);
        node.update(make(Some((f32::INFINITY, 1))).into(), &mut Vec::new());
        node.allocate_root(viewport, &mut typesetter);
        let crate::tree::Shown::Scroll(scrolled) = &node.shown else {
            unreachable!("scroll");
        };
        assert_eq!(scrolled.offset, 400.0);
    }

    #[test]
    fn scroll_to_glides_when_lazy_list_grows_past_pre_lazy_most() {
        let viewport = Place {
            x: 0.0,
            y: 0.0,
            width: 100.0,
            height: 200.0,
        };
        let make = |target: Option<(f32, u32)>| {
            let list = crate::lazy_list(30, 20.0, |idx| {
                let h = if idx >= 20 { 60.0 } else { 20.0 };
                empty().min_size(100.0, h)
            });
            let view = scroll::<()>(Axis::Down, list);
            match target {
                Some((offset, generation)) => view.scroll_to(offset, generation),
                None => view,
            }
        };

        let mut typesetter = Typesetter::default();
        let mut node = Node::new(make(None).into());
        node.allocate_root(viewport, &mut typesetter);
        let initial_most = match &node.shown {
            crate::tree::Shown::Scroll(scrolled) => scrolled.most,
            _ => unreachable!("scroll"),
        };
        assert_eq!(initial_most, 400.0);

        if let crate::tree::Shown::Scroll(scrolled) = &mut node.shown {
            scrolled.offset = initial_most;
        }
        node.update(make(Some((f32::INFINITY, 1))).into(), &mut Vec::new());
        node.allocate_root(viewport, &mut typesetter);
        let crate::tree::Shown::Scroll(scrolled) = &node.shown else {
            unreachable!("scroll");
        };
        assert!(scrolled.offset > initial_most);
        assert!(
            scrolled.glide.is_some(),
            "animated scroll_to glides when lazy heights extend max_offset"
        );
    }

    #[test]
    fn preserve_anchor_ignores_offscreen_items_and_clears_on_axis_change() {
        let viewport = Place {
            x: 0.0,
            y: 0.0,
            width: 200.0,
            height: 200.0,
        };
        let mut typesetter = Typesetter::default();

        // Unkeyed hero taller than viewport with a keyed item below it: growing the hero must not
        // pull the viewport down toward the off-screen keyed item.
        let make_hero = |hero_h: f32| -> crate::View<()> {
            scroll(
                Axis::Down,
                crate::column![
                    empty().min_size(200.0, hero_h),
                    empty().min_size(200.0, 80.0).key("footer"),
                ],
            )
            .preserve_anchor()
            .into()
        };
        let mut hero = Node::new(make_hero(300.0));
        hero.allocate_root(viewport, &mut typesetter);
        hero.update(make_hero(420.0), &mut Vec::new());
        hero.allocate_root(viewport, &mut typesetter);
        let crate::tree::Shown::Scroll(scrolled) = &hero.shown else {
            unreachable!("scroll");
        };
        assert_eq!(scrolled.offset, 0.0);

        // Switching scroll axis clears stale anchors from the previous axis.
        let mut axis_switch = Node::new(
            scroll(
                Axis::Down,
                crate::column![
                    empty().min_size(200.0, 120.0).key("a"),
                    empty().min_size(200.0, 120.0).key("b"),
                ],
            )
            .preserve_anchor()
            .into(),
        );
        axis_switch.allocate_root(viewport, &mut typesetter);
        let horiz: crate::View<()> = scroll(
            Axis::Across,
            crate::row![
                empty().min_size(150.0, 100.0).key("a"),
                empty().min_size(150.0, 100.0).key("b"),
            ],
        )
        .preserve_anchor()
        .into();
        axis_switch.update(horiz, &mut Vec::new());
        let crate::tree::Shown::Scroll(scrolled) = &axis_switch.shown else {
            unreachable!("scroll");
        };
        assert!(scrolled.anchors.is_empty());
    }

    #[test]
    fn preserve_anchor_anchors_outermost_keyed_row_across_child_changes() {
        let viewport = Place {
            x: 0.0,
            y: 0.0,
            width: 200.0,
            height: 200.0,
        };
        let mut typesetter = Typesetter::default();

        // Keyed row containing 10 keyed child chips and a transient footer button: anchoring uses
        // the outermost keyed row so internal children do not exhaust MAX_SCROLL_ANCHORS and
        // internal growth or transient child removal keeps the row's top fixed.
        let make_rows = |items: &[(&str, f32, bool)]| -> crate::View<()> {
            let rows: Vec<crate::View<()>> = items
                .iter()
                .map(|&(id, body_h, show_edit)| {
                    let chips: Vec<crate::View<()>> = (0..10)
                        .map(|n| empty().min_size(10.0, 20.0).key(format!("chip-{n}")))
                        .collect();
                    let mut parts: Vec<crate::View<()>> = vec![
                        empty().min_size(200.0, body_h).key("body"),
                        crate::row(chips).into(),
                    ];
                    if show_edit {
                        parts.push(empty().min_size(200.0, 20.0).key("edit"));
                    }
                    crate::column(parts).key(id).into()
                })
                .collect();
            scroll(Axis::Down, crate::column(rows))
                .preserve_anchor()
                .into()
        };
        let mut chat = Node::new(make_rows(&[
            ("m10", 80.0, true),
            ("m11", 80.0, false),
            ("m12", 80.0, false),
        ]));
        chat.allocate_root(viewport, &mut typesetter);
        if let crate::tree::Shown::Scroll(scrolled) = &mut chat.shown {
            scrolled.offset = 40.0;
        }
        chat.allocate_root(viewport, &mut typesetter);
        assert_eq!(
            chat.children[0].place.y + chat.children[0].children[0].place.y,
            -40.0
        );

        // Prepend m9 (90 px), grow m10's body by 50 px, and drop m10's transient edit button.
        chat.update(
            make_rows(&[
                ("m9", 70.0, false),
                ("m10", 130.0, false),
                ("m11", 80.0, false),
                ("m12", 80.0, false),
            ]),
            &mut Vec::new(),
        );
        chat.allocate_root(viewport, &mut typesetter);
        assert_eq!(
            chat.children[0].place.y + chat.children[0].children[1].place.y,
            -40.0
        );

        // Removing m10 still falls back to m11 (not crowded out by m10's 10 keyed chips).
        let m11_y_before = chat.children[0].place.y + chat.children[0].children[2].place.y;
        chat.update(
            make_rows(&[
                ("m8", 50.0, false),
                ("m9", 70.0, false),
                ("m11", 80.0, false),
                ("m12", 80.0, false),
            ]),
            &mut Vec::new(),
        );
        chat.allocate_root(viewport, &mut typesetter);
        assert_eq!(
            chat.children[0].place.y + chat.children[0].children[2].place.y,
            m11_y_before
        );
    }
}
