//! Windows dragged against an output's edges: dropped there, they cover
//! half of what the output leaves windows, a quarter at its corners, or
//! all of it at the top, with the room set kept around tiles. Snap layouts
//! lay them in thirds too.

use std::time::{Duration, Instant};

use smithay::{
    backend::renderer::element::Id,
    output::Output,
    reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::State as XdgState,
    utils::{Logical, Point, Rectangle, Size},
};

use crate::{
    animation::{ease_out, mix},
    layers::usable_area,
    settings::TileGaps,
    window::WindowId,
};

const EDGE: f64 = 2.0;
const CORNER: f64 = 0.2;

/// Every state a tile sets.
pub const TILED: [XdgState; 4] = [
    XdgState::TiledLeft,
    XdgState::TiledRight,
    XdgState::TiledTop,
    XdgState::TiledBottom,
];
const PREVIEW_INSET: f64 = 8.0;

/// The part of an output a window covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tile {
    /// All of it, as a window maximized, the room kept around it.
    Full,
    Left,
    Right,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    LeftThird,
    MiddleThird,
    RightThird,
    LeftTwoThirds,
    RightTwoThirds,
}

/// What a window dropped where the pointer is does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Snap {
    Maximize,
    Tile(Tile),
}

impl Tile {
    /// Its part of `area`, split on whole pixels, `gaps` kept around it.
    pub fn area(self, area: Rectangle<i32, Logical>, gaps: TileGaps) -> Rectangle<i32, Logical> {
        let outer = gaps
            .outer
            .min((area.size.w - 1) / 2)
            .min((area.size.h - 1) / 2)
            .max(0);
        let area: Rectangle<i32, Logical> = Rectangle::new(
            (area.loc.x + outer, area.loc.y + outer).into(),
            (area.size.w - 2 * outer, area.size.h - 2 * outer).into(),
        );
        let (width, height) = (area.size.w, area.size.h);
        let (half, third, two_thirds) = (width / 2, width / 3, width * 2 / 3);
        let (left, right) = match self {
            Self::Full => (0, width),
            Self::Left | Self::TopLeft | Self::BottomLeft => (0, half),
            Self::Right | Self::TopRight | Self::BottomRight => (half, width),
            Self::LeftThird => (0, third),
            Self::MiddleThird => (third, two_thirds),
            Self::RightThird => (two_thirds, width),
            Self::LeftTwoThirds => (0, two_thirds),
            Self::RightTwoThirds => (third, width),
        };
        let (top, bottom) = match self {
            Self::TopLeft | Self::TopRight => (0, height / 2),
            Self::BottomLeft | Self::BottomRight => (height / 2, height),
            _ => (0, height),
        };
        // Split between the two sides of an edge shared with another tile.
        let (before, after) = (gaps.inner - gaps.inner / 2, gaps.inner / 2);
        let inset = |start: i32, end: i32, length: i32| {
            (
                if start == 0 { 0 } else { start + before },
                if end == length { length } else { end - after },
            )
        };
        let ((left, right), (top, bottom)) =
            (inset(left, right, width), inset(top, bottom, height));
        let (right, bottom) = (right.max(left + 1), bottom.max(top + 1));
        Rectangle::new(
            (area.loc.x + left, area.loc.y + top).into(),
            (right - left, bottom - top).into(),
        )
    }

    /// The edges it keeps against others, for the client to square.
    pub fn states(self) -> &'static [XdgState] {
        match self {
            Self::Full => &TILED,
            Self::Left | Self::LeftThird | Self::LeftTwoThirds => &[
                XdgState::TiledLeft,
                XdgState::TiledTop,
                XdgState::TiledBottom,
            ],
            Self::Right | Self::RightThird | Self::RightTwoThirds => &[
                XdgState::TiledRight,
                XdgState::TiledTop,
                XdgState::TiledBottom,
            ],
            Self::MiddleThird => &[XdgState::TiledTop, XdgState::TiledBottom],
            Self::TopLeft => &[XdgState::TiledLeft, XdgState::TiledTop],
            Self::TopRight => &[XdgState::TiledRight, XdgState::TiledTop],
            Self::BottomLeft => &[XdgState::TiledLeft, XdgState::TiledBottom],
            Self::BottomRight => &[XdgState::TiledRight, XdgState::TiledBottom],
        }
    }
}

impl Snap {
    /// Maximized windows touch the edges; while tiles keep room around
    /// them, one dropped at the top is tiled over all the output instead.
    pub fn kept_apart(self, gaps: TileGaps) -> Self {
        match self {
            Self::Maximize if gaps != TileGaps::default() => Self::Tile(Tile::Full),
            snap => snap,
        }
    }

