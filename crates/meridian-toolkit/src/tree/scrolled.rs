//! What scroll views keep between frames, their glides and the cells of
//! lazy grids.

use std::time::Instant;

use meridian_canvas::{Curve, Motion, NodeId, Rect};
use meridian_motion::Spring;

use super::{BAR_LONGEST, BAR_REACH, BAR_ROOM, BAR_SHORTEST, Bar, Glide, Lazy, Paged, Scrolled};
use crate::view::{Axis, ScrollOffsetTarget};

impl Scrolled {
    pub(super) fn new(
        axis: Axis,
        grows: Option<f32>,
        paged: Option<usize>,
        (bar_ends, covered, covered_bottom): ((f32, f32), f32, f32),
        scroll_to: Option<ScrollOffsetTarget>,
        (preserve_anchor, hide_scrollbar, cross_bleed): (bool, bool, (f32, f32)),
    ) -> Self {
        Self {
            axis,
            offset: 0.0,
            most: 0.0,
            shown: 0.0,
            laid: 0.0,
            laid_glide: None,
            laid_page: None,
            glide: None,
            snap_glide: false,
            grows,
            told: None,
            told_bounds: None,
            paged: paged.map(|asked| Paged {
                asked,
                turning: true,
                page: asked,
                told: asked,
                laid: false,
                held: false,
                notched: 0.0,
            }),
            bar: Bar::default(),
            bar_ends,
            base_bar_start: bar_ends.0,
            covered,
            base_covered: covered,
            covered_bottom,
            overscroll: 0.0,
            pinned_height: 0.0,
            scroll_to,
            applied_target: None,
            preserve_anchor,
            hide_scrollbar,
            cross_bleed,
            anchors: Vec::new(),
        }
    }

    pub(crate) fn has_bar(&self) -> bool {
        !self.hide_scrollbar && self.paged.is_none() && self.most > 0.0
    }

    pub(crate) fn bar_shows(&self) -> bool {
        let bar = &self.bar;
        self.has_bar() && (bar.until.is_some() || bar.hovered || bar.held)
    }

    pub(crate) fn thumb(&self, shown: f32, offset: f32) -> (f32, f32) {
        let (start, track) = self.track(shown);
        let length = (track * shown / (shown + self.most).max(1.0))
            .clamp(BAR_SHORTEST, BAR_LONGEST)
            .min(track);
        let along = if self.most > 0.0 {
            (offset / self.most).clamp(0.0, 1.0)
        } else {
            0.0
        };
        (start + (track - length) * along, length)
    }

    fn track(&self, shown: f32) -> (f32, f32) {
        let (start, end) = (BAR_ROOM + self.bar_ends.0, BAR_ROOM + self.bar_ends.1);
        (start, (shown - start - end).max(0.0))
    }

    pub(crate) fn thumb_ratio(&self, shown: f32) -> f32 {
        if self.most <= 0.0 {
            return 0.0;
        }
        let (_, length) = self.thumb(shown, 0.0);
        (self.track(shown).1 - length).max(0.0) / self.most
    }

    pub(crate) fn on_bar(
        &self,
        (width, height): (f32, f32),
        (x, y): (f32, f32),
        thumb: bool,
    ) -> bool {
        let (across, along, thick, shown) = match self.axis {
            Axis::Down => (x, y, width, height),
            Axis::Across => (y, x, height, width),
        };
        if !self.has_bar()
            || across < thick - BAR_REACH
            || across >= thick
            || along < 0.0
            || along >= shown
        {
            return false;
        }
        if !thumb {
            return true;
        }
        let (start, length) = self.thumb(shown, self.offset);
        self.bar_shows() && along >= start - BAR_ROOM && along < start + length + BAR_ROOM
    }

    pub(crate) fn stop(&mut self, now: Instant) {
        if let Some(glide) = self.glide.take() {
            self.offset = glide.at(now);
        }
    }

    pub(crate) fn glide_bits(&self) -> Option<(u32, u32)> {
        self.glide.map(|glide| {
            let (start, end) = glide.span();
            (start.to_bits(), end.to_bits())
        })
    }

    pub(crate) fn page_state(&self) -> Option<(usize, bool, bool)> {
        self.paged
            .map(|paged| (paged.page, paged.turning, paged.held))
    }

    pub(crate) fn cancel_glide(&mut self) {
        if let Some(glide) = self.glide.take()
            && glide.cookie.is_some()
        {
            self.snap_glide = true;
        }
    }

