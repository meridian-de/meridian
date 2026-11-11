//! Where windows and workspaces go in the overview: rows of windows spread
//! over an area, and the strip of workspaces.

use crate::{
    animation::Pose,
    geometry::{Logical, Point, Rectangle, Size},
    window::{WindowId, center},
};

use super::HIGHLIGHT;

pub(super) const MARGIN: i32 = 48;
pub(super) const GAP: f64 = 32.0;
const ROW_GAP: f64 = 56.0;
/// The most of itself a window is shown at, so that even one alone is seen
/// to be in the overview.
const MOST_SCALE: f64 = 0.95;
const SHORT_BOOST: f64 = 0.5;
const SPACE_WEIGHT: f64 = 0.1;
const LEVEL: f64 = 64.0;
const LIFT: f64 = 1.04;
/// The strip of workspaces along the top of each output: how far down, how
/// tall each workspace is at most and how far apart, and how far above the
/// windows.
pub(super) const STRIP_TOP: i32 = 24;
pub(super) const WORKSPACE_HEIGHT: i32 = 72;
pub(super) const WORKSPACE_GAP: i32 = 16;
pub(super) const STRIP_BELOW: i32 = 32;

const PEEK: f64 = 0.06;
pub(super) const CARD_GAP: f64 = 32.0;
pub(super) const CARD_RADIUS: f64 = 24.0;
const CARD_PADDING: i32 = 24;

pub(super) fn card(
    usable: Rectangle<i32, Logical>,
    size: Size<i32, Logical>,
    strip: bool,
    bottom: f64,
) -> Rectangle<f64, Logical> {
    let usable = usable.to_f64();
    let top = if strip {
        f64::from(STRIP_TOP + WORKSPACE_HEIGHT + STRIP_BELOW)
    } else {
        f64::from(MARGIN)
    };
    let (width, height) = (f64::from(size.w.max(1)), f64::from(size.h.max(1)));
    let room = (
        (usable.size.w - 2.0 * (width * PEEK + CARD_GAP)).max(1.0),
        (usable.size.h - top - bottom).max(1.0),
    );
    let scale = (room.0 / width).min(room.1 / height);
    let (w, h) = ((width * scale).round(), (height * scale).round());
    Rectangle::new(
        (
            (usable.loc.x + (usable.size.w - w) / 2.0).round(),
            (usable.loc.y + top + (room.1 - h) / 2.0).round(),
        )
            .into(),
        (w, h).into(),
    )
}

const MOBILE_CARD_SHARE: f64 = 0.6;
/// Under a card of a Mobile display: how far below it its app's icon and
/// name are, how large the icon is and how far from the name.
pub const LABEL_BELOW: f64 = 12.0;
pub const LABEL_ICON: f64 = 24.0;
pub const LABEL_ICON_GAP: f64 = 8.0;

pub(super) fn mobile_card(usable: Rectangle<i32, Logical>, bottom: f64) -> Rectangle<f64, Logical> {
    let usable = usable.to_f64();
    let top = f64::from(MARGIN);
    let label = LABEL_BELOW + LABEL_ICON;
    let shape = usable.size.h / usable.size.w.max(1.0);
    let room = (usable.size.h - top - bottom - label).max(1.0);
    let w = (usable.size.w * MOBILE_CARD_SHARE)
        .min(room / shape)
        .round();
    let h = (w * shape).round();
    Rectangle::new(
        (
            (usable.loc.x + (usable.size.w - w) / 2.0).round(),
            (usable.loc.y + top + (room - h) / 2.0).round(),
        )
            .into(),
        (w, h).into(),
    )
}

pub(super) fn inside(card: Rectangle<f64, Logical>) -> Rectangle<i32, Logical> {
    let card = card.to_i32_round();
    Rectangle::new(
        card.loc + Point::from((CARD_PADDING, CARD_PADDING)),
        (
            (card.size.w - 2 * CARD_PADDING).max(1),
            (card.size.h - 2 * CARD_PADDING).max(1),
        )
            .into(),
    )
}

pub(super) fn strip(
    usable: Rectangle<i32, Logical>,
    size: Size<i32, Logical>,
    count: usize,
) -> Vec<Rectangle<f64, Logical>> {
    let usable = usable.to_f64();
    let shape = f64::from(size.w) / f64::from(size.h.max(1));
    let number = count as f64;
    let (height, gap) = (f64::from(WORKSPACE_HEIGHT), f64::from(WORKSPACE_GAP));
    let wanted = number * height * shape + (number - 1.0).max(0.0) * gap;
    let room = usable.size.w - 2.0 * f64::from(MARGIN);
    let fit = (room / wanted.max(1.0)).min(1.0);
    let (width, height, gap) = (
        (height * shape * fit).round(),
        (height * fit).round(),
        (gap * fit).round(),
    );
    let row = number * width + (number - 1.0).max(0.0) * gap;
    let left = (usable.loc.x + (usable.size.w - row) / 2.0).round();
    (0..count)
        .map(|index| {
            Rectangle::new(
                Point::from((
                    left + index as f64 * (width + gap),
                    usable.loc.y + f64::from(STRIP_TOP),
                )),
                (width, height).into(),
            )
        })
        .collect()
}