    /// Where a window goes on `output`.
    pub fn area(self, output: &Output, gaps: TileGaps) -> Rectangle<i32, Logical> {
        let usable = usable_area(output);
        match self {
            Self::Maximize => usable,
            Self::Tile(tile) => tile.area(usable, gaps),
        }
    }
}

/// A window held against an output's edge: where it goes dropped, and a
/// preview of that growing out of the window.
#[derive(Debug)]
pub struct Snapping {
    pub window: WindowId,
    pub output: Output,
    pub snap: Snap,
    gaps: TileGaps,
    /// The preview's, from frame to frame.
    pub id: Id,
    from: Rectangle<f64, Logical>,
    from_opacity: f64,
    start: Instant,
    length: Duration,
}

impl Snapping {
    /// Grows out of `frame`, the window's, at `speed` times the usual pace;
    /// at once when `speed` is infinite.
    pub fn new(
        window: WindowId,
        output: Output,
        snap: Snap,
        gaps: TileGaps,
        frame: Rectangle<i32, Logical>,
        now: Instant,
        speed: f64,
    ) -> Self {
        Self {
            window,
            output,
            snap,
            gaps,
            id: Id::new(),
            from: frame.to_f64(),
            from_opacity: 0.0,
            start: now,
            length: Duration::from_millis(200).div_f64(speed.max(0.01)),
        }
    }

    /// Goes over to another place from where it shows at `now`.
    pub fn retarget(&mut self, output: Output, snap: Snap, now: Instant) {
        self.from = self.preview(now);
        self.from_opacity = self.opacity(now);
        self.output = output;
        self.snap = snap;
        self.start = now;
    }

    fn along(&self, now: Instant) -> f64 {
        if self.length.is_zero() {
            return 1.0;
        }
        ease_out(
            (now.duration_since(self.start).as_secs_f64() / self.length.as_secs_f64()).min(1.0),
        )
    }

    /// Where the preview shows at `now`.
    pub fn preview(&self, now: Instant) -> Rectangle<f64, Logical> {
        let area = self.snap.area(&self.output, self.gaps).to_f64();
        let to = Rectangle::new(
            area.loc + Point::from((PREVIEW_INSET, PREVIEW_INSET)),
            area.size - Size::from((2.0 * PREVIEW_INSET, 2.0 * PREVIEW_INSET)),
        );
        let along = self.along(now);
        Rectangle::new(
            (
                mix(self.from.loc.x, to.loc.x, along),
                mix(self.from.loc.y, to.loc.y, along),
            )
                .into(),
            (
                mix(self.from.size.w, to.size.w, along),
                mix(self.from.size.h, to.size.h, along),
            )
                .into(),
        )
    }

    pub fn opacity(&self, now: Instant) -> f64 {
        mix(self.from_opacity, 1.0, self.along(now))
    }

    pub fn settled(&self, now: Instant) -> bool {
        now.duration_since(self.start) >= self.length
    }
}

