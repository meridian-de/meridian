//! Laying views out: each asked how much room it takes, then given its
//! place, a width first and the height it takes at that width.

use std::{cell::Cell as Shared, time::Instant};

use meridian_text::{Breaks, Justify, Set, Typesetter};

use crate::{
    entry::{self, Field},
    tree::{Lazy, Node, Place, Scrolled, Shown, Text},
    view::{Align, Axis, Cell, Corner, Insets, Key, Label, ScrollTo, Slide},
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

impl<M> Node<M> {
    pub(crate) fn measure(
        &mut self,
        axis: Axis,
        for_size: Option<f32>,
        typesetter: &mut Typesetter,
    ) -> (f32, f32) {
        let asked = for_size.map(f32::to_bits);
        let surface = self.surface_laid_out();
        if let Some(&(_, _, _, measure)) = self.measured.iter().find(|(along, given, on, _)| {
            *along == axis && given.map(f32::to_bits) == asked && *on == surface
        }) {
            return measure;
        }
        let margin = self.layout.margin;
        let across = index(axis.other());
        let inner = for_size.map(|size| {
            let inner = (size - margin.along(axis.other())).max(0.0);
            self.layout.most[across]
                .map_or(inner, |most| inner.min(most.max(self.layout.least[across])))
        });
        let inner = match (self.layout.clamp, axis, inner) {
            (Some((most, tightening)), Axis::Down, Some(width)) => {
                let least = self.measure_padded(Axis::Across, None, typesetter).0;
                Some(clamped(width, least, most, tightening))
            }
            _ => inner,
        };
        let (least, mut natural) = self.measure_padded(axis, inner, typesetter);
        if let (Some((most, tightening)), Axis::Across) = (self.layout.clamp, axis) {
            let lower = tightening.min(most).max(least);
            natural = natural
                .min(lower + 3.0 * (lower.max(most) - lower))
                .max(least);
        }
        let requested = self.layout.least[index(axis)];
        let least = least.max(requested);
        let most = self.layout.most[index(axis)].map_or(f32::INFINITY, |most| most.max(least));
        let mut measure = (
            least + margin.along(axis),
            natural.max(requested).min(most) + margin.along(axis),
        );
        if axis == Axis::Down
            && let Some(cut) = self.layout.cut
        {
            let cut = cut + margin.along(axis);
            measure = (measure.0.min(cut), measure.1.min(cut));
        }
        if self.measured.len() == MEASURES {
            self.measured.remove(0);
        }
        self.measured.push((axis, for_size, surface, measure));
        measure
    }

    /// What is in it measures along `axis`, given `for_size` the other
    /// way, with its padding: what is in it is measured in what the padding
    /// leaves.
    fn measure_padded(
        &mut self,
        axis: Axis,
        for_size: Option<f32>,
        typesetter: &mut Typesetter,
    ) -> (f32, f32) {
        let padding = self.layout.padding;
        let inner = for_size.map(|size| (size - padding.along(axis.other())).max(0.0));
        let (least, natural) = self.measure_content(axis, inner, typesetter);
        (least + padding.along(axis), natural + padding.along(axis))
    }

    #[expect(clippy::too_many_lines, reason = "a measure for each kind of view")]
    fn measure_content(
        &mut self,
        axis: Axis,
        for_size: Option<f32>,
        typesetter: &mut Typesetter,
    ) -> (f32, f32) {
        match &mut self.shown {
            // A picture takes the room it is given and covers it, as a
            // path is drawn across it.
            Shown::Empty | Shown::Picture(_) | Shown::Path(_) => (0.0, 0.0),
            Shown::Spinner => (SPINNER, SPINNER),
            Shown::Label(text) => text.measure(axis, for_size, typesetter),
            Shown::Entry(field) => field.measure(axis, for_size, typesetter),
            Shown::Icon(icon) => (icon.size, icon.size),
            Shown::Scroll(scrolled) => {
                let (along, grows) = (scrolled.axis, scrolled.grows);
                let paged = scrolled.paged.is_some();
                self.measure_scrolled(axis, (along, grows, paged), for_size, typesetter)
            }
            // As wide as its line up to the widest it goes, and as tall as
            // the line is at its own width.
            &mut Shown::Marquee(widest) => {
                let Some(line) = self.children.first_mut() else {
                    return (0.0, 0.0);
                };
                match axis {
                    Axis::Across => (0.0, line.measure(axis, None, typesetter).1.min(widest)),
                    Axis::Down => line.measure(axis, None, typesetter),
                }
            }
            Shown::LazyGrid(lazy) => {
                let at = index(axis);
                let lines = match axis {
                    Axis::Across => lazy.columns_in(None).min(lazy.count),
                    Axis::Down => lazy.count.div_ceil(lazy.columns_in(for_size)),
                };
                let size = lines as f32 * lazy.cell[at]
                    + lines.saturating_sub(1) as f32 * lazy.spacing[at];
                (size, size)
            }
            // A stack by width takes the room of the one it shows.
            &mut Shown::Stack {
                narrow: Some(below),
                ..
            } => {
                let shown = shown_by_width(below);
                self.children
                    .iter_mut()
                    .filter(|child| child.key == Some(shown))
                    .map(|child| child.measure(axis, for_size, typesetter))
                    .fold((0.0, 0.0), largest)
            }
            Shown::Overlay | Shown::Stack { .. } => self
                .children
                .iter_mut()
                .map(|child| child.measure(axis, for_size, typesetter))
                .fold((0.0, 0.0), largest),
            Shown::Centred => self.measure_centred(axis, for_size, typesetter),
            &mut Shown::Columns { count, spacing } => {
                let gaps = spacing[0] * (count - 1) as f32;
                match axis {
                    Axis::Across => {
                        let (least, natural) = self
                            .children
                            .iter_mut()
                            .map(|child| child.measure(axis, None, typesetter))
                            .fold((0.0, 0.0), largest);
                        (least * count as f32 + gaps, natural * count as f32 + gaps)
                    }
                    Axis::Down => {
                        let width = for_size.map(|width| column_width(width, count, spacing[0]));
                        let tallest =
                            in_columns(&mut self.children, count, width, spacing[1], typesetter).1;
                        (tallest, tallest)
                    }
                }
            }
            &mut Shown::Boxed {
                axis: along,
                spacing,
                homogeneous,
            } => {
                // What stands for views left out takes no room of its own.
                let count = self
                    .children
                    .iter()
                    .filter(|child| !child.layout.for_left_out)
                    .count();
                if count == 0 {
                    return (0.0, 0.0);
                }
                let gaps = spacing * (count - 1) as f32;
                if axis == along {
                    let measures = self
                        .children
                        .iter_mut()
                        .filter(|child| !child.layout.for_left_out)
                        .map(|child| child.measure(axis, for_size, typesetter));
                    if homogeneous {
                        let (least, natural) = measures.fold((0.0, 0.0), largest);
                        (least * count as f32 + gaps, natural * count as f32 + gaps)
                    } else {
                        let (least, natural) =
                            measures.fold((0.0, 0.0), |(a, b), (c, d)| (a + c, b + d));
                        (least + gaps, natural + gaps)
                    }
                } else {
                    let sizes = match for_size {
                        Some(room) => self
                            .distribute(
                                along,
                                room,
                                None,
                                (spacing, homogeneous),
                                |child| !child.layout.for_left_out,
                                typesetter,
                            )
                            .into_iter()
                            .map(Some)
                            .collect(),
                        None => vec![None; count],
                    };
                    self.children
                        .iter_mut()
                        .filter(|child| !child.layout.for_left_out)
                        .zip(sizes)
                        .map(|(child, size)| child.measure(axis, size, typesetter))
                        .fold((0.0, 0.0), largest)
                }
            }
            &mut Shown::Grid {
                spacing,
                homogeneous,
            } => {
                let across = match for_size {
                    Some(room) => {
                        let other = axis.other();
                        let lines = self.lines(other, &[], spacing, homogeneous, typesetter);
                        let edges = edges(
                            &lines.share(room, spacing[index(other)], homogeneous[index(other)]),
                            spacing[index(other)],
                        );
                        self.children
                            .iter()
                            .map(|child| Some(spanned(&edges, child.layout.cell, other)))
                            .collect()
                    }
                    None => Vec::new(),
                };
                let lines = self.lines(axis, &across, spacing, homogeneous, typesetter);
                let gaps = spacing[index(axis)] * lines.least.len().saturating_sub(1) as f32;
                (
                    lines.least.iter().sum::<f32>() + gaps,
                    lines.natural.iter().sum::<f32>() + gaps,
                )
            }
        }
    }

    fn measure_centred(
        &mut self,
        axis: Axis,
        for_size: Option<f32>,
        typesetter: &mut Typesetter,
    ) -> (f32, f32) {
        let measures: Vec<(f32, f32)> = self
            .children
            .iter_mut()
            .map(|child| {
                child.measure(
                    axis,
                    (axis == Axis::Across).then_some(for_size).flatten(),
                    typesetter,
                )
            })
            .collect();
        if axis == Axis::Down {
            return measures.into_iter().fold((0.0, 0.0), largest);
        }
        let least = measures.iter().map(|measure| measure.0).sum();
        let [start, middle, end] =
            [0, 1, 2].map(|at| measures.get(at).map_or(0.0, |measure| measure.1));
        (least, 2.0 * start.max(end) + middle)
    }

    fn allocate_centred(&mut self, whole: Place, typesetter: &mut Typesetter) {
        for child in &mut self.children {
            // Rows deep in it may leave out other views than they did.
            child.unlay();
            let mut rows = Vec::new();
            child.giving_rows(&mut rows);
            for row in rows {
                row.leave_out(&[], false);
            }
            child.collapse_emptied();
        }
        let mut measures: Vec<(f32, f32)> = self
            .children
            .iter_mut()
            .map(|child| child.measure(Axis::Across, Some(whole.height), typesetter))
            .collect();
        if measures.iter().map(|measure| measure.0).sum::<f32>() > whole.width {
            let mut lanes: Vec<Vec<&mut Self>> = self
                .children
                .iter_mut()
                .map(|child| {
                    let mut rows = Vec::new();
                    child.giving_rows(&mut rows);
                    rows
                })
                .collect();
            let freed = leave_out_to_fit(&mut lanes, &measures, whole.width, typesetter);
            for (measure, freed) in measures.iter_mut().zip(freed) {
                *measure = (measure.0 - freed.0, measure.1 - freed.1);
            }
            for child in &mut self.children {
                child.collapse_emptied();
            }
        }
        for (child, (start, end)) in self
            .children
            .iter_mut()
            .zip(centred(whole.width, &measures))
        {
            let place = Place {
                x: start,
                width: end - start,
                ..whole
            };
            child.allocate(place, typesetter);
        }
    }

    fn holds_giving(&self) -> bool {
        matches!(self.shown, Shown::Boxed { .. })
            && self
                .children
                .iter()
                .any(|child| child.layout.gives_way.is_some() || child.layout.for_left_out)
    }

    fn giving_rows<'a>(&'a mut self, rows: &mut Vec<&'a mut Self>) {
        if self.holds_giving() {
            rows.push(self);
            return;
        }
        for child in &mut self.children {
            child.giving_rows(rows);
        }
    }

    fn leave_out(&mut self, left: &[usize], more: bool) {
        for (at, child) in self.children.iter_mut().enumerate() {
            child.left_out = if child.layout.for_left_out {
                !more
            } else {
                left.contains(&at)
            };
        }
    }

    fn collapse_emptied(&mut self) {
        for child in &mut self.children {
            if child.layout.collapses {
                child.left_out = child.emptied();
            }
            child.collapse_emptied();
        }
    }

    fn emptied(&mut self) -> bool {
        let mut rows = Vec::new();
        self.giving_rows(&mut rows);
        !rows.is_empty()
            && rows
                .iter()
                .all(|row| row.children.iter().all(|child| child.left_out))
    }

    fn freed_by(&mut self, left: &[usize], more: bool, typesetter: &mut Typesetter) -> (f32, f32) {
        let Shown::Boxed { spacing, .. } = self.shown else {
            return (0.0, 0.0);
        };
        if left.is_empty() && !more {
            return (0.0, 0.0);
        }
        let mut freed = (spacing * left.len() as f32, spacing * left.len() as f32);
        for (at, child) in self.children.iter_mut().enumerate() {
            let sign = if child.layout.for_left_out {
                if !more {
                    continue;
                }
                -1.0
            } else if left.contains(&at) {
                1.0
            } else {
                continue;
            };
            let (least, natural) = child.measure(Axis::Across, None, typesetter);
            let spaced = if child.layout.for_left_out {
                spacing
            } else {
                0.0
            };
            freed.0 += sign * (least + spaced);
            freed.1 += sign * (natural + spaced);
        }
        freed
    }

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

    fn expands(&self, axis: Axis) -> bool {
        self.layout.expand[index(axis)]
            .unwrap_or_else(|| self.children.iter().any(|child| child.expands(axis)))
    }

    fn distribute(
        &mut self,
        along: Axis,
        room: f32,
        across: Option<f32>,
        (spacing, homogeneous): (f32, bool),
        is_in: impl Fn(&Self) -> bool,
        typesetter: &mut Typesetter,
    ) -> Vec<f32> {
        let count = self.children.iter().filter(|child| is_in(child)).count();
        let free = (room - spacing * count.saturating_sub(1) as f32).max(0.0);
        if homogeneous {
            return vec![free / count as f32; count];
        }
        let measures: Vec<(f32, f32)> = self
            .children
            .iter_mut()
            .filter(|child| is_in(child))
            .map(|child| child.measure(along, across, typesetter))
            .collect();
        let expand: Vec<Grows> = self
            .children
            .iter_mut()
            .filter(|child| is_in(child))
            .map(|child| {
                if child.expands(along) {
                    child
                        .grows_to(along, across, typesetter)
                        .map_or(Grows::Freely, Grows::UpTo)
                } else {
                    Grows::Not
                }
            })
            .collect();
        share(free, &measures, &expand)
    }

    fn grows_to(
        &mut self,
        axis: Axis,
        for_size: Option<f32>,
        typesetter: &mut Typesetter,
    ) -> Option<f32> {
        let (least, natural) = self.measure(axis, for_size, typesetter);
        let margin = self.layout.margin.along(axis);
        let clamped = self
            .layout
            .clamp
            .filter(|_| axis == Axis::Across)
            .map(|(most, _)| most);
        if let Some(most) = self.layout.most[index(axis)].or(clamped) {
            return Some((most + margin).max(least));
        }
        if !self.expands(axis) {
            return Some(natural);
        }
        if self.layout.expand[index(axis)].is_some() || self.layout.share.is_some() {
            return None;
        }
        let summed = match self.shown {
            Shown::Boxed {
                axis: along,
                spacing,
                homogeneous: false,
            } if along == axis => Some(spacing),
            Shown::Boxed { .. } | Shown::Overlay | Shown::Stack { .. } => None,
            _ => return None,
        };
        let around =
            self.layout.margin.along(axis.other()) + self.layout.padding.along(axis.other());
        let inner = for_size.map(|size| (size - around).max(0.0));
        let mut taken = Vec::new();
        for child in self
            .children
            .iter_mut()
            .filter(|child| !child.layout.for_left_out)
        {
            taken.push(child.grows_to(axis, inner.filter(|_| summed.is_none()), typesetter)?);
        }
        let content = match summed {
            Some(spacing) => {
                taken.iter().sum::<f32>() + spacing * taken.len().saturating_sub(1) as f32
            }
            None => taken.into_iter().fold(0.0, f32::max),
        };
        Some((content + self.layout.padding.along(axis) + margin).max(least))
    }

    /// A grid's columns or rows along `axis`, each child measured given
    /// `across` the other way, or nothing when it is empty.
    fn lines(
        &mut self,
        axis: Axis,
        across: &[Option<f32>],
        spacing: [f32; 2],
        homogeneous: [bool; 2],
        typesetter: &mut Typesetter,
    ) -> Lines {
        let at = index(axis);
        let count = self
            .children
            .iter()
            .map(|child| child.layout.cell.at[at] + child.layout.cell.span[at])
            .max()
            .unwrap_or(0);
        let mut lines = Lines {
            least: vec![0.0; count],
            natural: vec![0.0; count],
            expand: vec![false; count],
        };
        let mut spanning = Vec::new();
        for (child_at, child) in self.children.iter_mut().enumerate() {
            let measure = child.measure(axis, across.get(child_at).copied().flatten(), typesetter);
            let (first, span) = (child.layout.cell.at[at], child.layout.cell.span[at]);
            if span == 1 {
                lines.least[first] = lines.least[first].max(measure.0);
                lines.natural[first] = lines.natural[first].max(measure.1);
                lines.expand[first] |= child.expands(axis);
            } else {
                spanning.push((first..first + span, measure, child.expands(axis)));
            }
        }
        let gap = spacing[at];
        for (span, (least, natural), expands) in spanning {
            if expands && !lines.expand[span.clone()].iter().any(|&expand| expand) {
                lines.expand[span.clone()].fill(true);
            }
            let growing: Vec<usize> = if lines.expand[span.clone()].iter().any(|&expand| expand) {
                span.clone().filter(|&line| lines.expand[line]).collect()
            } else {
                span.clone().collect()
            };
            let gaps = gap * (span.len() - 1) as f32;
            for (sizes, wanted) in [(&mut lines.least, least), (&mut lines.natural, natural)] {
                let short = wanted - gaps - sizes[span.clone()].iter().sum::<f32>();
                if short > 0.0 {
                    for &line in &growing {
                        sizes[line] += short / growing.len() as f32;
                    }
                }
            }
        }
        if homogeneous[at] {
            let least = lines.least.iter().copied().fold(0.0, f32::max);
            let natural = lines.natural.iter().copied().fold(0.0, f32::max);
            lines.least.fill(least);
            lines.natural.fill(natural);
        }
        lines
    }

    fn measure_scrolled(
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
            spare = ((room.width - width) / 2.0).floor();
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
        self.place = Place {
            x: given.x + along(x, width, given.width) + margin.left,
            y: given.y + along(y, height, given.height) + margin.top,
            width: (width - margin.along(Axis::Across)).max(0.0),
            height: (height - margin.along(Axis::Down)).max(0.0),
        };
        self.lay_out_content(typesetter);
    }

    fn surface_laid_out(&self) -> u32 {
        if self.holds.breaks {
            surface_width().to_bits()
        } else {
            0
        }
    }

    fn take_shape(&mut self) {
        let Some(shapes) = &mut self.shapes else {
            return;
        };
        let narrowed = surface_width() < shapes.below;
        if narrowed != shapes.narrowed {
            std::mem::swap(&mut self.layout, &mut shapes.other.0);
            std::mem::swap(&mut self.look, &mut shapes.other.1);
            shapes.narrowed = narrowed;
            self.measured.clear();
            self.laid_in = None;
            self.sent.drawn_from = None;
        }
    }

    fn lay_out_content(&mut self, typesetter: &mut Typesetter) {
        let surface = self.surface_laid_out();
        let size = [
            self.place.width.to_bits(),
            self.place.height.to_bits(),
            surface,
        ];
        if !self.restless && self.laid_in == Some(size) {
            return;
        }
        self.allocate_content(typesetter);
        self.laid_in = Some(size);
        self.restless = matches!(
            self.shown,
            Shown::Scroll(_) | Shown::Entry(_) | Shown::LazyGrid(_)
        ) || self.children.iter().any(|child| child.restless);
        // The cells a lazy grid made, and what a scroll view brought into
        // sight.
        self.sum();
    }

    pub(crate) fn allocate_root(&mut self, given: Place, typesetter: &mut Typesetter) {
        #[cfg(debug_assertions)]
        assert!(self.sums_cover(), "a view holds what its sums miss");
        let outer = SURFACE_WIDTH.replace(given.width);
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

    #[expect(clippy::too_many_lines, reason = "a place for each kind of view")]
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
                if let Some(content) = self.children.first_mut() {
                    lay_out_scrolled(scrolled, content, whole, typesetter);
                }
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
            Shown::Label(text) => text.fit(width, typesetter),
            Shown::Entry(field) => field.follow_caret(width, height, typesetter),
            Shown::Overlay | Shown::Stack { .. } => {
                if let Shown::Stack {
                    shown,
                    narrow: Some(below),
                    ..
                } = &mut self.shown
                {
                    *shown = shown_by_width(*below);
                }
                for child in &mut self.children {
                    child.allocate(whole, typesetter);
                }
            }
            Shown::Centred => self.allocate_centred(whole, typesetter),
            &mut Shown::Columns { count, spacing } => {
                self.allocate_columns(width, count, spacing, typesetter);
            }
            &mut Shown::Boxed {
                axis: along,
                spacing,
                homogeneous,
            } => {
                let (room, across) = match along {
                    Axis::Across => (width, height),
                    Axis::Down => (height, width),
                };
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

fn lay_out_scrolled<M>(
    scrolled: &mut Scrolled,
    content: &mut Node<M>,
    whole: Place,
    typesetter: &mut Typesetter,
) {
    let Place { width, height, .. } = whole;
    let (shown, across) = match scrolled.axis {
        Axis::Across => (width, height),
        Axis::Down => (height, width),
    };
    let length = match scrolled.paged {
        Some(_) => shown * content.children.len().max(1) as f32,
        None => content
            .measure(scrolled.axis, Some(across), typesetter)
            .1
            .max(shown),
    };
    scrolled.most = length - shown;
    scrolled.offset = scrolled.offset.clamp(0.0, scrolled.most);
    rest(scrolled, shown);
    place_scrolled(scrolled, content, whole, length, typesetter);
    scrolled.laid = scrolled.offset.round();
    // A lazy grid in it asking for cells is laid out first to find them.
    if let Some((start, end, sight)) = content.scroll_target(scrolled.axis) {
        let target = if !sight || start < scrolled.offset {
            start
        } else if end > scrolled.offset + shown {
            end - shown
        } else {
            scrolled.offset
        };
        scrolled.offset = target.clamp(0.0, scrolled.most);
        scrolled.glide = None;
        place_scrolled(scrolled, content, whole, length, typesetter);
        scrolled.laid = scrolled.offset.round();
    }
}

fn rest(scrolled: &mut Scrolled, shown: f32) {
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
            scrolled.glide_to(to, None, Instant::now());
        } else {
            scrolled.offset = to;
            scrolled.glide = None;
        }
        return;
    }
    paged.page = paged.page.min(last);
    // Where a finger left them is theirs until they are let go of.
    if !paged.held && scrolled.glide.is_none() {
        scrolled.offset = paged.page as f32 * shown;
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
    content.window = Some((scrolled.axis, start, end + shown));
    // Moved by whole pixels, so that what is in it stays sharp.
    let moved = -scrolled.offset.round();
    let place = match scrolled.axis {
        Axis::Across => Place {
            x: moved,
            width: length,
            ..whole
        },
        Axis::Down => Place {
            y: moved,
            height: length,
            ..whole
        },
    };
    content.allocate(place, typesetter);
}

impl<M> Node<M> {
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

fn lay_out_cells<M>(
    lazy: &mut Lazy<M>,
    children: &mut Vec<Node<M>>,
    dropped: &mut Vec<Node<M>>,
    window: Option<(Axis, f32, f32)>,
) {
    let rows = lazy.count.div_ceil(lazy.laid_columns);
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "rows of a grid, never negative"
    )]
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
    let (kept, left): (Vec<_>, Vec<_>) = lazy
        .built
        .drain(..)
        .zip(children.drain(..))
        .partition(|(at, _)| wanted.contains(at));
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

/// Leaves out of `lanes`, the rows holding views that give way in each of
/// a centered row's start, middle and end measured as `measures`, those
/// views of the lowest rank first until the three take no more than `room`
/// at least: how much less each then takes, least and natural.
fn leave_out_to_fit<M>(
    lanes: &mut [Vec<&mut Node<M>>],
    measures: &[(f32, f32)],
    room: f32,
    typesetter: &mut Typesetter,
) -> Vec<(f32, f32)> {
    let mut giving: Vec<(u32, usize, usize, usize)> = lanes
        .iter()
        .enumerate()
        .flat_map(|(lane, rows)| {
            rows.iter().enumerate().flat_map(move |(row, node)| {
                node.children
                    .iter()
                    .enumerate()
                    .filter_map(move |(at, child)| Some((child.layout.gives_way?, lane, row, at)))
            })
        })
        .collect();
    giving.sort_unstable();
    let mut left: Vec<Vec<Vec<usize>>> = lanes
        .iter()
        .map(|rows| vec![Vec::new(); rows.len()])
        .collect();
    let mut freed = vec![(0.0, 0.0); lanes.len()];
    let mut least: f32 = measures.iter().map(|measure| measure.0).sum();
    for (_, lane, row, at) in giving {
        if least <= room {
            break;
        }
        left[lane][row].push(at);
        let more = left[lane].iter().any(|left| !left.is_empty());
        let now = lanes[lane]
            .iter_mut()
            .zip(&left[lane])
            .map(|(node, left)| node.freed_by(left, more, typesetter))
            .fold((0.0, 0.0), |sum, freed| (sum.0 + freed.0, sum.1 + freed.1));
        least -= now.0 - freed[lane].0;
        freed[lane] = now;
    }
    for (rows, left) in lanes.iter_mut().zip(&left) {
        let more = left.iter().any(|left| !left.is_empty());
        for (row, left) in rows.iter_mut().zip(left) {
            row.leave_out(left, more);
        }
    }
    freed
}

/// Where a start, a middle and an end measured as `measures` start and
/// end across `room`: the middle in the middle unless that crowds an end,
/// each end given the room up to it.
fn centred(room: f32, measures: &[(f32, f32)]) -> Vec<(f32, f32)> {
    let [start, middle, end] = [0, 1, 2].map(|at| measures.get(at).copied().unwrap_or_default());
    let middle_width = middle.1.min((room - start.0 - end.0).max(middle.0));
    let sides = (room - middle_width).max(0.0);
    let middle_at = if start.1 + end.1 <= sides {
        ((room - middle_width) / 2.0).clamp(start.1, room - end.1 - middle_width)
    } else {
        share(sides, &[start, end], &[Grows::Not, Grows::Not])[0]
    }
    .round();
    let middle_end = (middle_at + middle_width).round();
    vec![
        (0.0, middle_at),
        (middle_at, middle_end),
        (middle_end, room.max(middle_end)),
    ]
    .into_iter()
    .take(measures.len())
    .collect()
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

/// Where something aligned `align` starts in room `spare` larger than it.
/// The width a clamp gives what is in it out of `room`: all of it up to
/// `tightening` (or what it takes at least, if more), then eased out
/// cubically toward `most`, which it reaches at three times its distance
/// from `tightening`, past it.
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

fn offset(align: Align, spare: f32) -> f32 {
    match align {
        Align::Fill | Align::Start => 0.0,
        Align::Center => (spare / 2.0).floor(),
        Align::End => spare,
        Align::Fraction(fraction) => spare * fraction.clamp(0.0, 1.0),
    }
}

impl Field {
    fn measure(
        &mut self,
        axis: Axis,
        for_size: Option<f32>,
        typesetter: &mut Typesetter,
    ) -> (f32, f32) {
        match axis {
            Axis::Across => entry::WIDTH,
            Axis::Down if self.lines => {
                if let Some(width) = for_size {
                    self.wrap_in(width);
                }
                let line = typesetter.editable("", &self.font).set.height;
                (line, self.line(typesetter).set.height.max(line))
            }
            Axis::Down => {
                let height = self.line(typesetter).set.height;
                (height, height)
            }
        }
    }
}

impl Text {
    fn whole(&mut self, typesetter: &mut Typesetter) -> &Set {
        let Self {
            label, font, whole, ..
        } = self;
        whole.get_or_insert_with(|| {
            let set = typesetter.set(&label.text, font, None);
            let Some(largest) = label.fitting else {
                return set;
            };
            let wide = if set.width > 0.0 {
                set.height / set.width
            } else {
                1.0
            };
            *font = font.clone().at(largest * wide.min(1.0));
            typesetter.set(&label.text, font, None)
        })
    }

    /// Measures are rounded up to whole pixels, so that text given its
    /// natural room on whole pixels is never cut short.
    /// A wrapped label is as tall as it is wrapped to the width it is
    /// measured for.
    fn measure(
        &mut self,
        axis: Axis,
        for_size: Option<f32>,
        typesetter: &mut Typesetter,
    ) -> (f32, f32) {
        match axis {
            Axis::Down => {
                let height = match for_size {
                    Some(width) if self.label.wrap => {
                        self.fit(width, typesetter);
                        self.shown().map_or(0.0, |set| set.height)
                    }
                    _ => self.whole(typesetter).height,
                };
                (height.ceil(), height.ceil())
            }
            Axis::Across => {
                let natural = self.whole(typesetter).width.ceil();
                let least = if self.label.ellipsize || self.label.lines.is_some() {
                    // Cut short to no room, a line with anything in it is
                    // its ellipsis.
                    if natural > 0.0 {
                        typesetter.ellipsis(&self.font)
                    } else {
                        0.0
                    }
                } else if self.label.wrap {
                    let breaks = if self.label.whole_words {
                        Breaks::BetweenWords
                    } else {
                        Breaks::Anywhere
                    };
                    typesetter.narrowest(&self.label.text, &self.font, breaks)
                } else {
                    natural
                };
                let least = least.ceil().min(natural);
                let widest = self.label.widest.unwrap_or(f32::INFINITY);
                (least, natural.min(widest).max(least))
            }
        }
    }

    fn fit(&mut self, width: f32, typesetter: &mut Typesetter) {
        let natural = self.whole(typesetter).width.ceil();
        if !self.label.wrap && (!self.label.ellipsize || width >= natural) {
            self.fitted = None;
        } else if self
            .fitted
            .as_ref()
            .is_none_or(|(fitted, _)| fitted.to_bits() != width.to_bits())
        {
            let Label {
                text,
                wrap,
                centred,
                lines,
                in_middle,
                whole_words,
                ..
            } = &self.label;
            let set = if *wrap {
                let justify = if *centred {
                    Justify::Centre
                } else {
                    Justify::Start
                };
                let breaks = if *whole_words {
                    Breaks::BetweenWords
                } else {
                    Breaks::Anywhere
                };
                typesetter.wrapped(text, &self.font, width, *lines, (justify, breaks))
            } else if *in_middle {
                typesetter.set_cut_in_middle(text, &self.font, width)
            } else {
                typesetter.set(text, &self.font, Some(width))
            };
            self.fitted = Some((width, set));
        }
    }

    pub(crate) fn shown(&self) -> Option<&Set> {
        self.fitted
            .as_ref()
            .map(|(_, set)| set)
            .or(self.whole.as_ref())
    }

    /// Where its text is drawn from in a place `width` by `height`, put
    /// along it as `aligned` says.
    pub(crate) fn origin(&self, width: f32, height: f32, aligned: Align) -> Option<(f32, f32)> {
        let set = self.shown()?;
        let room = width - set.width;
        let x = match aligned {
            Align::Start => 0.0,
            Align::End => room.floor(),
            Align::Center | Align::Fill => (room / 2.0).floor(),
            Align::Fraction(share) => (room * share.clamp(0.0, 1.0)).floor(),
        };
        Some((x, ((height - set.height) / 2.0).floor()))
    }

    pub(crate) fn link_at(&self, (x, y): (f32, f32)) -> Option<usize> {
        let spot = self.shown()?.spots.iter().find(|spot| {
            !spot.text.is_empty()
                && (spot.left..spot.right).contains(&x)
                && (spot.top..spot.bottom).contains(&y)
        })?;
        self.label
            .links
            .iter()
            .position(|link| link.start <= spot.text.start && spot.text.end <= link.end)
    }
}

#[cfg(test)]
#[expect(clippy::float_cmp, reason = "layout on whole pixels gives exact sizes")]
mod tests {
    use meridian_text::Typesetter;

    use crate::{
        Widget, WidgetInput, WidgetLayout,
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
    fn a_view_brings_one_keyed_in_it_to_the_start_of_its_scroll_view_once_a_generation() {
        let page = |key: i32, generation: u8| {
            crate::overlay![scroll(
                Axis::Down,
                column((0..10).map(|at| empty::<()>().min_size(0.0, 50.0).key(("row", at)))),
            )]
            .reveals(("row", key), generation)
        };
        let mut node = laid_out(page(6, 1), 200.0, 100.0);
        assert_eq!(offset(&node.children[0]), 300.0);
        let place = node.place;
        let mut typesetter = Typesetter::default();
        let crate::tree::Shown::Scroll(scrolled) = &mut node.children[0].shown else {
            unreachable!("a scroll view");
        };
        scrolled.offset = 0.0;
        node.update(page(6, 1), &mut Vec::new());
        node.allocate(place, &mut typesetter);
        assert_eq!(offset(&node.children[0]), 0.0, "asked once");
        node.update(page(2, 2), &mut Vec::new());
        node.allocate(place, &mut typesetter);
        assert_eq!(offset(&node.children[0]), 100.0);
        node.update(page(9, 3), &mut Vec::new());
        node.allocate(place, &mut typesetter);
        assert_eq!(offset(&node.children[0]), 400.0, "as far as it goes");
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
        node.update(boxed(50.0), &mut Vec::new());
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
            let font = meridian_text::Font::from_description(crate::DEFAULT_FONT);
            let set = Typesetter::default().set(cut, &font, None);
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
                crate::tree::Shown::Label(text) => (text.font.size(), width, height),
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
}
