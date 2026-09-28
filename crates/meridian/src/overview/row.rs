//! The row of workspaces the overview shows on an output: a card each, side
//! by side a gap apart, the one at the row's offset where the shown card is
//! and its neighbors peeking in at the sides.

use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

use smithay::{
    output::Output,
    utils::{Logical, Rectangle},
};

use super::layout::{CARD_GAP, CARD_RADIUS};
use crate::{animation::Ramp, shell::output_area, workspaces::WorkspaceId};

#[derive(Debug)]
pub(super) struct View {
    pub output: Output,
    pub ids: Vec<WorkspaceId>,
    /// The workspace the output shows.
    pub active: WorkspaceId,
    /// Where the shown card goes, and where it came from while it moves.
    pub frame: Rectangle<f64, Logical>,
    from: Rectangle<f64, Logical>,
    glide: Ramp,
    /// Which workspace is in the middle, as a place in the row.
    pub offset: Ramp,
    /// Where fingers hold the row instead, while they do.
    pub held: Option<f64>,
}

/// How far the offset is taken past the ends of the row at most, in
/// workspaces, however far the fingers go.
const RUBBER: f64 = 0.3;
const COAST: Duration = Duration::from_millis(150);
const LATELY: Duration = Duration::from_millis(100);

#[derive(Debug)]
pub(super) struct Hold {
    pub output: Output,
    /// Where the row would be, in workspaces, with nothing to stop it at
    /// the ends.
    pub raw: f64,
    /// The workspace shown when they took hold.
    pub start: usize,
    samples: VecDeque<(Instant, f64)>,
}

impl Hold {
    pub fn new(output: Output, raw: f64, start: usize) -> Self {
        Self {
            output,
            raw,
            start,
            samples: VecDeque::new(),
        }
    }

    pub fn moved(&mut self, by: f64, now: Instant) {
        self.raw += by;
        self.samples.push_back((now, self.raw));
        while self
            .samples
            .front()
            .is_some_and(|&(at, _)| now.duration_since(at) > LATELY)
        {
            self.samples.pop_front();
        }
    }

    /// How fast the row was going as they let go, in workspaces a second.
    pub fn speed(&self, now: Instant) -> f64 {
        let (Some(&(first, from)), Some(&(last, to))) = (self.samples.front(), self.samples.back())
        else {
            return 0.0;
        };
        let span = last.duration_since(first).as_secs_f64();
        if span < 0.005 || now.duration_since(last) > LATELY {
            return 0.0;
        }
        (to - from) / span
    }
}

pub(super) fn rubber(raw: f64, last: usize) -> f64 {
    let last = last as f64;
    let give = |past: f64| RUBBER * (1.0 - 1.0 / (past / RUBBER + 1.0));
    if raw < 0.0 {
        -give(-raw)
    } else if raw > last {
        last + give(raw - last)
    } else {
        raw
    }
}

pub(super) fn snap(raw: f64, speed: f64, start: usize, last: usize) -> usize {
    let coasted = raw + speed * COAST.as_secs_f64();
    let nearest = coasted.round().max(0.0) as usize;
    nearest.clamp(start.saturating_sub(1), start + 1).min(last)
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
            output,
            ids,
            active,
            frame,
            from: frame,
            glide: Ramp::at(1.0),
            offset: Ramp::at(index as f64),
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
            Ramp::at(target)
        } else {
            Ramp::at(current).toward(target, now, speed)
        };
        self.held = old.held.map(|_| current);
        let shown = old.card(now);
        if old.frame == self.frame {
            self.from = old.from;
            self.glide = old.glide;
        } else {
            self.from = shown;
            self.glide = Ramp::at(0.0).toward(1.0, now, speed);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_let_go_settles_on_the_nearest_workspace() {
        assert_eq!(snap(0.3, 0.0, 0, 4), 0);
        assert_eq!(snap(0.6, 0.0, 0, 4), 1);
        assert_eq!(snap(2.4, 0.0, 2, 4), 2);
        assert_eq!(snap(1.7, 0.0, 2, 4), 2);
    }

    #[test]
    fn a_flick_takes_the_row_further_than_it_got() {
        assert_eq!(snap(0.2, 3.0, 0, 4), 1);
        assert_eq!(snap(0.8, -3.0, 0, 4), 0);
        assert_eq!(snap(0.2, 1.0, 0, 4), 0);
    }

    #[test]
    fn a_row_goes_no_more_than_one_workspace_a_time_and_stays_in_the_row() {
        assert_eq!(snap(0.9, 30.0, 0, 5), 1);
        assert_eq!(snap(-0.4, 0.0, 0, 5), 0);
        assert_eq!(snap(4.9, 0.0, 4, 4), 4);
        assert_eq!(snap(0.9, 30.0, 0, 0), 0);
    }

    #[test]
    fn past_the_ends_the_row_gives_less_and_less() {
        assert!((rubber(1.5, 3) - 1.5).abs() < 1e-9);
        let (near, far) = (rubber(-0.1, 3), rubber(-5.0, 3));
        assert!(near < 0.0 && near > -0.1, "{near}");
        assert!(far < near && far > -RUBBER, "{far}");
        assert!(rubber(3.0 + 5.0, 3) < 3.0 + RUBBER);
        assert!(rubber(3.2, 3) > 3.0);
    }
}
