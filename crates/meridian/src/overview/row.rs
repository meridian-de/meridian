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
    /// A Mobile display's: a window to each card.
    pub one_each: bool,
    /// Past the last card, room for Close All: on a Mobile display's row
    /// while an app has a card in it.
    pub closes_all: bool,
    /// The offset going to the card beside one whose app ended, while it
    /// is not taken otherwise: Close All stays out of sight meanwhile.
    filling: Option<Animated>,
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
            one_each: false,
            closes_all: false,
            filling: None,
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
        let mut target = self.active_index() as f64;
        let mut current = old.offset_at(now);
        // Resting past the last card, on Close All, it stays there.
        let resting = old.held.unwrap_or_else(|| old.offset.target());
        let on_close_all =
            old.closes_all && self.closes_all && resting > old.ids.len() as f64 - 0.5;
        let ended = old.index(old.active).is_some() && self.index(old.active).is_none();
        if on_close_all {
            target = self.ids.len() as f64;
            current += self.ids.len() as f64 - old.ids.len() as f64;
        } else if let (Some(was), Some(is)) = (old.index(old.active), self.index(old.active)) {
            current += is as f64 - was as f64;
        }
        self.offset = if (current - target).abs() < 1e-6 {
            Animated::at(target)
        } else {
            Animated::at(current).toward(target, Spring::SMOOTH.at_speed(speed), now)
        };
        // The card in the middle gone, the one beside it comes to the middle
        // across where Close All's room now is.
        let still_filling = old.filling.is_some_and(|filling| filling == old.offset);
        self.filling = (!on_close_all && (ended || still_filling)).then_some(self.offset);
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

    /// The last place in the row the middle rests on: the last card, or the
    /// room past it for Close All.
    pub fn last(&self) -> usize {
        (self.ids.len() + usize::from(self.closes_all)).saturating_sub(1)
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

    fn opened(&self, progress: f64, reduced: bool, now: Instant) -> Rectangle<f64, Logical> {
        let card = self.card(now);
        if reduced {
            return card;
        }
        let area = output_area(&self.output).to_f64();
        let mix = |from: f64, to: f64| from + (to - from) * progress;
        Rectangle::new(
            (mix(area.loc.x, card.loc.x), mix(area.loc.y, card.loc.y)).into(),
            (mix(area.size.w, card.size.w), mix(area.size.h, card.size.h)).into(),
        )
    }

    /// How far across the card of `workspace` is from the middle one, the
    /// row `progress` of the way from the desktop, its workspaces side by
    /// side as they slide, to the overview, so that every card grows out
    /// of where its workspace is, and shrinks back there, whichever is the
    /// one shown.
    pub fn shift(&self, workspace: WorkspaceId, progress: f64, reduced: bool, now: Instant) -> f64 {
        self.index(workspace)
            .map_or(0.0, |index| self.shift_at(index, progress, reduced, now))
    }

    fn shift_at(&self, index: usize, progress: f64, reduced: bool, now: Instant) -> f64 {
        let pitch = if reduced {
            self.pitch(now)
        } else {
            self.opened(progress, false, now).size.w + CARD_GAP * progress
        };
        (index as f64 - self.offset_at(now)) * pitch
    }

    /// The room past the last card where Close All is, as large as a card,
    /// when the row has it and shows it: not while the card beside one whose
    /// app ended comes to the middle, only once fingers take the row there.
    pub fn past_the_end(
        &self,
        progress: f64,
        reduced: bool,
        now: Instant,
    ) -> Option<Rectangle<f64, Logical>> {
        let filling = self.held.is_none()
            && self
                .filling
                .is_some_and(|filling| filling == self.offset && !filling.done(now));
        (self.closes_all && !filling).then(|| {
            let mut frame = self.opened(progress, reduced, now);
            frame.loc.x += self.shift_at(self.ids.len(), progress, reduced, now);
            frame
        })
    }

    /// The cards the output shows.
    pub fn cards(&self, progress: f64, reduced: bool, now: Instant) -> Vec<CardShown> {
        let area = output_area(&self.output).to_f64();
        let card = self.opened(progress, reduced, now);
        self.ids
            .iter()
            .enumerate()
            .filter_map(|(index, &workspace)| {
                let mut frame = card;
                frame.loc.x += self.shift(workspace, progress, reduced, now);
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
    use crate::{
        geometry::Transform,
        outputs::{Mode, PhysicalProperties, Subpixel},
        workspaces::Workspaces,
    };

    fn output() -> Output {
        let output = Output::new(
            "ROW-1".to_owned(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: String::new(),
                model: String::new(),
                serial_number: String::new(),
            },
        );
        let mode = Mode {
            size: (1000, 600).into(),
            refresh: 60_000,
        };
        output.change_current_state(Some(mode), Some(Transform::Normal), None, None);
        output
    }

    #[test]
    fn every_card_shrinks_back_into_its_workspace_as_the_overview_closes() {
        let mut workspaces = Workspaces::default();
        workspaces.grow_to("", 2);
        let ids = workspaces.rows()[0].ids().to_vec();
        let card = Rectangle::new((150.0, 100.0).into(), (700.0, 420.0).into());
        // Switched to the second as the overview closes: the row is half
        // way there.
        let mut view = View::new(output(), ids.clone(), ids[1], card);
        view.offset = Animated::at(0.5);
        let now = Instant::now();
        let cards = view.cards(0.0, false, now);
        let frames: Vec<_> = cards.iter().map(|card| card.frame).collect();
        assert_eq!(
            frames,
            [
                Rectangle::new((-500.0, 0.0).into(), (1000.0, 600.0).into()),
                Rectangle::new((500.0, 0.0).into(), (1000.0, 600.0).into()),
            ],
            "closed, the workspaces are side by side as they slide"
        );
        let cards = view.cards(0.25, false, now);
        let (left, right) = (cards[0].frame, cards[1].frame);
        assert_eq!(
            left.size, right.size,
            "the card left grows as the one shown"
        );
        assert!((left.size.w - 925.0).abs() < 1e-9, "{left:?}");
        assert!((right.loc.x - left.loc.x - (925.0 + CARD_GAP * 0.25)).abs() < 1e-9);
    }
}
