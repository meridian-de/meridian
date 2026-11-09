//! Where the dock's icons and lines go across it: side by side at rest,
//! room opening before one where an icon dragged in would go, and those
//! near the pointer grown as it moves along them, keeping the spot under
//! it there.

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
    /// Where the pointer is across from the middle of the row, while the
    /// icons grow near it.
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

pub(super) fn lay_out(pieces: &[Piece], sizing: &Sizing, width: f32) -> Laid {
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
        trailing_gap: 0.0,
        widest: 0.0,
    };
    let mut tallest: f32 = 0.0;
    for piece in pieces {
        let scale = if piece.fixed {
            piece.room
        } else {
            tallest = tallest.max(piece.height);
            laid.widest = laid.widest.max(piece.width);
            rest * piece.room
        };
        if !laid.slots.is_empty() {
            laid.rest_width += SPACING * piece.room;
        }
        let gap = gap_width * piece.gap;
        laid.rest_width += gap;
        laid.slots.push(Slot {
            x: laid.rest_width,
            scale,
            gap,
        });
        laid.rest_width += piece.width * scale;
    }
    laid.trailing_gap = gap_width * sizing.trailing;
    laid.rest_width += laid.trailing_gap;
    laid.rest_height = (tallest * rest).ceil();
    // Room for an icon grown under the pointer to leap too.
    laid.headroom = tallest - laid.rest_height + sizing.bounce;
    // With nothing pinned or open, or the one icon there dragged away, the
    // plate stays an icon's size, for apps to be dropped on.
    laid.rest_width = laid.rest_width.max(sizing.icon);
    if laid.slots.is_empty() {
        laid.rest_height = sizing.icon;
    }
    if let Some(pointer) = sizing.pointer
        && rest < sizing.grown
    {
        magnify(&mut laid, pieces, sizing, pointer);
    }
    let left = (width - laid.rest_width) / 2.0;
    for slot in &mut laid.slots {
        slot.x += left;
    }
    laid
}

fn magnify(laid: &mut Laid, pieces: &[Piece], sizing: &Sizing, pointer: f32) {
    let rest = sizing.rest();
    let pointer = (pointer + laid.rest_width / 2.0).clamp(0.0, laid.rest_width);
    let mut x = 0.0;
    let mut offset = None;
    for (slot, piece) in laid.slots.iter_mut().zip(pieces) {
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
    for slot in &mut laid.slots {
        slot.x += offset;
    }
}

/// How wide the plate gets at most, whichever end the pointer is at, so
/// that growing icons never resizes the row.
pub(super) fn wanted_width(pieces: &[Piece], sizing: &Sizing) -> f32 {
    let laid = lay_out(pieces, sizing, 0.0);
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
        let laid = lay_out(&[icon(), icon()], &sizing(), 400.0);
        assert!((laid.rest_width - 114.0).abs() < 1e-3);
        let xs: Vec<f32> = laid.slots.iter().map(|slot| slot.x).collect();
        assert_eq!(xs, [143.0, 201.0]);
        assert!((laid.headroom - 20.0).abs() < 1e-3);
    }

    #[test]
    fn the_icon_under_the_pointer_grows_whole_and_its_middle_stays_under_it() {
        let sizing = Sizing {
            image: 96.0,
            pointer: Some(0.0),
            ..sizing()
        };
        let big = Piece {
            width: 112.0,
            height: 120.0,
            ..icon()
        };
        let laid = lay_out(&[big, big, big], &sizing, 600.0);
        let middle = laid.slots[1];
        assert!((middle.scale - 1.0).abs() < 1e-3, "{middle:?}");
        assert!((middle.x + 56.0 - 300.0).abs() < 1e-3, "{middle:?}");
        assert!(laid.slots[0].scale > 0.5 && laid.slots[0].scale < 1.0);
    }

    #[test]
    fn a_gap_opens_an_icon_wide_before_the_piece_it_is_before() {
        let mut second = icon();
        second.gap = 1.0;
        let laid = lay_out(&[icon(), second], &sizing(), 400.0);
        assert!((laid.slots[1].x - laid.slots[0].x - 2.0 * 58.0).abs() < 1e-3);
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