/// Where a window dragged with the pointer at `point` goes when dropped,
/// on an output covering `output`: at its edges only where the pointer
/// cannot go on to another output, which `open` tells.
pub fn snap_at(
    point: Point<f64, Logical>,
    output: Rectangle<i32, Logical>,
    open: impl Fn(Point<f64, Logical>) -> bool,
) -> Option<Snap> {
    let output = output.to_f64();
    let (left, top) = (output.loc.x, output.loc.y);
    let (right, bottom) = (left + output.size.w, top + output.size.h);
    let wall = |at: bool, beyond: Point<f64, Logical>| at && !open(beyond);
    let at_left = wall(point.x < left + EDGE, (left - 1.0, point.y).into());
    let at_right = wall(point.x >= right - EDGE, (right, point.y).into());
    let at_top = wall(point.y < top + EDGE, (point.x, top - 1.0).into());
    let at_bottom = wall(point.y >= bottom - EDGE, (point.x, bottom).into());
    let near_left = point.x < left + output.size.w * CORNER;
    let near_right = point.x >= right - output.size.w * CORNER;
    let near_top = point.y < top + output.size.h * CORNER;
    let near_bottom = point.y >= bottom - output.size.h * CORNER;
    let corner = |side: bool, end: bool, near_side: bool, near_end: bool| {
        (side && near_end) || (end && near_side)
    };
    let tile = if corner(at_left, at_top, near_left, near_top) {
        Tile::TopLeft
    } else if corner(at_right, at_top, near_right, near_top) {
        Tile::TopRight
    } else if corner(at_left, at_bottom, near_left, near_bottom) {
        Tile::BottomLeft
    } else if corner(at_right, at_bottom, near_right, near_bottom) {
        Tile::BottomRight
    } else if at_left {
        Tile::Left
    } else if at_right {
        Tile::Right
    } else if at_top {
        return Some(Snap::Maximize);
    } else {
        return None;
    };
    Some(Snap::Tile(tile))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn output() -> Rectangle<i32, Logical> {
        Rectangle::new((0, 0).into(), (1000, 800).into())
    }

    fn alone(point: (f64, f64)) -> Option<Snap> {
        snap_at(point.into(), output(), |_| false)
    }

    #[test]
    fn edges_take_halves_and_the_top_maximizes() {
        assert_eq!(alone((0.0, 400.0)), Some(Snap::Tile(Tile::Left)));
        assert_eq!(alone((999.0, 400.0)), Some(Snap::Tile(Tile::Right)));
        assert_eq!(alone((500.0, 0.0)), Some(Snap::Maximize));
        assert_eq!(alone((500.0, 799.0)), None);
        assert_eq!(alone((500.0, 400.0)), None);
    }

    #[test]
    fn corners_take_quarters_from_either_edge() {
        assert_eq!(alone((0.0, 50.0)), Some(Snap::Tile(Tile::TopLeft)));
        assert_eq!(alone((50.0, 0.0)), Some(Snap::Tile(Tile::TopLeft)));
        assert_eq!(alone((999.0, 790.0)), Some(Snap::Tile(Tile::BottomRight)));
        assert_eq!(alone((950.0, 799.0)), Some(Snap::Tile(Tile::BottomRight)));
        assert_eq!(alone((0.0, 700.0)), Some(Snap::Tile(Tile::BottomLeft)));
    }

    #[test]
    fn an_edge_another_output_goes_on_from_is_no_wall() {
        let right_of = |point: Point<f64, Logical>| point.x >= 1000.0;
        assert_eq!(snap_at((999.0, 400.0).into(), output(), right_of), None);
        assert_eq!(
            snap_at((0.0, 400.0).into(), output(), right_of),
            Some(Snap::Tile(Tile::Left))
        );
    }

    #[test]
    fn tiles_split_odd_sizes_without_a_gap() {
        let area = Rectangle::new((10, 30).into(), (1001, 701).into());
        let left = Tile::Left.area(area, TileGaps::default());
        let right = Tile::Right.area(area, TileGaps::default());
        assert_eq!(left.loc.x + left.size.w, right.loc.x);
        assert_eq!(right.loc.x + right.size.w, 1011);
        let top = Tile::TopRight.area(area, TileGaps::default());
        let bottom = Tile::BottomRight.area(area, TileGaps::default());
        assert_eq!(top.loc.y + top.size.h, bottom.loc.y);
        assert_eq!(bottom.loc.y + bottom.size.h, 731);
    }

    #[test]
    fn tiles_keep_room_between_them_and_around_them() {
        let area = Rectangle::new((0, 0).into(), (1000, 800).into());
        let gaps = TileGaps { inner: 8, outer: 8 };
        let left = Tile::Left.area(area, gaps);
        let right = Tile::Right.area(area, gaps);
        assert_eq!((left.loc.x, left.loc.y), (8, 8));
        assert_eq!(right.loc.x - (left.loc.x + left.size.w), 8);
        assert_eq!(right.loc.x + right.size.w, 992);
        assert_eq!(left.size.h, 784);
        let [first, middle, last] = [Tile::LeftThird, Tile::MiddleThird, Tile::RightThird]
            .map(|tile| tile.area(area, gaps));
        assert_eq!(middle.loc.x - (first.loc.x + first.size.w), 8);
        assert_eq!(last.loc.x - (middle.loc.x + middle.size.w), 8);
        let quarter = Tile::BottomRight.area(area, gaps);
        let above = Tile::TopRight.area(area, gaps);
        assert_eq!(quarter.loc.y - (above.loc.y + above.size.h), 8);
        assert_eq!(quarter.loc.y + quarter.size.h, 792);
    }

    #[test]
    fn thirds_meet_and_two_thirds_end_where_a_third_begins() {
        let area = Rectangle::new((10, 30).into(), (1001, 700).into());
        let [left, middle, right] = [Tile::LeftThird, Tile::MiddleThird, Tile::RightThird]
            .map(|tile| tile.area(area, TileGaps::default()));
        assert_eq!(left.loc.x, 10);
        assert_eq!(left.loc.x + left.size.w, middle.loc.x);
        assert_eq!(middle.loc.x + middle.size.w, right.loc.x);
        assert_eq!(right.loc.x + right.size.w, 1011);
        assert_eq!(middle.size.h, 700);
        let wide = Tile::LeftTwoThirds.area(area, TileGaps::default());
        assert_eq!(wide.loc.x + wide.size.w, right.loc.x);
        assert_eq!(
            Tile::RightTwoThirds.area(area, TileGaps::default()).loc.x,
            middle.loc.x
        );
    }
}