pub(super) fn placed_pose(frame: Rectangle<f64, Logical>) -> Pose {
    Pose {
        frame,
        alpha: 1.0,
        round: 1.0,
        room: 0.0,
    }
}

pub(super) fn lift(frame: Rectangle<f64, Logical>) -> Rectangle<f64, Logical> {
    let reach = GAP / 2.0 - HIGHLIGHT - 1.0;
    let longest = frame.size.w.max(frame.size.h).max(1.0);
    grown(frame, LIFT.min(1.0 + 2.0 * reach / longest))
}

fn grown(frame: Rectangle<f64, Logical>, scale: f64) -> Rectangle<f64, Logical> {
    let size = frame.size.to_point().upscale(scale).to_size();
    Rectangle::new(
        frame.loc + (frame.size.to_point() - size.to_point()).downscale(2.0),
        size,
    )
}

type Row = Vec<(WindowId, Rectangle<i32, Logical>)>;

struct Sizing {
    area: Rectangle<f64, Logical>,
}

impl Sizing {
    fn boost(&self, frame: Rectangle<i32, Logical>) -> f64 {
        let short = 1.0 - (f64::from(frame.size.h) / self.area.size.h.max(1.0)).min(1.0);
        1.0 + SHORT_BOOST * short
    }

    fn shown(&self, frame: Rectangle<i32, Logical>, scale: f64) -> f64 {
        (scale * self.boost(frame)).min(MOST_SCALE)
    }

    fn row_width(&self, row: &Row, scale: f64) -> f64 {
        GAP * (row.len() as f64 - 1.0)
            + row
                .iter()
                .map(|&(_, frame)| f64::from(frame.size.w) * self.shown(frame, scale))
                .sum::<f64>()
    }

    fn row_height(&self, row: &Row, scale: f64) -> f64 {
        row.iter()
            .map(|&(_, frame)| f64::from(frame.size.h) * self.shown(frame, scale))
            .fold(0.0, f64::max)
    }

    fn height(&self, rows: &[Row], scale: f64) -> f64 {
        ROW_GAP * rows.len() as f64
            + rows
                .iter()
                .map(|row| self.row_height(row, scale))
                .sum::<f64>()
    }

    fn fits(&self, rows: &[Row], scale: f64) -> bool {
        self.height(rows, scale) <= self.area.size.h
            && rows
                .iter()
                .all(|row| self.row_width(row, scale) <= self.area.size.w)
    }

    /// The largest scale the rows fit at. As windows reach the most they
    /// are shown at, the rest keep growing, so it is searched for.
    fn largest(&self, rows: &[Row]) -> f64 {
        if self.fits(rows, MOST_SCALE) {
            return MOST_SCALE;
        }
        let (mut fitting, mut over) = (0.0, MOST_SCALE);
        for _ in 0..32 {
            let middle = f64::midpoint(fitting, over);
            if self.fits(rows, middle) {
                fitting = middle;
            } else {
                over = middle;
            }
        }
        fitting
    }

    fn worth(&self, rows: &[Row], scale: f64) -> f64 {
        let covered: f64 = rows
            .iter()
            .flatten()
            .map(|&(_, frame)| {
                let shown = self.shown(frame, scale);
                f64::from(frame.size.w) * shown * f64::from(frame.size.h) * shown
            })
            .sum();
        scale + SPACE_WEIGHT * covered / (self.area.size.w * self.area.size.h).max(1.0)
    }

    fn split(&self, sorted: &[(WindowId, Rectangle<i32, Logical>)], wanted: usize) -> Vec<Row> {
        let width = |frame: Rectangle<i32, Logical>| f64::from(frame.size.w) * self.boost(frame);
        let total: f64 = sorted.iter().map(|&(_, frame)| width(frame)).sum();
        let mut rows: Vec<Row> = vec![Vec::new(); wanted];
        let mut before = 0.0;
        for &(id, frame) in sorted {
            let row = ((before + width(frame) / 2.0) / (total / wanted as f64)) as usize;
            rows[row.min(wanted - 1)].push((id, frame));
            before += width(frame);
        }
        rows.retain(|row| !row.is_empty());
        rows
    }
}