    pub(crate) fn has_pending_target(&self) -> bool {
        self.shown > 0.0
            && self
                .scroll_to
                .is_some_and(|target| self.applied_target != Some(target.generation))
    }

    pub(crate) fn layout_settled(&self) -> bool {
        (self.offset + self.overscroll).round().to_bits() == self.laid.to_bits()
            && self.glide_bits() == self.laid_glide
            && self.page_state() == self.laid_page
            && !self.has_pending_target()
    }

    pub(crate) fn record_laid(&mut self) {
        self.laid = (self.offset + self.overscroll).round();
        self.laid_glide = self.glide_bits();
        self.laid_page = self.page_state();
    }

    pub(crate) fn glide_to(&mut self, to: f32, velocity: Option<f32>, now: Instant) {
        self.glide_to_spring(to, velocity, Spring::SMOOTH, now);
    }

    pub(crate) fn glide_to_spring(
        &mut self,
        to: f32,
        velocity: Option<f32>,
        spring: Spring,
        now: Instant,
    ) {
        let (from, carried, pace) = self.glide.map_or((self.offset, 0.0, 1.0), |glide| {
            let (at, vel) = glide.state(now);
            (at, vel, glide.pace)
        });
        self.glide = Some(Glide {
            from,
            to,
            velocity,
            carried,
            pace,
            curve: Curve::Spring {
                response: spring.response as f32,
            },
            since: now,
            cookie: None,
        });
        self.offset = to;
    }
}

impl Glide {
    fn motion(&self) -> Motion {
        let animation = meridian_canvas::Animation {
            node: NodeId(std::num::NonZeroU32::MIN),
            channel: meridian_canvas::Channel::Translation,
            target: [self.to, 0.0, 0.0, 0.0],
            velocity: self.velocity.map(|velocity| [velocity, 0.0, 0.0, 0.0]),
            curve: self.curve,
            cookie: 0,
        };
        let pace = if self.pace > 0.0 { self.pace } else { 1.0 };
        Motion::new(
            &animation,
            [self.from, 0.0, 0.0, 0.0],
            [self.carried, 0.0, 0.0, 0.0],
            self.since,
            pace,
        )
    }

    pub(crate) fn at(&self, now: Instant) -> f32 {
        self.motion().value(now)[0]
    }

    pub(crate) fn state(&self, now: Instant) -> (f32, f32) {
        let motion = self.motion();
        (motion.value(now)[0], motion.velocity(now)[0])
    }

    pub(crate) fn span(&self) -> (f32, f32) {
        (self.from.min(self.to), self.from.max(self.to))
    }
}

impl<M> Lazy<M> {
    pub(crate) fn columns_in(&self, width: Option<f32>) -> usize {
        match (self.fit, width) {
            (Some((least, most)), Some(width)) => {
                let [cell, spacing] = [self.cell[0], self.spacing[0]];
                let fits = ((width + spacing) / (cell + spacing)).floor().max(0.0) as usize;
                fits.clamp(least, most)
            }
            (Some((least, _)), None) => least,
            (None, _) => self.columns,
        }
    }

    pub(crate) fn covered(&self, band: Rect, width: f32) -> Vec<usize> {
        let columns = self.laid_columns.max(1);
        let size = [self.cell_width(width, columns), self.cell[1]];
        let lines = |at: usize, from: f32, to: f32, most: usize| {
            let step = size[at] + self.spacing[at];
            (0..most).filter(move |&line| {
                let start = line as f32 * step;
                start < to && start + size[at] > from
            })
        };
        let rows = self.count.div_ceil(columns);
        let across: Vec<usize> = lines(0, band.x, band.x + band.width, columns).collect();
        lines(1, band.y, band.y + band.height, rows)
            .flat_map(|row| across.iter().map(move |column| row * columns + column))
            .filter(|&cell| cell < self.count)
            .collect()
    }

    pub(crate) fn cell_width(&self, width: f32, columns: usize) -> f32 {
        if self.fit.is_none() || (self.kept_width && columns > 1) {
            return self.cell[0];
        }
        let gaps = columns.saturating_sub(1) as f32 * self.spacing[0];
        ((width - gaps) / columns.max(1) as f32).max(0.0)
    }

    pub(super) fn lays_out_as(&self, other: &Self) -> bool {
        let bits = |values: [f32; 2]| values.map(f32::to_bits);
        self.columns == other.columns
            && self.fit == other.fit
            && self.kept_width == other.kept_width
            && self.count == other.count
            && bits(self.cell) == bits(other.cell)
            && bits(self.spacing) == bits(other.spacing)
    }
}
