//! Where the dock's icons and lines go across it: side by side at rest,
//! room opening before one where an icon dragged in would go, and those
//! near the pointer grown as it moves along them, keeping the spot under
//! it there.

use std::ops::Range;

use meridian_applets::Lane;

pub(super) const SPACING: f32 = 2.0;
pub(super) const PLATE_PADDING: f32 = 4.0;
const REACH: f32 = 2.5;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Piece {
    pub width: f32,
    pub height: f32,
    /// A line between groups, or a Space, which keeps its size as icons
    /// shrink and does not grow under the pointer.
    pub fixed: bool,
    /// How much of its room it has, from 0 to 1.
    pub room: f32,
    /// How much of an icon's room is open before it, for one dragged in.
    pub gap: f32,
    pub lane: Lane,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Slot {
    pub x: f32,
    pub scale: f32,
    pub gap: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Sizing {
    /// How large an icon is at rest, and how large it is drawn whole.
    pub icon: f32,
    pub image: f32,
    /// How far everything is shrunk to fit across, 1 where it fits.
    pub fit: f32,
    /// How large an icon near the pointer grows, of its size drawn whole:
    /// `fit`, or less where the row is short of room for that.
    pub grown: f32,
    /// Where the pointer is across the surface, while the icons grow near
    /// it.
    pub pointer: Option<f32>,
    /// How far an icon leaps.
    pub bounce: f32,
    /// How much of an icon's room is open after the last.
    pub trailing: f32,
}

impl Sizing {
    /// How large icons are drawn at rest, of their size drawn whole.
    pub fn rest(&self) -> f32 {
        self.icon / self.image * self.fit
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Laid {
    pub slots: Vec<Slot>,
    /// How wide all of it is at rest, and how tall the icons are then.
    pub rest_width: f32,
    pub rest_height: f32,
    /// Room above the plate that grown icons, and leaps, go into.
    pub headroom: f32,
    pub trailing_gap: f32,
    /// The widest piece, drawn whole.
    pub widest: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Span {
    pub start: f32,
    pub end: f32,
    pub whole: bool,
}

pub(super) fn lay_out(pieces: &[Piece], sizing: &Sizing, span: Span) -> Laid {
    let rest = sizing.rest();
    // A gap is as wide as the first icon at rest.
    let gap_width = pieces
        .iter()
        .find(|piece| !piece.fixed)
        .map_or(0.0, |piece| piece.width * rest + SPACING);
    let mut laid = Laid {
        slots: Vec::with_capacity(pieces.len()),
        rest_width: 0.0,
        rest_height: 0.0,
        headroom: 0.0,
        trailing_gap: gap_width * sizing.trailing,
        widest: 0.0,
    };
    let runs: Vec<Range<usize>> = if span.whole {
        lanes(pieces)
    } else {
        std::iter::once(0..pieces.len()).collect()
    };
    let mut tallest: f32 = 0.0;
    let mut widths = Vec::with_capacity(runs.len());
    for run in &runs {
        let mut width = 0.0;
        for (at, piece) in pieces[run.clone()].iter().enumerate() {
            let scale = if piece.fixed {
                piece.room
            } else {
                tallest = tallest.max(piece.height);
                laid.widest = laid.widest.max(piece.width);
                rest * piece.room
            };
            if at > 0 {
                width += SPACING * piece.room;
            }
            let gap = gap_width * piece.gap;
            width += gap;
            laid.slots.push(Slot {
                x: width,
                scale,
                gap,
            });
            width += piece.width * scale;
        }
        widths.push(width);
    }
    if let Some(last) = widths.last_mut() {
        *last += laid.trailing_gap;
    }
    #[expect(clippy::cast_precision_loss, reason = "three lanes at most")]
    let between = SPACING * runs.len().saturating_sub(1) as f32;
    laid.rest_width = (widths.iter().sum::<f32>() + between).max(sizing.icon);
    laid.rest_height = (tallest * rest).ceil();
    // Room for an icon grown under the pointer to leap too.
    laid.headroom = tallest - laid.rest_height + sizing.bounce;
    // With nothing pinned or open, or the one icon there dragged away, the
    // plate stays an icon's size, for apps to be dropped on.
    if laid.slots.is_empty() {
        laid.rest_height = sizing.icon;
    }
    let lefts = if span.whole {
        place_lanes(pieces, &runs, &widths, span)
    } else {
        widths[0] = laid.rest_width;
        vec![f32::midpoint(span.start, span.end) - laid.rest_width / 2.0]
    };
    for ((run, left), width) in runs.iter().zip(lefts).zip(widths) {
        let (slots, pieces) = (&mut laid.slots[run.clone()], &pieces[run.clone()]);
        if let Some(pointer) = sizing.pointer
            && rest < sizing.grown
            && (!span.whole || (left - sizing.icon..=left + width + sizing.icon).contains(&pointer))
        {
            magnify(slots, pieces, sizing, pointer - left, width);
        }
        for slot in slots.iter_mut() {
            slot.x += left;
        }
        if span.whole {
            keep_within(slots, pieces, span);
        }
    }
    laid
}

fn lanes(pieces: &[Piece]) -> Vec<Range<usize>> {
    let mut runs: Vec<Range<usize>> = Vec::new();
    for (at, piece) in pieces.iter().enumerate() {
        match runs.last_mut() {
            Some(run) if pieces[run.start].lane == piece.lane => run.end = at + 1,
            _ => runs.push(at..at + 1),
        }
    }
    runs
}

fn place_lanes(pieces: &[Piece], runs: &[Range<usize>], widths: &[f32], span: Span) -> Vec<f32> {
    let width_of = |lane: Lane| {
        runs.iter()
            .zip(widths)
            .find(|(run, _)| pieces[run.start].lane == lane)
            .map(|(_, width)| *width)
    };
    let after_start =
        width_of(Lane::Start).map_or(span.start, |width| span.start + width + SPACING);
    let before_end = width_of(Lane::End).map_or(span.end, |width| span.end - width - SPACING);
    runs.iter()
        .zip(widths)
        .map(|(run, width)| match pieces[run.start].lane {
            Lane::Start => span.start,
            Lane::End => span.end - width,
            Lane::Center => (f32::midpoint(span.start, span.end) - width / 2.0)
                .min(before_end - width)
                .max(after_start),
        })
        .collect()
}

fn keep_within(slots: &mut [Slot], pieces: &[Piece], span: Span) {
    let (Some(first), Some(last), Some(piece)) = (slots.first(), slots.last(), pieces.last())
    else {
        return;
    };
    let (left, right) = (first.x - first.gap, last.x + piece.width * last.scale);
    let by = if left < span.start {
        span.start - left
    } else if right > span.end {
        (span.end - right).max(span.start - left)
    } else {
        return;
    };
    for slot in slots {
        slot.x += by;
    }
}

fn magnify(slots: &mut [Slot], pieces: &[Piece], sizing: &Sizing, pointer: f32, width: f32) {
    let rest = sizing.rest();
    let pointer = pointer.clamp(0.0, width);
    let mut x = 0.0;
    let mut offset = None;
    for (slot, piece) in slots.iter_mut().zip(pieces) {
        x += slot.gap;
        let rest_width = piece.width * slot.scale;
        if !piece.fixed {
            let reach = REACH * rest_width;
            let distance = (pointer - (slot.x + rest_width / 2.0)).abs();
            if distance < reach {
                slot.scale += (sizing.grown - rest)
                    * ((std::f32::consts::PI * distance / reach).cos() + 1.0)
                    / 2.0;
            }
        }
        let shown = piece.width * slot.scale;
        if offset.is_none() && pointer <= slot.x + rest_width {
            let along = ((pointer - slot.x) / rest_width.max(f32::EPSILON)).clamp(0.0, 1.0);
            offset = Some(pointer - (x + along * shown));
        }
        slot.x = x;
        x += shown + SPACING;
    }
    let offset = offset.unwrap_or(pointer - (x - SPACING));
    for slot in slots {
        slot.x += offset;
    }
}

/// How wide the plate gets at most, whichever end the pointer is at, so
/// that growing icons never resizes the row.
pub(super) fn wanted_width(pieces: &[Piece], sizing: &Sizing) -> f32 {
    let laid = lay_out(
        pieces,
        sizing,
        Span {
            start: 0.0,
            end: 0.0,
            whole: false,
        },
    );
    let spread = (REACH + 1.0) * (sizing.grown - sizing.rest()) * laid.widest;
    (laid.rest_width + 2.0 * spread).ceil() + 2.0 * PLATE_PADDING
}

pub(super) fn fit_into(pieces: &[Piece], sizing: &Sizing, width: f32) -> (f32, f32) {
    let fits = |fit: f32, grown: f32| {
        wanted_width(
            pieces,
            &Sizing {
                fit,
                grown,
                ..*sizing
            },
        ) <= width
    };
    let at_rest = |fit: f32| Sizing { fit, ..*sizing }.rest();
    let whole = largest(|fit| fits(fit, fit));
    let bare = largest(|fit| fits(fit, at_rest(fit)));
    if whole >= bare {
        return (whole, whole);
    }
    let fit = f32::midpoint(whole, bare);
    let rest = at_rest(fit);
    let share = largest(|share| fits(fit, rest + (fit - rest) * share));
    (fit, rest + (fit - rest) * share)
}

/// The largest share, up to 1, that `fits`, which every smaller share
/// does. The plate is not quite in proportion to its icons, its spacing
/// and padding staying as they are: found by halving.
fn largest(fits: impl Fn(f32) -> bool) -> f32 {
    if fits(1.0) {
        return 1.0;
    }
    let (mut below, mut over) = (0.0, 1.0);
    for _ in 0..12 {
        let middle = f32::midpoint(below, over);
        if fits(middle) {
            below = middle;
        } else {
            over = middle;
        }
    }
    below
}

#[cfg(test)]
mod tests {
    use super::*;

    fn icon() -> Piece {
        Piece {
            width: 56.0,
            height: 60.0,
            fixed: false,
            room: 1.0,
            gap: 0.0,
            lane: Lane::Center,
        }
    }

    fn across(width: f32) -> Span {
        Span {
            start: 0.0,
            end: width,
            whole: false,
        }
    }

    fn sizing() -> Sizing {
        Sizing {
            icon: 48.0,
            image: 48.0,
            fit: 1.0,
            grown: 1.0,
            pointer: None,
            bounce: 20.0,
            trailing: 0.0,
        }
    }

    #[test]
    fn icons_go_side_by_side_in_the_middle_of_the_row() {
        let laid = lay_out(&[icon(), icon()], &sizing(), across(400.0));
        assert!((laid.rest_width - 114.0).abs() < 1e-3);
        let xs: Vec<f32> = laid.slots.iter().map(|slot| slot.x).collect();
        assert_eq!(xs, [143.0, 201.0]);
        assert!((laid.headroom - 20.0).abs() < 1e-3);
    }

    #[test]
    fn the_icon_under_the_pointer_grows_whole_and_its_middle_stays_under_it() {
        let sizing = Sizing {
            image: 96.0,
            pointer: Some(300.0),
            ..sizing()
        };
        let big = Piece {
            width: 112.0,
            height: 120.0,
            ..icon()
        };
        let laid = lay_out(&[big, big, big], &sizing, across(600.0));
        let middle = laid.slots[1];
        assert!((middle.scale - 1.0).abs() < 1e-3, "{middle:?}");
        assert!((middle.x + 56.0 - 300.0).abs() < 1e-3, "{middle:?}");
        assert!(laid.slots[0].scale > 0.5 && laid.slots[0].scale < 1.0);
    }

    #[test]
    fn a_gap_opens_an_icon_wide_before_the_piece_it_is_before() {
        let mut second = icon();
        second.gap = 1.0;
        let laid = lay_out(&[icon(), second], &sizing(), across(400.0));
        assert!((laid.slots[1].x - laid.slots[0].x - 2.0 * 58.0).abs() < 1e-3);
    }

    #[test]
    fn along_the_whole_span_each_lane_goes_to_its_part() {
        let lane = |lane| Piece { lane, ..icon() };
        let pieces = [
            lane(Lane::Start),
            lane(Lane::Center),
            lane(Lane::End),
            lane(Lane::End),
        ];
        let span = Span {
            start: 10.0,
            end: 610.0,
            whole: true,
        };
        let laid = lay_out(&pieces, &sizing(), span);
        let xs: Vec<f32> = laid.slots.iter().map(|slot| slot.x).collect();
        assert_eq!(xs, [10.0, 282.0, 496.0, 554.0]);
        // Run together, as without the whole span.
        let together = lay_out(
            &pieces,
            &sizing(),
            Span {
                whole: false,
                ..span
            },
        );
        assert!((together.slots[1].x - together.slots[0].x - 58.0).abs() < 1e-3);
    }

    #[test]
    fn a_middle_lane_too_long_for_the_middle_keeps_clear_of_the_start() {
        let lane = |lane| Piece { lane, ..icon() };
        let mut pieces = vec![lane(Lane::Start); 4];
        pieces.push(lane(Lane::Center));
        let span = Span {
            start: 0.0,
            end: 400.0,
            whole: true,
        };
        let laid = lay_out(&pieces, &sizing(), span);
        // The start's four end at 230; the middle's one comes after them.
        assert!(
            (laid.slots[4].x - 232.0).abs() < 1e-3,
            "{:?}",
            laid.slots[4]
        );
    }

    #[test]
    fn a_row_too_wide_shrinks_as_far_as_it_needs_to_fit() {
        let pieces = [icon(); 10];
        let (fit, grown) = fit_into(&pieces, &sizing(), 300.0);
        assert!(fit < 1.0);
        assert!((grown - fit).abs() < f32::EPSILON, "nothing grows");
        let fitted = Sizing {
            fit,
            grown,
            ..sizing()
        };
        assert!(wanted_width(&pieces, &fitted) <= 300.0);
        let wider = fit + 0.01;
        assert!(
            wanted_width(
                &pieces,
                &Sizing {
                    fit: wider,
                    grown: wider,
                    ..sizing()
                }
            ) > 300.0
        );
        assert_eq!(fit_into(&[icon()], &sizing(), 300.0), (1.0, 1.0));
    }

    #[test]
    fn icons_growing_in_a_row_short_of_room_shrink_it_half_as_far_and_grow_less() {
        let big = Piece {
            width: 112.0,
            height: 120.0,
            ..icon()
        };
        let pieces = [big; 10];
        let magnifying = Sizing {
            image: 96.0,
            ..sizing()
        };
        let width = 400.0;
        let fits = |fit: f32, grown: f32| {
            wanted_width(
                &pieces,
                &Sizing {
                    fit,
                    grown,
                    ..magnifying
                },
            ) <= width
        };
        let at_rest = |fit: f32| fit / 2.0;
        let whole = largest(|fit| fits(fit, fit));
        let bare = largest(|fit| fits(fit, at_rest(fit)));
        let (fit, grown) = fit_into(&pieces, &magnifying, width);
        assert!(
            (fit - f32::midpoint(whole, bare)).abs() < 1e-3,
            "{fit} between {whole} and {bare}"
        );
        assert!(grown > at_rest(fit) && grown < fit, "{grown} for {fit}");
        assert!(fits(fit, grown));
        assert!(!fits(fit, grown + 0.01), "it grows as far as there is room");
    }
}