/// Lays windows out in rows over an area, in the order they are on their
/// output: rows top to bottom as the windows were, each left to right, the
/// windows of a row standing on one line with room for a title under it.
/// Windows keep their sizes to each other, but a short one is shown larger
/// against the rest, so a small window beside a large one can still be made
/// out; none is shown larger than [`MOST_SCALE`] of itself. Every window
/// with its frame there and its row.
pub(super) fn lay_out(
    windows: &[(WindowId, Rectangle<i32, Logical>)],
    area: Rectangle<i32, Logical>,
) -> Vec<(WindowId, Rectangle<i32, Logical>, usize)> {
    if windows.is_empty() {
        return Vec::new();
    }
    let sizing = Sizing {
        area: area.to_f64(),
    };
    let mut sorted = windows.to_vec();
    order_along(&mut sorted, |middle| middle.y);
    let (rows, scale, _) = (1..=sorted.len())
        .map(|wanted| {
            let rows = sizing.split(&sorted, wanted);
            let scale = sizing.largest(&rows);
            let worth = sizing.worth(&rows, scale);
            (rows, scale, worth)
        })
        .fold((Vec::new(), 0.0, f64::MIN), |best, tried| {
            if tried.2 > best.2 { tried } else { best }
        });

    let area = sizing.area;
    let mut top = area.loc.y + (area.size.h - sizing.height(&rows, scale)) / 2.0;
    let mut placed = Vec::new();
    for (index, mut row) in rows.into_iter().enumerate() {
        order_along(&mut row, |middle| middle.x);
        let tallest = sizing.row_height(&row, scale);
        let mut left = area.loc.x + (area.size.w - sizing.row_width(&row, scale)) / 2.0;
        for (id, frame) in row {
            let shown = sizing.shown(frame, scale);
            let (w, h) = (
                f64::from(frame.size.w) * shown,
                f64::from(frame.size.h) * shown,
            );
            let at = Rectangle::new(
                (left.round() as i32, (top + tallest - h).round() as i32).into(),
                (w.round() as i32, h.round() as i32).into(),
            );
            placed.push((id, at, index));
            left += w + GAP;
        }
        top += tallest + ROW_GAP;
    }
    placed
}

