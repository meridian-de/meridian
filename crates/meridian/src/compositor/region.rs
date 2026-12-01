//! `wl_region`: rectangles added and taken away, stored in a Y-X banded
//! canonical form shared via `Arc` for O(log n) hit-testing and zero-copy
//! commits.

use std::sync::{Arc, Mutex};

use wayland_server::{
    Client, DataInit, DisplayHandle, Resource,
    protocol::wl_region::{self, WlRegion},
};

use super::{client_scale, from_client};
use crate::{
    dispatch::Requests,
    geometry::{Logical, Point, Rectangle},
    state::State,
};

/// Caps stored rectangles per region so pathological clients cannot exhaust
/// memory while still accommodating complex shaped windows.
pub const MAX_RECTS: usize = 65_536;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RectangleKind {
    Add,
    Subtract,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Band {
    y0: i32,
    y1: i32,
    spans: Vec<(i32, i32)>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Banded {
    bands: Vec<Band>,
    rect_count: usize,
}

impl Banded {
    fn contains(&self, point: Point<i32, Logical>) -> bool {
        let band_idx = self.bands.partition_point(|band| band.y1 <= point.y);
        let Some(band) = self.bands.get(band_idx) else {
            return false;
        };
        if point.y < band.y0 {
            return false;
        }
        let span_idx = band.spans.partition_point(|&(_, x1)| x1 <= point.x);
        band.spans
            .get(span_idx)
            .is_some_and(|&(x0, x1)| point.x >= x0 && point.x < x1)
    }

    fn apply(&mut self, kind: RectangleKind, rect: Rectangle<i32, Logical>) {
        if rect.size.w <= 0 || rect.size.h <= 0 {
            return;
        }
        let rx0 = rect.loc.x;
        let rx1 = rect.loc.x.saturating_add(rect.size.w);
        let ry0 = rect.loc.y;
        let ry1 = rect.loc.y.saturating_add(rect.size.h);
        if rx0 >= rx1 || ry0 >= ry1 {
            return;
        }

        let start = self.bands.partition_point(|band| band.y1 <= ry0);
        if start == self.bands.len() {
            self.append_band(kind, rx0, rx1, ry0, ry1);
            return;
        }

        if start + 1 == self.bands.len()
            && self.bands[start].y0 == ry0
            && self.bands[start].y1 == ry1
        {
            self.apply_in_last_band(start, kind, rx0, rx1);
            return;
        }

        let end = start + self.bands[start..].partition_point(|band| band.y0 < ry1);
        let removed_rects: usize = self.bands[start..end]
            .iter()
            .map(|band| band.spans.len())
            .sum();

        let mut replacement: Vec<Band> = Vec::new();
        let mut cursor = ry0;

        for band in &self.bands[start..end] {
            if band.y0 < ry0 {
                push_band(&mut replacement, band.y0, ry0, band.spans.clone());
            }
            let ov_y0 = band.y0.max(ry0);
            if kind == RectangleKind::Add && cursor < ov_y0 {
                push_band(&mut replacement, cursor, ov_y0, vec![(rx0, rx1)]);
            }
            let ov_y1 = band.y1.min(ry1);
            let mut spans = band.spans.clone();
            match kind {
                RectangleKind::Add => add_span(&mut spans, rx0, rx1),
                RectangleKind::Subtract => sub_span(&mut spans, rx0, rx1),
            }
            if !spans.is_empty() {
                push_band(&mut replacement, ov_y0, ov_y1, spans);
            }
            cursor = ov_y1;
            if band.y1 > ry1 {
                push_band(&mut replacement, ry1, band.y1, band.spans.clone());
            }
        }
        if kind == RectangleKind::Add && cursor < ry1 {
            push_band(&mut replacement, cursor, ry1, vec![(rx0, rx1)]);
        }

        let added_rects: usize = replacement.iter().map(|band| band.spans.len()).sum();
        let next_count = self.rect_count - removed_rects + added_rects;
        if next_count > MAX_RECTS {
            if kind == RectangleKind::Subtract {
                self.subtract_conservative(start, end, rx0, rx1);
            }
            return;
        }
        let inserted = replacement.len();
        self.bands.splice(start..end, replacement);
        self.rect_count = next_count;
        if inserted > 0 {
            self.coalesce_around(start + inserted - 1);
            if start < self.bands.len() {
                self.coalesce_around(start);
            }
        } else if start < self.bands.len() {
            self.coalesce_around(start);
        }
    }

    /// Removes `[rx0, rx1)` across every band in `start..end` without splitting
    /// bands vertically or increasing any band's span count, so `rect_count`
    /// never exceeds `MAX_RECTS` and no subtracted pixel stays contained.
    fn subtract_conservative(&mut self, start: usize, end: usize, rx0: i32, rx1: i32) {
        let mut removed_rects = 0usize;
        let mut kept = Vec::with_capacity(end - start);
        for band in &self.bands[start..end] {
            removed_rects += band.spans.len();
            let mut spans = band.spans.clone();
            sub_span_non_growing(&mut spans, rx0, rx1);
            if !spans.is_empty() {
                push_band(&mut kept, band.y0, band.y1, spans);
            }
        }
        let added_rects: usize = kept.iter().map(|band| band.spans.len()).sum();
        let inserted = kept.len();
        self.bands.splice(start..end, kept);
        self.rect_count = self.rect_count - removed_rects + added_rects;
        if inserted > 0 {
            self.coalesce_around(start + inserted - 1);
            if start < self.bands.len() {
                self.coalesce_around(start);
            }
        } else if start < self.bands.len() {
            self.coalesce_around(start);
        }
    }

    fn append_band(&mut self, kind: RectangleKind, rx0: i32, rx1: i32, ry0: i32, ry1: i32) {
        if kind == RectangleKind::Subtract {
            return;
        }
        if let Some(last) = self.bands.last_mut()
            && last.y1 == ry0
            && last.spans.as_slice() == [(rx0, rx1)]
        {
            last.y1 = ry1;
            return;
        }
        if self.rect_count >= MAX_RECTS {
            return;
        }
        self.bands.push(Band {
            y0: ry0,
            y1: ry1,
            spans: vec![(rx0, rx1)],
        });
        self.rect_count += 1;
    }

    fn apply_in_last_band(&mut self, index: usize, kind: RectangleKind, rx0: i32, rx1: i32) {
        let before = self.bands[index].spans.len();
        let mut spans = self.bands[index].spans.clone();
        match kind {
            RectangleKind::Add => add_span(&mut spans, rx0, rx1),
            RectangleKind::Subtract => sub_span(&mut spans, rx0, rx1),
        }
        let mut next_count = self.rect_count - before + spans.len();
        if next_count > MAX_RECTS {
            if kind == RectangleKind::Add {
                return;
            }
            spans.clone_from(&self.bands[index].spans);
            sub_span_non_growing(&mut spans, rx0, rx1);
            next_count = self.rect_count - before + spans.len();
        }
        self.rect_count = next_count;
        if spans.is_empty() {
            self.bands.pop();
        } else {
            self.bands[index].spans = spans;
            self.coalesce_around(index);
        }
    }

    fn coalesce_around(&mut self, index: usize) {
        if index + 1 < self.bands.len()
            && self.bands[index].y1 == self.bands[index + 1].y0
            && self.bands[index].spans == self.bands[index + 1].spans
        {
            self.rect_count -= self.bands[index + 1].spans.len();
            self.bands[index].y1 = self.bands[index + 1].y1;
            self.bands.remove(index + 1);
        }
        if index > 0
            && index < self.bands.len()
            && self.bands[index - 1].y1 == self.bands[index].y0
            && self.bands[index - 1].spans == self.bands[index].spans
        {
            self.rect_count -= self.bands[index].spans.len();
            self.bands[index - 1].y1 = self.bands[index].y1;
            self.bands.remove(index);
        }
    }
}

fn push_band(bands: &mut Vec<Band>, y0: i32, y1: i32, spans: Vec<(i32, i32)>) {
    if y0 >= y1 || spans.is_empty() {
        return;
    }
    if let Some(last) = bands.last_mut()
        && last.y1 == y0
        && last.spans == spans
    {
        last.y1 = y1;
        return;
    }
    bands.push(Band { y0, y1, spans });
}

fn add_span(spans: &mut Vec<(i32, i32)>, x0: i32, x1: i32) {
    if let Some(&mut (lx0, ref mut lx1)) = spans.last_mut() {
        if *lx1 < x0 {
            spans.push((x0, x1));
            return;
        }
        if x0 >= lx0 {
            *lx1 = (*lx1).max(x1);
            return;
        }
    }
    let start = spans.partition_point(|&(_, sx1)| sx1 < x0);
    let mut end = start;
    let mut merged_x0 = x0;
    let mut merged_x1 = x1;
    while end < spans.len() && spans[end].0 <= merged_x1 {
        merged_x0 = merged_x0.min(spans[end].0);
        merged_x1 = merged_x1.max(spans[end].1);
        end += 1;
    }
    spans.splice(start..end, [(merged_x0, merged_x1)]);
}

fn sub_span(spans: &mut Vec<(i32, i32)>, x0: i32, x1: i32) {
    let start = spans.partition_point(|&(_, sx1)| sx1 <= x0);
    let mut end = start;
    let mut replacement = Vec::new();
    while end < spans.len() && spans[end].0 < x1 {
        let (sx0, sx1) = spans[end];
        if sx0 < x0 {
            replacement.push((sx0, x0));
        }
        if sx1 > x1 {
            replacement.push((x1, sx1));
        }
        end += 1;
    }
    if start != end {
        spans.splice(start..end, replacement);
    }
}

fn sub_span_non_growing(spans: &mut Vec<(i32, i32)>, x0: i32, x1: i32) {
    let start = spans.partition_point(|&(_, sx1)| sx1 <= x0);
    let mut end = start;
    let mut replacement = Vec::new();
    while end < spans.len() && spans[end].0 < x1 {
        let (sx0, sx1) = spans[end];
        if sx0 < x0 && sx1 > x1 {
            if i64::from(x0) - i64::from(sx0) >= i64::from(sx1) - i64::from(x1) {
                replacement.push((sx0, x0));
            } else {
                replacement.push((x1, sx1));
            }
        } else if sx0 < x0 {
            replacement.push((sx0, x0));
        } else if sx1 > x1 {
            replacement.push((x1, sx1));
        }
        end += 1;
    }
    if start != end {
        spans.splice(start..end, replacement);
    }
}

/// An area, shared cheaply across commits in normalized banded form.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RegionAttributes(Arc<Banded>);

impl RegionAttributes {
    #[cfg(test)]
    pub fn from_ops(
        ops: impl IntoIterator<Item = (RectangleKind, Rectangle<i32, Logical>)>,
    ) -> Self {
        let mut region = Self::default();
        for (kind, rect) in ops {
            Arc::make_mut(&mut region.0).apply(kind, rect);
        }
        region
    }

    pub fn from_rects(rects: impl IntoIterator<Item = Rectangle<i32, Logical>>) -> Self {
        let mut region = Self::default();
        for rect in rects {
            Arc::make_mut(&mut region.0).apply(RectangleKind::Add, rect);
        }
        region
    }

    pub fn contains(&self, point: impl Into<Point<i32, Logical>>) -> bool {
        self.0.contains(point.into())
    }

    pub fn rects(&self) -> impl Iterator<Item = Rectangle<i32, Logical>> + '_ {
        self.0.bands.iter().flat_map(|band| {
            let h = band.y1.saturating_sub(band.y0);
            let y = band.y0;
            band.spans.iter().map(move |&(x0, x1)| {
                Rectangle::new((x0, y).into(), (x1.saturating_sub(x0), h).into())
            })
        })
    }

    #[cfg(test)]
    pub fn rect_count(&self) -> usize {
        self.0.rect_count
    }
}

/// What a region object holds, cloned in O(1) via `Arc`.
pub fn region_of(region: &WlRegion) -> RegionAttributes {
    region
        .data::<Region>()
        .map(|data| data.0.lock().expect("a region's rectangles").clone())
        .unwrap_or_default()
}

#[derive(Debug, Default)]
pub(super) struct Region(Mutex<RegionAttributes>);

impl Requests<WlRegion> for Region {
    fn request(
        &self,
        _state: &mut State,
        client: &Client,
        _resource: &WlRegion,
        request: wl_region::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        let (kind, x, y, width, height) = match request {
            wl_region::Request::Add {
                x,
                y,
                width,
                height,
            } => (RectangleKind::Add, x, y, width, height),
            wl_region::Request::Subtract {
                x,
                y,
                width,
                height,
            } => (RectangleKind::Subtract, x, y, width, height),
            _ => return,
        };
        if width <= 0 || height <= 0 {
            return;
        }
        let rect = from_client(x, y, width, height, client_scale(client));
        let mut guard = self.0.lock().expect("a region's rectangles");
        Arc::make_mut(&mut guard.0).apply(kind, rect);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: i32, y: i32, w: i32, h: i32) -> Rectangle<i32, Logical> {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    #[test]
    fn the_last_rectangle_holding_a_point_decides() {
        let region = RegionAttributes::from_ops([
            (RectangleKind::Add, rect(0, 0, 10, 10)),
            (RectangleKind::Subtract, rect(0, 0, 5, 5)),
            (RectangleKind::Add, rect(2, 2, 2, 2)),
        ]);
        assert!(!region.contains((0, 0)));
        assert!(region.contains((5, 5)));
        assert!(region.contains((2, 2)));
        assert!(!region.contains((20, 20)));
        assert!(!RegionAttributes::default().contains((0, 0)));
    }

    #[test]
    fn shaped_scanlines_coalesce_and_hit_test_accurately() {
        let mut ops = Vec::new();
        for y in 0..2000 {
            ops.push((RectangleKind::Add, rect(y % 50, y, 100, 1)));
        }
        let region = RegionAttributes::from_ops(ops);
        assert!(region.contains((50, 0)));
        assert!(!region.contains((0, 1)));
        assert!(region.contains((49, 49)));
        assert!(!region.contains((48, 49)));
        assert_eq!(region.rects().count(), region.rect_count());
    }

    #[test]
    fn region_respects_64k_rectangle_cap() {
        let mut ops = Vec::with_capacity(MAX_RECTS + 200);
        for i in 0..i32::try_from(MAX_RECTS + 200).unwrap() {
            let x = (i % 512) * 2;
            let y = (i / 512) * 2;
            ops.push((RectangleKind::Add, rect(x, y, 1, 1)));
        }
        let region = RegionAttributes::from_ops(ops);
        assert_eq!(region.rect_count(), MAX_RECTS);
        assert_eq!(region.rects().count(), MAX_RECTS);
    }

    #[test]
    fn clone_shares_underlying_allocation_until_mutated() {
        let first = RegionAttributes::from_rects([rect(0, 0, 20, 20)]);
        let second = first.clone();
        assert!(Arc::ptr_eq(&first.0, &second.0));
    }

    #[test]
    fn merged_wide_spans_do_not_overflow_rect_size() {
        let region = RegionAttributes::from_rects([
            rect(-1_500_000_000, -1_500_000_000, 1_500_000_000, 1_500_000_000),
            rect(0, -1_500_000_000, 1_500_000_000, 1_500_000_000),
            rect(-1_500_000_000, 0, 1_500_000_000, 1_500_000_000),
            rect(0, 0, 1_500_000_000, 1_500_000_000),
        ]);
        let rects: Vec<_> = region.rects().collect();
        assert_eq!(rects.len(), 1);
        assert_eq!(rects[0].size.w, i32::MAX);
        assert_eq!(rects[0].size.h, i32::MAX);
    }

    #[test]
    fn subtract_at_rect_cap_never_leaves_subtracted_area_contained() {
        let mut ops = Vec::with_capacity(MAX_RECTS + 2);
        for i in 0..i32::try_from(MAX_RECTS).unwrap() {
            let x = (i % 256) * 20;
            let y = (i / 256) * 20;
            ops.push((RectangleKind::Add, rect(x, y, 10, 10)));
        }
        // Subtract inside a middle band (would vertically split and exceed MAX_RECTS)
        // and inside the last band with matching y (would split one span into two).
        let mid_cut = rect(4, 24, 2, 2);
        let last_y = (i32::try_from(MAX_RECTS - 1).unwrap() / 256) * 20;
        let last_cut = rect(4, last_y, 2, 10);
        ops.push((RectangleKind::Subtract, mid_cut));
        ops.push((RectangleKind::Subtract, last_cut));

        let region = RegionAttributes::from_ops(ops);
        assert!(region.rect_count() <= MAX_RECTS);
        assert_eq!(region.rects().count(), region.rect_count());
        assert!(!region.contains((4, 24)));
        assert!(!region.contains((5, 25)));
        assert!(!region.contains((4, last_y)));
        assert!(!region.contains((5, last_y + 5)));
    }
}
