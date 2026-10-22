//! The row of workspaces the overview shows on an output: a card each, side
//! by side a gap apart, the one at the row's offset where the shown card is
//! and its neighbors peeking in at the sides.

use std::time::Instant;

use crate::{
    animation::{Animated, Spring},
    geometry::{Logical, Rectangle},
    outputs::Output,
    shell::output_area,
    workspaces::WorkspaceId,
};

use super::layout::{CARD_GAP, CARD_RADIUS};

#[derive(Debug)]
pub(super) struct View {
    pub output: Output,
    /// Where the output was as the row was laid out: turned, or given
    /// another mode or scale, it is laid out again.
    pub area: Rectangle<i32, Logical>,
    pub ids: Vec<WorkspaceId>,
    /// The workspace the output shows.
    pub active: WorkspaceId,
    /// Where the shown card goes, and where it came from while it moves.
    pub frame: Rectangle<f64, Logical>,
    from: Rectangle<f64, Logical>,
    glide: Animated,
    /// Which workspace is in the middle, as a place in the row.
    pub offset: Animated,
    /// Where fingers hold the row instead, while they do.
    pub held: Option<f64>,
}

/// A card as it is drawn.
#[derive(Debug, Clone, Copy)]
pub struct CardShown {
    pub index: usize,
    pub workspace: WorkspaceId,
    pub frame: Rectangle<f64, Logical>,
    pub radius: f64,
    pub alpha: f32,
}

impl View {
    pub fn new(
        output: Output,
        ids: Vec<WorkspaceId>,
        active: WorkspaceId,
        frame: Rectangle<f64, Logical>,
    ) -> Self {
        let index = ids.iter().position(|&id| id == active).unwrap_or_default();
        Self {
            area: output_area(&output),
            output,
            ids,
            active,
            frame,
            from: frame,
            glide: Animated::at(1.0),
            offset: Animated::at(index as f64),
            held: None,
        }
    }

    pub fn index(&self, workspace: WorkspaceId) -> Option<usize> {
        self.ids.iter().position(|&id| id == workspace)
    }

    pub fn active_index(&self) -> usize {
        self.index(self.active).unwrap_or_default()
    }

    /// Takes over from the view this one replaces: its offset carried over
    /// to where the workspaces are now, and going on to the one shown, and
    /// its card gliding to where this one has it.
    pub fn follows(&mut self, old: &View, now: Instant, speed: f64) {
        let target = self.active_index() as f64;
        let mut current = old.offset_at(now);
        if let (Some(was), Some(is)) = (old.index(old.active), self.index(old.active)) {
            current += is as f64 - was as f64;
        }
        self.offset = if (current - target).abs() < 1e-6 {
            Animated::at(target)
        } else {
            Animated::at(current).toward(target, Spring::SMOOTH.at_speed(speed), now)
        };
        self.held = old.held.map(|_| current);
        let shown = old.card(now);
        if old.frame == self.frame {
            self.from = old.from;
            self.glide = old.glide;
        } else {
            self.from = shown;
            self.glide = Animated::at(0.0).toward(1.0, Spring::SMOOTH.at_speed(speed), now);
        }
    }

    /// Which workspace is in the middle at `now`, as a place in the row.
    pub fn offset_at(&self, now: Instant) -> f64 {
        self.held.unwrap_or_else(|| self.offset.value(now))
    }

    pub fn moving(&self, now: Instant) -> bool {
        self.held.is_some() || !self.offset.done(now) || !self.glide.done(now)
    }

    /// How far across one workspace is from the next.
    pub fn pitch(&self, now: Instant) -> f64 {
        self.card(now).size.w + CARD_GAP
    }

    /// The card in the middle at `now`.
    pub fn card(&self, now: Instant) -> Rectangle<f64, Logical> {
        let along = self.glide.value(now);
        let mix = |from: f64, to: f64| from + (to - from) * along;
        Rectangle::new(
            (
                mix(self.from.loc.x, self.frame.loc.x),
                mix(self.from.loc.y, self.frame.loc.y),
            )
                .into(),
            (
                mix(self.from.size.w, self.frame.size.w),
                mix(self.from.size.h, self.frame.size.h),
            )
                .into(),
        )
    }

    /// How far the card of the workspace at `index` is from the middle one,
    /// across.
    pub fn slot(&self, index: usize, now: Instant) -> f64 {
        (index as f64 - self.offset_at(now)) * self.pitch(now)
    }

    /// How far a card at `slot` is moved further out while the overview
    /// opens, from the output's side it lies on: the width of what shows of
    /// it, so that it is out of sight as it begins.
    fn coming(&self, slot: f64, progress: f64, now: Instant) -> f64 {
        let area = output_area(&self.output).to_f64();
        let card = self.card(now);
        let room = if slot > 0.0 {
            area.loc.x + area.size.w - (card.loc.x + card.size.w + CARD_GAP)
        } else {
            -(card.loc.x - CARD_GAP - area.loc.x)
        };
        room * (1.0 - progress)
    }

    /// How far across the layout of a workspace's windows, spread as though
    /// it were in the middle, is moved to where its card is.
    pub fn shift(&self, workspace: WorkspaceId, progress: f64, reduced: bool, now: Instant) -> f64 {
        let Some(index) = self.index(workspace) else {
            return 0.0;
        };
        let slot = self.slot(index, now);
        if reduced || workspace == self.active {
            slot
        } else {
            slot + self.coming(slot, progress, now)
        }
    }

    /// The cards the output shows.
    pub fn cards(&self, progress: f64, reduced: bool, now: Instant) -> Vec<CardShown> {
        let area = output_area(&self.output).to_f64();
        let card = self.card(now);
        self.ids
            .iter()
            .enumerate()
            .filter_map(|(index, &workspace)| {
                let across = self.shift(workspace, progress, reduced, now);
                let mut frame = card;
                frame.loc.x += across;
                if workspace == self.active && !reduced {
                    let mix = |from: f64, to: f64| from + (to - from) * progress;
                    frame = Rectangle::new(
                        (mix(area.loc.x, frame.loc.x), mix(area.loc.y, frame.loc.y)).into(),
                        (
                            mix(area.size.w, frame.size.w),
                            mix(area.size.h, frame.size.h),
                        )
                            .into(),
                    );
                }
                frame.overlaps(area).then_some(CardShown {
                    index,
                    workspace,
                    frame,
                    radius: if reduced {
                        CARD_RADIUS
                    } else {
                        CARD_RADIUS * progress
                    },
                    alpha: if reduced { progress as f32 } else { 1.0 },
                })
            })
            .collect()
    }
}
