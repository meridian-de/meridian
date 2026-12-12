//! How much room a view takes along an axis, and how a box shares room
//! out among its children.

use meridian_text::Typesetter;

use super::{
    Grows, Lines, MEASURES, SPINNER, clamped, column_width, edges, in_columns, index, largest,
    share, shown_by_width, spanned, wrap_places,
};
use crate::{
    tree::{Node, Shown},
    view::{Align, Axis, Key},
};

impl<M> Node<M> {
    pub(crate) fn measure(
        &mut self,
        axis: Axis,
        for_size: Option<f32>,
        typesetter: &mut Typesetter,
    ) -> (f32, f32) {
        let for_size = match axis {
            Axis::Across => None,
            Axis::Down if !self.holds.height_for_width => None,
            Axis::Down => for_size,
        };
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
            // Laid out no wider than it would be, as it is placed: text
            // wrapped at its own most is as tall as it is there.
            (None, Axis::Down, Some(width))
                if self.layout.share.is_none() && self.layout.align[0] != Align::Fill =>
            {
                let natural = self.measure(Axis::Across, None, typesetter).1;
                Some(width.min(natural - margin.along(Axis::Across)))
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
        let least = if self.layout.fixed_width && axis == Axis::Across {
            requested
        } else {
            least.max(requested)
        };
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
            self.measured.pop_front();
        }
        self.measured.push_back((axis, for_size, surface, measure));
        measure
    }