fn order_along(
    windows: &mut [(WindowId, Rectangle<i32, Logical>)],
    along: impl Fn(Point<f64, Logical>) -> f64,
) {
    let at = |window: &(WindowId, Rectangle<i32, Logical>)| along(center(window.1));
    windows.sort_by(|a, b| at(a).total_cmp(&at(b)));
    let mut start = 0;
    while start < windows.len() {
        let first = at(&windows[start]);
        let end = windows[start..]
            .iter()
            .position(|window| at(window) - first > LEVEL)
            .map_or(windows.len(), |run| start + run);
        windows[start..end].sort_by_key(|&(id, _)| id);
        start = end;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_large_window_lifts_no_further_than_small_ones() {
        let small = Rectangle::new((0.0, 0.0).into(), (200.0, 150.0).into());
        let large = Rectangle::new((0.0, 0.0).into(), (1800.0, 1000.0).into());
        for frame in [small, large] {
            let lifted = lift(frame);
            let reach = frame.loc.x - lifted.loc.x;
            assert!(reach > 0.0 && reach + HIGHLIGHT < GAP / 2.0, "{reach}");
        }
    }

    fn frame(x: i32, y: i32, w: i32, h: i32) -> Rectangle<i32, Logical> {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    #[test]
    fn windows_are_laid_out_apart_within_the_area() {
        let windows = [
            (WindowId(1), frame(0, 0, 400, 300)),
            (WindowId(2), frame(0, 0, 300, 400)),
            (WindowId(3), frame(0, 0, 600, 250)),
        ];
        let area = frame(48, 48, 864, 544);
        let placed = lay_out(&windows, area);
        assert_eq!(placed.len(), 3);
        for (id, at, _) in &placed {
            assert!(area.contains_rect(*at), "{id:?} at {at:?}");
            for (other, elsewhere, _) in &placed {
                assert!(
                    id == other || !at.overlaps(*elsewhere),
                    "{id:?} over {other:?}"
                );
            }
        }
        let height = |id: u32| {
            let (_, at, _) = placed
                .iter()
                .find(|(placed, _, _)| *placed == WindowId(id))
                .unwrap();
            at.size.h
        };
        assert!(height(2) > height(1) && height(1) > height(3), "{placed:?}");
    }

    #[test]
    fn a_window_alone_is_shown_a_little_smaller_in_the_middle() {
        let placed = lay_out(
            &[(WindowId(1), frame(0, 0, 300, 200))],
            frame(0, 0, 1000, 800),
        );
        assert_eq!(placed[0].1, frame(358, 277, 285, 190));
    }

    #[test]
    fn a_small_window_is_shown_larger_beside_a_large_one() {
        let placed = lay_out(
            &[
                (WindowId(1), frame(0, 0, 1800, 1000)),
                (WindowId(2), frame(1800, 0, 200, 150)),
            ],
            frame(0, 0, 1200, 700),
        );
        let scale = |index: usize, width: i32| f64::from(placed[index].1.size.w) / f64::from(width);
        assert!(scale(1, 200) > 1.3 * scale(0, 1800), "{placed:?}");
        assert!(scale(1, 200) <= MOST_SCALE);
    }

    #[test]
    fn windows_of_a_row_stand_on_one_line() {
        let placed = lay_out(
            &[
                (WindowId(1), frame(0, 0, 400, 300)),
                (WindowId(2), frame(500, 0, 400, 500)),
            ],
            frame(0, 0, 1600, 900),
        );
        let bottom = |index: usize| placed[index].1.loc.y + placed[index].1.size.h;
        assert_eq!(placed[0].2, placed[1].2);
        assert!((bottom(0) - bottom(1)).abs() <= 1, "{placed:?}");
    }

    #[test]
    fn the_strip_keeps_to_the_middle_and_fits_across() {
        let usable = frame(0, 32, 960, 608);
        let few = strip(usable, (960, 640).into(), 2);
        assert_eq!(
            few,
            [
                Rectangle::new((364.0, 56.0).into(), (108.0, 72.0).into()),
                Rectangle::new((488.0, 56.0).into(), (108.0, 72.0).into()),
            ]
        );
        let many = strip(usable, (960, 640).into(), 12);
        let across = many[0].merge(many[11]);
        assert!(usable.to_f64().contains_rect(across), "{across:?}");
        for pair in many.windows(2) {
            assert!(!pair[0].overlaps(pair[1]), "{pair:?}");
        }
    }

    #[test]
    fn windows_at_one_place_go_in_the_order_they_opened_in() {
        let order = |stacked: [u32; 3], offset: i32| {
            let windows: Vec<_> = stacked
                .iter()
                .enumerate()
                .map(|(index, &id)| {
                    let step = offset * i32::try_from(index).unwrap();
                    (WindowId(id), frame(step, step, 800, 600))
                })
                .collect();
            let mut placed = lay_out(&windows, frame(0, 0, 1600, 900));
            placed.sort_by_key(|(_, at, row)| (*row, at.loc.x));
            placed
                .into_iter()
                .map(|(id, _, _)| id.0)
                .collect::<Vec<_>>()
        };
        assert_eq!(order([3, 1, 2], 0), [1, 2, 3]);
        assert_eq!(order([2, 3, 1], 0), [1, 2, 3]);
        // Cascaded, a little apart.
        assert_eq!(order([3, 1, 2], 24), [1, 2, 3]);
    }

    #[test]
    fn wide_windows_go_in_rows() {
        let windows: Vec<_> = (0..4)
            .map(|index: i32| {
                (
                    WindowId(index.unsigned_abs()),
                    frame(0, index * 10, 800, 300),
                )
            })
            .collect();
        let placed = lay_out(&windows, frame(0, 0, 1000, 800));
        let rows: std::collections::HashSet<usize> =
            placed.iter().map(|(_, _, row)| *row).collect();
        assert!(rows.len() > 1);
    }

    #[test]
    fn a_card_is_the_shape_of_its_output_with_room_beside_it_to_peek_in() {
        let usable = frame(0, 32, 1920, 1048);
        let card = card(usable, (1920, 1080).into(), false, f64::from(MARGIN));
        let shape = card.size.w / card.size.h;
        assert!((shape - 1920.0 / 1080.0).abs() < 0.01, "{card:?}");
        let room = 1920.0 * PEEK + CARD_GAP;
        assert!(card.loc.x >= room - 1.0, "{card:?}");
        assert!(
            1920.0 - (card.loc.x + card.size.w) >= room - 1.0,
            "{card:?}"
        );
        assert!(card.loc.y >= f64::from(32 + MARGIN) - 1.0, "{card:?}");
        assert!(
            card.loc.y + card.size.h <= f64::from(1080 - MARGIN) + 1.0,
            "{card:?}"
        );
    }

    #[test]
    fn a_card_keeps_under_the_strip() {
        let usable = frame(0, 0, 960, 640);
        let below = |strip| card(usable, (960, 640).into(), strip, f64::from(MARGIN));
        let under = f64::from(STRIP_TOP + WORKSPACE_HEIGHT + STRIP_BELOW);
        assert!(below(true).loc.y >= under, "{:?}", below(true));
        assert!(below(false).loc.y < under, "{:?}", below(false));
        assert!(below(false).size.w > below(true).size.w);
    }

    #[test]
    fn windows_spread_inside_the_card_short_of_its_edge() {
        let card = Rectangle::new((100.0, 60.0).into(), (700.0, 450.0).into());
        let area = inside(card);
        assert!(card.to_i32_round().contains_rect(area));
        assert_eq!(area.loc, (100 + CARD_PADDING, 60 + CARD_PADDING).into());
    }
}