    /// What is in it measures along `axis`, given `for_size` the other
    /// way, with its padding: what is in it is measured in what the padding
    /// leaves.
    pub(super) fn measure_padded(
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

    fn measure_layered(
        &mut self,
        axis: Axis,
        for_size: Option<f32>,
        typesetter: &mut Typesetter,
    ) -> (f32, f32) {
        if !(axis == Axis::Across && matches!(self.shown, Shown::Stack { fits: true, .. })) {
            return self
                .children
                .iter_mut()
                .map(|child| child.measure(axis, for_size, typesetter))
                .fold((0.0, 0.0), largest);
        }
        let measured: Vec<(f32, f32)> = self
            .children
            .iter_mut()
            .map(|child| child.measure(Axis::Across, for_size, typesetter))
            .collect();
        let least = measured
            .iter()
            .map(|&(least, _)| least)
            .fold(f32::INFINITY, f32::min);
        let natural = measured.first().map_or(0.0, |&(_, natural)| natural);
        (least.min(natural), natural)
    }

    fn measure_content(
        &mut self,
        axis: Axis,
        for_size: Option<f32>,
        typesetter: &mut Typesetter,
    ) -> (f32, f32) {
        match &mut self.shown {
            // A picture takes the room it is given and covers it unless
            // aspect_fit bounds it to its intrinsic aspect ratio.
            Shown::Empty | Shown::Path(_) | Shown::Levels(_) => (0.0, 0.0),
            Shown::Picture(pictured) => measure_picture(
                pictured.intrinsic_size(),
                self.layout.aspect_fit,
                axis,
                for_size,
            ),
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
            &mut Shown::Marquee(widest) => self.measure_marquee(axis, widest, typesetter),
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
            Shown::LazyList(lazy) => match axis {
                Axis::Across => (0.0, 0.0),
                Axis::Down => {
                    let total = lazy.total_height();
                    (total, total)
                }
            },
            // A stack by width takes the room of the one it shows.
            &mut Shown::Stack {
                narrow: Some(below),
                ..
            } => self.measure_keyed_child(shown_by_width(below), axis, for_size, typesetter),
            // An owned stack sized to its active child measures only that child.
            &mut Shown::Stack {
                owned: true,
                size_to_active: true,
                shown,
                ..
            } => self.measure_keyed_child(shown, axis, for_size, typesetter),
            Shown::Overlay | Shown::Stack { .. } => {
                self.measure_layered(axis, for_size, typesetter)
            }
            Shown::Centred(_) => self.measure_centred(axis, for_size, typesetter),
            &mut Shown::Columns { count, spacing } => {
                self.measure_columns(axis, count, spacing, for_size, typesetter)
            }
            &mut Shown::Wrap {
                spacing,
                item_width,
            } => self.measure_wrap(axis, spacing, item_width, for_size, typesetter),
            &mut Shown::Boxed {
                axis: along,
                spacing,
                homogeneous,
            } => self.measure_boxed(axis, (along, spacing, homogeneous), for_size, typesetter),
            Shown::Form(_) => self.measure_form(axis, for_size, typesetter),
            &mut Shown::Grid {
                spacing,
                homogeneous,
            } => self.measure_grid(axis, spacing, homogeneous, for_size, typesetter),
        }
    }

    fn measure_marquee(
        &mut self,
        axis: Axis,
        widest: f32,
        typesetter: &mut Typesetter,
    ) -> (f32, f32) {
        let Some(line) = self.children.first_mut() else {
            return (0.0, 0.0);
        };
        match axis {
            Axis::Across => (0.0, line.measure(axis, None, typesetter).1.min(widest)),
            Axis::Down => line.measure(axis, None, typesetter),
        }
    }

    fn measure_keyed_child(
        &mut self,
        shown: Key,
        axis: Axis,
        for_size: Option<f32>,
        typesetter: &mut Typesetter,
    ) -> (f32, f32) {
        #[cfg(debug_assertions)]
        let mut matched = false;
        let mut size = (0.0, 0.0);
        for child in &mut self.children {
            if child.key == Some(shown) {
                #[cfg(debug_assertions)]
                {
                    matched = true;
                }
                size = largest(size, child.measure(axis, for_size, typesetter));
            }
        }
        #[cfg(debug_assertions)]
        if !matched && !self.children.is_empty() {
            tracing::warn!(
                "stack at {} has {} children, none matching active key {shown:?}",
                self.site,
                self.children.len()
            );
        }
        size
    }

    fn measure_columns(
        &mut self,
        axis: Axis,
        count: usize,
        spacing: [f32; 2],
        for_size: Option<f32>,
        typesetter: &mut Typesetter,
    ) -> (f32, f32) {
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

    fn measure_wrap(
        &mut self,
        axis: Axis,
        spacing: [f32; 2],
        item_width: Option<(f32, f32)>,
        for_size: Option<f32>,
        typesetter: &mut Typesetter,
    ) -> (f32, f32) {
        if self.children.is_empty() {
            return (0.0, 0.0);
        }
        match axis {
            Axis::Across => {
                let gaps = spacing[0] * self.children.len().saturating_sub(1) as f32;
                if let Some((min_w, max_w)) = item_width {
                    let natural: f32 = self
                        .children
                        .iter_mut()
                        .map(|child| {
                            child
                                .measure(Axis::Across, None, typesetter)
                                .1
                                .clamp(min_w, max_w)
                        })
                        .sum();
                    (min_w, (natural + gaps).max(min_w))
                } else {
                    let (mut least, mut natural) = (0.0_f32, 0.0_f32);
                    for child in &mut self.children {
                        let (c_least, c_nat) = child.measure(Axis::Across, None, typesetter);
                        least = least.max(c_least);
                        natural += c_nat;
                    }
                    (least, (natural + gaps).max(least))
                }
            }
            Axis::Down => {
                let width = for_size.unwrap_or(f32::INFINITY);
                let (_, height) =
                    wrap_places(&mut self.children, width, spacing, item_width, typesetter);
                (height, height)
            }
        }
    }

    fn measure_grid(
        &mut self,
        axis: Axis,
        spacing: [f32; 2],
        homogeneous: [bool; 2],
        for_size: Option<f32>,
        typesetter: &mut Typesetter,
    ) -> (f32, f32) {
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

    pub(super) fn measure_boxed(
        &mut self,
        axis: Axis,
        (along, spacing, homogeneous): (Axis, f32, bool),
        for_size: Option<f32>,
        typesetter: &mut Typesetter,
    ) -> (f32, f32) {
        // Views left out take no room, and what stands for them only while
        // it shows.
        let counted = |child: &Node<M>| !child.left_out;
        let count = self.children.iter().filter(|child| counted(child)).count();
        if count == 0 {
            return (0.0, 0.0);
        }
        if axis == along {
            self.measure_boxed_along(axis, (spacing, homogeneous), count, for_size, typesetter)
        } else {
            let sizes = match for_size {
                Some(room) => self
                    .distribute(
                        along,
                        room,
                        None,
                        (spacing, homogeneous),
                        counted,
                        typesetter,
                    )
                    .into_iter()
                    .map(Some)
                    .collect(),
                None => vec![None; count],
            };
            self.children
                .iter_mut()
                .filter(|child| counted(child))
                .zip(sizes)
                .map(|(child, size)| child.measure(axis, size, typesetter))
                .fold((0.0, 0.0), largest)
        }
    }

    fn measure_boxed_along(
        &mut self,
        axis: Axis,
        (spacing, homogeneous): (f32, bool),
        count: usize,
        for_size: Option<f32>,
        typesetter: &mut Typesetter,
    ) -> (f32, f32) {
        // Children with `gives_way` can drop during allocation, so an
        // overflowing box keeps them in `natural` and omits them from `least`
        // to let flex parents shrink it.
        let leaves_out = self.layout.leaves_out;
        let mut required = 0_usize;
        let mut least = 0.0_f32;
        let mut natural = 0.0_f32;
        for child in self.children.iter_mut().filter(|child| !child.left_out) {
            let (child_least, child_natural) = child.measure(axis, for_size, typesetter);
            let stays = !leaves_out || child.layout.gives_way.is_none();
            if stays {
                required += 1;
                least = if homogeneous {
                    least.max(child_least)
                } else {
                    least + child_least
                };
            }
            natural = if homogeneous {
                natural.max(child_natural)
            } else {
                natural + child_natural
            };
        }
        let least_gaps = spacing * required.saturating_sub(1) as f32;
        let natural_gaps = spacing * (count - 1) as f32;
        if homogeneous {
            (
                least * required as f32 + least_gaps,
                natural * count as f32 + natural_gaps,
            )
        } else {
            (least + least_gaps, natural + natural_gaps)
        }
    }

    pub(super) fn expands(&self, axis: Axis) -> bool {
        let at = index(axis);
        self.layout.expand[at].unwrap_or_else(|| {
            self.holds.expands[at] && self.children.iter().any(|child| child.expands(axis))
        })
    }

    pub(super) fn distribute(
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

    pub(super) fn grows_to(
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
    pub(super) fn lines(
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
}

fn measure_picture(
    intrinsic: Option<(u32, u32)>,
    aspect_fit: Option<(f32, f32)>,
    axis: Axis,
    for_size: Option<f32>,
) -> (f32, f32) {
    let Some((max_w, max_h)) = aspect_fit else {
        return (0.0, 0.0);
    };
    let Some((iw, ih)) = intrinsic else {
        return (0.0, 0.0);
    };
    if iw == 0 || ih == 0 || max_w <= 0.0 || max_h <= 0.0 {
        return (0.0, 0.0);
    }
    let (w, h) = (iw as f32, ih as f32);
    let bound_w = match (axis, for_size) {
        (Axis::Down, Some(given)) if given > 0.0 => max_w.min(given),
        _ => max_w,
    };
    let scale = (bound_w / w).min(max_h / h).min(1.0);
    match axis {
        Axis::Across => (0.0, (w * scale).round().max(1.0)),
        Axis::Down => {
            let height = (h * scale).round().max(1.0);
            (height, height)
        }
    }
}

#[cfg(test)]
mod tests {
    use meridian_text::Typesetter;

    use super::*;
    use crate::label;

    #[test]
    fn measure_cache_evicts_oldest_entry_in_fifo_order_at_cap() {
        let mut typesetter = Typesetter::default();
        let mut node = Node::<()>::new(
            label("one two three four five six seven eight nine ten")
                .wrap()
                .into(),
        );
        let widths = [80.0_f32, 120.0, 160.0, 200.0];
        let mut cached_160 = (0.0, 0.0);
        for width in widths {
            let got = node.measure(Axis::Down, Some(width), &mut typesetter);
            if (width - 160.0).abs() < f32::EPSILON {
                cached_160 = got;
            }
        }
        assert_eq!(node.measured.len(), MEASURES);
        let stored = |node: &Node<()>| -> Vec<Option<f32>> {
            node.measured
                .iter()
                .map(|&(_, given, _, _)| given)
                .collect()
        };
        assert_eq!(
            stored(&node),
            vec![Some(80.0), Some(120.0), Some(160.0), Some(200.0)]
        );

        let _ = node.measure(Axis::Down, Some(240.0), &mut typesetter);
        assert_eq!(node.measured.len(), MEASURES);
        assert_eq!(
            stored(&node),
            vec![Some(120.0), Some(160.0), Some(200.0), Some(240.0)]
        );

        let hit = node.measure(Axis::Down, Some(160.0), &mut typesetter);
        assert_eq!(hit, cached_160);
        assert_eq!(
            stored(&node),
            vec![Some(120.0), Some(160.0), Some(200.0), Some(240.0)]
        );
    }

    #[test]
    fn expands_respects_holds_and_explicit_false_blocking_per_axis() {
        use crate::{WidgetLayout, view::empty};

        let plain = Node::<()>::new(crate::column![label("a"), empty()].into());
        assert!(!plain.expands(Axis::Across));
        assert!(!plain.expands(Axis::Down));

        let nested = Node::<()>::new(crate::column![crate::row![empty().expand_width()]].into());
        assert!(nested.expands(Axis::Across));
        assert!(!nested.expands(Axis::Down));

        let width_blocks_height =
            Node::<()>::new(crate::column![empty().expand()].expand_width().into());
        assert!(width_blocks_height.expands(Axis::Across));
        assert!(!width_blocks_height.expands(Axis::Down));

        let height_blocks_width =
            Node::<()>::new(crate::column![empty().expand()].expand_height().into());
        assert!(!height_blocks_width.expands(Axis::Across));
        assert!(height_blocks_width.expands(Axis::Down));

        let blocked = Node::<()>::new(crate::column![empty().expand()].no_expand().into());
        assert!(!blocked.expands(Axis::Across));
        assert!(!blocked.expands(Axis::Down));
    }

    fn assert_measure(got: (f32, f32), expected: (f32, f32)) {
        assert!(
            (got.0 - expected.0).abs() < f32::EPSILON && (got.1 - expected.1).abs() < f32::EPSILON,
            "got {got:?}, expected {expected:?}"
        );
    }

    #[test]
    fn leave_out_overflow_omits_giving_way_from_least() {
        use crate::{WidgetLayout, view::empty};

        let mut typesetter = Typesetter::default();
        let mut measure_row =
            |view: crate::View<()>| Node::new(view).measure(Axis::Across, None, &mut typesetter);

        assert_measure(
            measure_row(
                crate::row![
                    empty().min_size(100.0, 10.0),
                    empty().min_size(50.0, 10.0).overflow_priority(1),
                    empty().min_size(60.0, 10.0).overflow_priority(0),
                ]
                .spacing(8.0)
                .leave_out_overflow()
                .into(),
            ),
            (100.0, 226.0),
        );
        assert_measure(
            measure_row(
                crate::row![
                    empty().min_size(100.0, 10.0),
                    empty().min_size(40.0, 10.0),
                    empty().min_size(60.0, 10.0).overflow_priority(0),
                ]
                .spacing(8.0)
                .leave_out_overflow()
                .into(),
            ),
            (148.0, 216.0),
        );
        assert_measure(
            measure_row(
                crate::row![
                    empty().min_size(50.0, 10.0).overflow_priority(1),
                    empty().min_size(60.0, 10.0).overflow_priority(0),
                ]
                .spacing(8.0)
                .leave_out_overflow()
                .into(),
            ),
            (0.0, 118.0),
        );
        assert_measure(
            measure_row(
                crate::row![
                    empty().min_size(100.0, 10.0),
                    empty().min_size(50.0, 10.0).overflow_priority(0),
                ]
                .spacing(8.0)
                .into(),
            ),
            (158.0, 158.0),
        );
    }

    #[test]
    fn leave_out_overflow_homogeneous_omits_giving_way_from_least() {
        use crate::{WidgetLayout, view::empty};

        let mut typesetter = Typesetter::default();
        let mut measure_row =
            |view: crate::View<()>| Node::new(view).measure(Axis::Across, None, &mut typesetter);

        assert_measure(
            measure_row(
                crate::row![
                    empty().min_size(40.0, 10.0),
                    empty().min_size(60.0, 10.0),
                    empty().min_size(80.0, 10.0).overflow_priority(0),
                ]
                .spacing(6.0)
                .homogeneous()
                .leave_out_overflow()
                .into(),
            ),
            (126.0, 252.0),
        );
        assert_measure(
            measure_row(
                crate::row![
                    empty().min_size(40.0, 10.0).overflow_priority(1),
                    empty().min_size(80.0, 10.0).overflow_priority(0),
                ]
                .spacing(6.0)
                .homogeneous()
                .leave_out_overflow()
                .into(),
            ),
            (0.0, 166.0),
        );
    }

    #[test]
    fn leave_out_overflow_expanding_row_shrinks_beside_sibling() {
        use crate::{WidgetLayout, tree::Place, view::empty};

        let inner = crate::row![
            empty::<()>().min_size(100.0, 20.0).expand_width(),
            empty().min_size(50.0, 20.0).overflow_priority(1),
            empty().min_size(50.0, 20.0).overflow_priority(1),
        ]
        .spacing(2.0)
        .leave_out_overflow()
        .expand_width();
        let mut outer = Node::new(crate::row![inner, empty().min_size(200.0, 20.0)].into());
        let mut typesetter = Typesetter::default();
        let mut layout_at = |width: f32| {
            outer.allocate(
                Place {
                    x: 0.0,
                    y: 0.0,
                    width,
                    height: 20.0,
                },
                &mut typesetter,
            );
            let shown: Vec<bool> = outer.children[0]
                .children
                .iter()
                .map(|child| !child.left_out)
                .collect();
            (
                outer.children[0].place.width,
                outer.children[1].place.width,
                shown,
            )
        };

        let (pane, sibling, shown) = layout_at(450.0);
        assert_measure((pane, sibling), (250.0, 200.0));
        assert_eq!(shown, [true, true, true]);

        let (pane, sibling, shown) = layout_at(360.0);
        assert_measure((pane, sibling), (160.0, 200.0));
        assert_eq!(shown, [true, true, false]);

        let (pane, sibling, shown) = layout_at(320.0);
        assert_measure((pane, sibling), (120.0, 200.0));
        assert_eq!(shown, [true, false, false]);

        let (pane, sibling, shown) = layout_at(450.0);
        assert_measure((pane, sibling), (250.0, 200.0));
        assert_eq!(shown, [true, true, true]);
    }
}
