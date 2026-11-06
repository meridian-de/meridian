//! What of an output a window lies over: tiled over part of it, maximized
//! over all of it, or floating. Windows dragged against an output's edges
//! cover half of what the output leaves windows, a quarter at its corners,
//! or all of it at the top, with the room set kept around tiles. Snap
//! layouts lay them in thirds too.

use std::time::Instant;

use wayland_protocols::xdg::shell::server::xdg_toplevel::State as XdgState;

use crate::{
    animation::{Animated, Spring, mix},
    geometry::{Logical, Point, Rectangle, Size},
    grabs::Edges,
    layers::usable_area,
    outputs::Output,
    render::shadow::SliceIds,
    scene::Id,
    settings::{Side, TileGaps},
    window::WindowId,
};

const EDGE: f64 = 2.0;
const CORNER: f64 = 0.2;

/// The states telling a client it is tiled, one for each edge.
pub const TILED: [XdgState; 4] = [
    XdgState::TiledLeft,
    XdgState::TiledRight,
    XdgState::TiledTop,
    XdgState::TiledBottom,
];
const PREVIEW_INSET: f64 = 8.0;

/// Where one of a tile's edges cuts across what the output leaves windows
/// inside the room kept at its edges: `at` of `of` of the way along.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cut {
    at: i32,
    of: i32,
}

impl Cut {
    const START: Self = Self { at: 0, of: 1 };
    const END: Self = Self { at: 1, of: 1 };

    const fn of(at: i32, of: i32) -> Self {
        Self { at, of }
    }

    fn share(self) -> f64 {
        f64::from(self.at) / f64::from(self.of.max(1))
    }

    fn along(self, length: i32) -> i32 {
        let along = i64::from(length) * i64::from(self.at) / i64::from(self.of.max(1));
        i32::try_from(along).unwrap_or(length)
    }
}

/// The part of an output a window covers, by where its edges cut across.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tile {
    left: Cut,
    right: Cut,
    top: Cut,
    bottom: Cut,
}

impl Tile {
    /// All of it, as a window maximized, the room kept around it.
    pub const FULL: Self = Self::across(Cut::START, Cut::END);
    pub const LEFT: Self = Self::across(Cut::START, Cut::of(1, 2));
    pub const RIGHT: Self = Self::across(Cut::of(1, 2), Cut::END);
    pub const TOP_LEFT: Self = Self::LEFT.down(Cut::START, Cut::of(1, 2));
    pub const TOP_RIGHT: Self = Self::RIGHT.down(Cut::START, Cut::of(1, 2));
    pub const BOTTOM_LEFT: Self = Self::LEFT.down(Cut::of(1, 2), Cut::END);
    pub const BOTTOM_RIGHT: Self = Self::RIGHT.down(Cut::of(1, 2), Cut::END);
    pub const LEFT_THIRD: Self = Self::across(Cut::START, Cut::of(1, 3));
    pub const MIDDLE_THIRD: Self = Self::across(Cut::of(1, 3), Cut::of(2, 3));
    pub const RIGHT_THIRD: Self = Self::across(Cut::of(2, 3), Cut::END);
    pub const LEFT_TWO_THIRDS: Self = Self::across(Cut::START, Cut::of(2, 3));
    pub const RIGHT_TWO_THIRDS: Self = Self::across(Cut::of(1, 3), Cut::END);

    const fn across(left: Cut, right: Cut) -> Self {
        Self {
            left,
            right,
            top: Cut::START,
            bottom: Cut::END,
        }
    }

    const fn down(self, top: Cut, bottom: Cut) -> Self {
        Self {
            top,
            bottom,
            ..self
        }
    }

    fn inside(area: Rectangle<i32, Logical>, gaps: TileGaps) -> Rectangle<i32, Logical> {
        let outer = gaps
            .outer
            .min((area.size.w - 1) / 2)
            .min((area.size.h - 1) / 2)
            .max(0);
        Rectangle::new(
            (area.loc.x + outer, area.loc.y + outer).into(),
            (area.size.w - 2 * outer, area.size.h - 2 * outer).into(),
        )
    }

    /// Its part of `area`, split on whole pixels, `gaps` kept around it.
    pub fn area(self, area: Rectangle<i32, Logical>, gaps: TileGaps) -> Rectangle<i32, Logical> {
        let area = Self::inside(area, gaps);
        let (width, height) = (area.size.w, area.size.h);
        let (left, right) = (self.left.along(width), self.right.along(width));
        let (top, bottom) = (self.top.along(height), self.bottom.along(height));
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

    /// The tile [`Tile::area`] gives `frame` in `area`: where a tile went
    /// resized along with those beside it.
    pub fn at(
        frame: Rectangle<i32, Logical>,
        area: Rectangle<i32, Logical>,
        gaps: TileGaps,
    ) -> Self {
        let area = Self::inside(area, gaps);
        let (before, after) = (gaps.inner - gaps.inner / 2, gaps.inner / 2);
        let cut = |start: i32, end: i32, from: i32, length: i32| {
            let (start, end) = (start - from, end - from);
            (
                if start <= 0 {
                    Cut::START
                } else {
                    Cut::of(start - before, length)
                },
                if end >= length {
                    Cut::END
                } else {
                    Cut::of(end + after, length)
                },
            )
        };
        let (left, right) = cut(
            frame.loc.x,
            frame.loc.x + frame.size.w,
            area.loc.x,
            area.size.w,
        );
        let (top, bottom) = cut(
            frame.loc.y,
            frame.loc.y + frame.size.h,
            area.loc.y,
            area.size.h,
        );
        Self {
            left,
            right,
            top,
            bottom,
        }
    }

    /// Cut back so as not to cover those of `others` it would share an
    /// edge with: from the side of one reaching across all of it, as far as
    /// that one's edge, never off an edge of the output it was put against.
    /// One covering all of it, it covers as it is. Then grown to meet those
    /// facing it across the room they leave.
    #[must_use]
    pub fn beside(mut self, others: impl IntoIterator<Item = Self>) -> Self {
        let others: Vec<Self> = others.into_iter().collect();
        for &other in &others {
            let overlaps = self.left.share() < other.right.share()
                && other.left.share() < self.right.share()
                && self.top.share() < other.bottom.share()
                && other.top.share() < self.bottom.share();
            if !overlaps {
                continue;
            }
            let across = other.left.share() <= self.left.share()
                && other.right.share() >= self.right.share();
            let down = other.top.share() <= self.top.share()
                && other.bottom.share() >= self.bottom.share();
            let mut cut = self;
            if across && !down {
                (cut.top, cut.bottom) =
                    cut_along((self.top, self.bottom), (other.top, other.bottom));
            } else if down && !across {
                (cut.left, cut.right) =
                    cut_along((self.left, self.right), (other.left, other.right));
            }
            if cut.left.share() < cut.right.share() && cut.top.share() < cut.bottom.share() {
                self = cut;
            }
        }
        self.grown(&others)
    }

    fn grown(mut self, others: &[Self]) -> Self {
        let level = |tile: Self, other: &Self| {
            tile.top.share() < other.bottom.share() && other.top.share() < tile.bottom.share()
        };
        let above = |tile: Self, other: &Self| {
            tile.left.share() < other.right.share() && other.left.share() < tile.right.share()
        };
        if self.right.share() < 1.0 {
            let facing = others.iter().filter(|other| level(self, other));
            let edges = facing.map(|other| other.left);
            self.right = nearest(
                edges.filter(|edge| edge.share() >= self.right.share()),
                false,
            )
            .unwrap_or(self.right);
        }
        if self.left.share() > 0.0 {
            let facing = others.iter().filter(|other| level(self, other));
            let edges = facing.map(|other| other.right);
            self.left = nearest(edges.filter(|edge| edge.share() <= self.left.share()), true)
                .unwrap_or(self.left);
        }
        if self.bottom.share() < 1.0 {
            let facing = others.iter().filter(|other| above(self, other));
            let edges = facing.map(|other| other.top);
            self.bottom = nearest(
                edges.filter(|edge| edge.share() >= self.bottom.share()),
                false,
            )
            .unwrap_or(self.bottom);
        }
        if self.top.share() > 0.0 {
            let facing = others.iter().filter(|other| above(self, other));
            let edges = facing.map(|other| other.bottom);
            self.top = nearest(edges.filter(|edge| edge.share() <= self.top.share()), true)
                .unwrap_or(self.top);
        }
        self
    }

    /// Top to bottom against the output's edge on `side` and not the other,
    /// however wide.
    pub fn against(self, side: Side) -> bool {
        let tall = self.top.share() <= 0.0 && self.bottom.share() >= 1.0;
        let (left, right) = (self.left.share() <= 0.0, self.right.share() >= 1.0);
        tall && match side {
            Side::Left => left && !right,
            Side::Right => right && !left,
        }
    }

    /// Of `edges`, those not against the output's, which it is resized by.
    pub fn inner(self, edges: Edges) -> Edges {
        Edges {
            left: edges.left && self.left.share() > 0.0,
            right: edges.right && self.right.share() < 1.0,
            top: edges.top && self.top.share() > 0.0,
            bottom: edges.bottom && self.bottom.share() < 1.0,
            centred: false,
        }
    }
}

fn cut_along((from, to): (Cut, Cut), (start, end): (Cut, Cut)) -> (Cut, Cut) {
    let (at_start, at_end) = (from.share() <= 0.0, to.share() >= 1.0);
    if at_start && !at_end {
        if start.share() > from.share() {
            (from, start)
        } else {
            (from, end)
        }
    } else if at_end && !at_start {
        if end.share() < to.share() {
            (end, to)
        } else {
            (start, to)
        }
    } else if start.share() > from.share() {
        (from, start)
    } else {
        (end, to)
    }
}

fn nearest(cuts: impl Iterator<Item = Cut>, last: bool) -> Option<Cut> {
    let along = |a: &Cut, b: &Cut| a.share().total_cmp(&b.share());
    if last {
        cuts.max_by(along)
    } else {
        cuts.min_by(along)
    }
}

/// What of an output a window lies over, whether or not it is fullscreen
/// over that.
#[derive(Debug, Clone, PartialEq)]
pub enum Fit {
    Floating,
    Tiled {
        output: Output,
        tile: Tile,
    },
    /// Over all the room the output leaves windows, that kept around tiles
    /// aside; the tile it was maximized from, which it goes back to.
    Maximized {
        output: Output,
        from: Option<Tile>,
    },
}

impl Fit {
    pub fn output(&self) -> Option<&Output> {
        match self {
            Self::Floating => None,
            Self::Tiled { output, .. } | Self::Maximized { output, .. } => Some(output),
        }
    }

    /// The same, on another output.
    pub fn on(&self, to: &Output) -> Self {
        match self.clone() {
            Self::Floating => Self::Floating,
            Self::Tiled { tile, .. } => Self::Tiled {
                output: to.clone(),
                tile,
            },
            Self::Maximized { from, .. } => Self::Maximized {
                output: to.clone(),
                from,
            },
        }
    }

    /// Where a window so goes, `gaps` kept around it; none when floating.
    pub fn area(&self, gaps: TileGaps) -> Option<Rectangle<i32, Logical>> {
        match self {
            Self::Floating => None,
            Self::Tiled { output, tile } => Some(tile.area(usable_area(output), gaps)),
            Self::Maximized { output, .. } => Some(Tile::FULL.area(usable_area(output), gaps)),
        }
    }
}

/// What a window dropped where the pointer is does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Snap {
    Maximize,
    Tile(Tile),
}

impl Snap {
    /// Where a window goes on `output`.
    pub fn area(self, output: &Output, gaps: TileGaps) -> Rectangle<i32, Logical> {
        let usable = usable_area(output);
        match self {
            Self::Maximize => Tile::FULL.area(usable, gaps),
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
    /// Its rim's and its shadow's, on glass.
    pub rim_id: Id,
    pub shadow_ids: SliceIds,
    from: Rectangle<f64, Logical>,
    from_opacity: f64,
    along: Animated,
    spring: Spring,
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
        let spring = Spring::QUICK.at_speed(speed);
        Self {
            window,
            output,
            snap,
            gaps,
            id: Id::new(),
            rim_id: Id::new(),
            shadow_ids: std::array::from_fn(|_| Id::new()),
            from: frame.to_f64(),
            from_opacity: 0.0,
            along: Animated::at(0.0).toward(1.0, spring, now),
            spring,
        }
    }

    /// Goes over to another place from where it shows at `now`.
    pub fn retarget(&mut self, output: Output, snap: Snap, now: Instant) {
        self.from = self.preview(now);
        self.from_opacity = self.opacity(now);
        self.output = output;
        self.snap = snap;
        self.along = Animated::at(0.0).toward(1.0, self.spring, now);
    }

    fn grown(&self) -> Rectangle<f64, Logical> {
        let area = self.snap.area(&self.output, self.gaps).to_f64();
        Rectangle::new(
            area.loc + Point::from((PREVIEW_INSET, PREVIEW_INSET)),
            area.size - Size::from((2.0 * PREVIEW_INSET, 2.0 * PREVIEW_INSET)),
        )
    }

    /// All the preview covers on its way to where it goes.
    pub fn room(&self) -> Rectangle<f64, Logical> {
        self.from.merge(self.grown())
    }

    /// Where the preview shows at `now`.
    pub fn preview(&self, now: Instant) -> Rectangle<f64, Logical> {
        let to = self.grown();
        let along = self.along.value(now);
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
        mix(self.from_opacity, 1.0, self.along.value(now))
    }

    pub fn settled(&self, now: Instant) -> bool {
        self.along.done(now)
    }
}

pub(crate) const SLACK: i32 = 4;

/// The tiles among `tiles` that follow `edges` of the one `dragged` being
/// dragged, `gap` apart: those across each edge, and those along it on
/// either side as far as it runs on, lined up with them. Each with its
/// own edges that follow; `dragged` among them with those of its edges
/// that have tiles across.
pub fn along_edges(
    dragged: WindowId,
    edges: Edges,
    tiles: &[(WindowId, Rectangle<i32, Logical>)],
    gap: i32,
) -> Vec<(WindowId, Edges)> {
    let Some(from) = tiles.iter().position(|&(id, _)| id == dragged) else {
        return Vec::new();
    };
    let frame = tiles[from].1;
    let mut follows = vec![Edges::default(); tiles.len()];
    let sides = [
        (edges.left, Axis::Across, false),
        (edges.right, Axis::Across, true),
        (edges.top, Axis::Down, false),
        (edges.bottom, Axis::Down, true),
    ];
    for (dragged_side, axis, at_end) in sides {
        if !dragged_side {
            continue;
        }
        // The ends of the tiles before the edge meet it, the starts of
        // those after it meet it `gap` further on.
        let line = if at_end {
            axis.end(frame)
        } else {
            axis.start(frame) - gap
        };
        let (ends, starts) = on_line(tiles, from, at_end, line, gap, axis);
        if ends.is_empty() || starts.is_empty() {
            continue;
        }
        for (indices, at_end) in [(ends, true), (starts, false)] {
            for index in indices {
                let edges = &mut follows[index];
                match (axis, at_end) {
                    (Axis::Across, true) => edges.right = true,
                    (Axis::Across, false) => edges.left = true,
                    (Axis::Down, true) => edges.bottom = true,
                    (Axis::Down, false) => edges.top = true,
                }
            }
        }
    }
    tiles
        .iter()
        .zip(follows)
        .filter(|(_, edges)| *edges != Edges::default())
        .map(|(&(id, _), edges)| (id, edges))
        .collect()
}

#[derive(Debug, Clone, Copy)]
enum Axis {
    Across,
    Down,
}

impl Axis {
    fn start(self, frame: Rectangle<i32, Logical>) -> i32 {
        match self {
            Self::Across => frame.loc.x,
            Self::Down => frame.loc.y,
        }
    }

    fn end(self, frame: Rectangle<i32, Logical>) -> i32 {
        match self {
            Self::Across => frame.loc.x + frame.size.w,
            Self::Down => frame.loc.y + frame.size.h,
        }
    }

    fn span(self, frame: Rectangle<i32, Logical>) -> (i32, i32) {
        match self {
            Self::Across => (frame.loc.y, frame.loc.y + frame.size.h),
            Self::Down => (frame.loc.x, frame.loc.x + frame.size.w),
        }
    }
}

fn on_line(
    tiles: &[(WindowId, Rectangle<i32, Logical>)],
    from: usize,
    at_end: bool,
    line: i32,
    gap: i32,
    axis: Axis,
) -> (Vec<usize>, Vec<usize>) {
    let (mut ends, mut starts) = if at_end {
        (vec![from], Vec::new())
    } else {
        (Vec::new(), vec![from])
    };
    // Across from one of `others`, or lined up along the edge with one,
    // `gap` or so apart.
    let joined = |index: usize, others: &[usize], reach: i32| {
        let (start, end) = axis.span(tiles[index].1);
        others.iter().any(|&other| {
            let (other_start, other_end) = axis.span(tiles[other].1);
            start < other_end + reach && other_start < end + reach
        })
    };
    let along = gap + SLACK;
    loop {
        let mut grown = false;
        for (index, &(_, frame)) in tiles.iter().enumerate() {
            if !ends.contains(&index)
                && (axis.end(frame) - line).abs() <= SLACK
                && (joined(index, &starts, 0) || joined(index, &ends, along))
            {
                ends.push(index);
                grown = true;
            }
            if !starts.contains(&index)
                && (axis.start(frame) - line - gap).abs() <= SLACK
                && (joined(index, &ends, 0) || joined(index, &starts, along))
            {
                starts.push(index);
                grown = true;
            }
        }
        if !grown {
            return (ends, starts);
        }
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
        Tile::TOP_LEFT
    } else if corner(at_right, at_top, near_right, near_top) {
        Tile::TOP_RIGHT
    } else if corner(at_left, at_bottom, near_left, near_bottom) {
        Tile::BOTTOM_LEFT
    } else if corner(at_right, at_bottom, near_right, near_bottom) {
        Tile::BOTTOM_RIGHT
    } else if at_left {
        Tile::LEFT
    } else if at_right {
        Tile::RIGHT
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
        assert_eq!(alone((0.0, 400.0)), Some(Snap::Tile(Tile::LEFT)));
        assert_eq!(alone((999.0, 400.0)), Some(Snap::Tile(Tile::RIGHT)));
        assert_eq!(alone((500.0, 0.0)), Some(Snap::Maximize));
        assert_eq!(alone((500.0, 799.0)), None);
        assert_eq!(alone((500.0, 400.0)), None);
    }

    #[test]
    fn corners_take_quarters_from_either_edge() {
        assert_eq!(alone((0.0, 50.0)), Some(Snap::Tile(Tile::TOP_LEFT)));
        assert_eq!(alone((50.0, 0.0)), Some(Snap::Tile(Tile::TOP_LEFT)));
        assert_eq!(alone((999.0, 790.0)), Some(Snap::Tile(Tile::BOTTOM_RIGHT)));
        assert_eq!(alone((950.0, 799.0)), Some(Snap::Tile(Tile::BOTTOM_RIGHT)));
        assert_eq!(alone((0.0, 700.0)), Some(Snap::Tile(Tile::BOTTOM_LEFT)));
    }

    #[test]
    fn an_edge_another_output_goes_on_from_is_no_wall() {
        let right_of = |point: Point<f64, Logical>| point.x >= 1000.0;
        assert_eq!(snap_at((999.0, 400.0).into(), output(), right_of), None);
        assert_eq!(
            snap_at((0.0, 400.0).into(), output(), right_of),
            Some(Snap::Tile(Tile::LEFT))
        );
    }

    #[test]
    fn tiles_split_odd_sizes_without_a_gap() {
        let area = Rectangle::new((10, 30).into(), (1001, 701).into());
        let left = Tile::LEFT.area(area, TileGaps::default());
        let right = Tile::RIGHT.area(area, TileGaps::default());
        assert_eq!(left.loc.x + left.size.w, right.loc.x);
        assert_eq!(right.loc.x + right.size.w, 1011);
        let top = Tile::TOP_RIGHT.area(area, TileGaps::default());
        let bottom = Tile::BOTTOM_RIGHT.area(area, TileGaps::default());
        assert_eq!(top.loc.y + top.size.h, bottom.loc.y);
        assert_eq!(bottom.loc.y + bottom.size.h, 731);
    }

    #[test]
    fn tiles_keep_room_between_them_and_around_them() {
        let area = Rectangle::new((0, 0).into(), (1000, 800).into());
        let gaps = TileGaps { inner: 8, outer: 8 };
        let left = Tile::LEFT.area(area, gaps);
        let right = Tile::RIGHT.area(area, gaps);
        assert_eq!((left.loc.x, left.loc.y), (8, 8));
        assert_eq!(right.loc.x - (left.loc.x + left.size.w), 8);
        assert_eq!(right.loc.x + right.size.w, 992);
        assert_eq!(left.size.h, 784);
        let [first, middle, last] = [Tile::LEFT_THIRD, Tile::MIDDLE_THIRD, Tile::RIGHT_THIRD]
            .map(|tile| tile.area(area, gaps));
        assert_eq!(middle.loc.x - (first.loc.x + first.size.w), 8);
        assert_eq!(last.loc.x - (middle.loc.x + middle.size.w), 8);
        let quarter = Tile::BOTTOM_RIGHT.area(area, gaps);
        let above = Tile::TOP_RIGHT.area(area, gaps);
        assert_eq!(quarter.loc.y - (above.loc.y + above.size.h), 8);
        assert_eq!(quarter.loc.y + quarter.size.h, 792);
    }

    #[test]
    fn a_half_takes_the_room_tiles_facing_it_leave() {
        let column = Cut::of(7, 10);
        let narrow = [Tile::TOP_RIGHT, Tile::BOTTOM_RIGHT].map(|tile| Tile {
            left: column,
            ..tile
        });
        assert_eq!(Tile::LEFT.beside(narrow), Tile::across(Cut::START, column));
        // Facing nothing, it stays a half; beside a quarter, it grows only
        // where that quarter is.
        assert_eq!(Tile::LEFT.beside([]), Tile::LEFT);
        assert_eq!(
            Tile::LEFT.beside([narrow[0]]),
            Tile::across(Cut::START, column)
        );
        let below = Tile::BOTTOM_LEFT.down(Cut::of(6, 10), Cut::END);
        assert_eq!(
            Tile::TOP_LEFT.beside([below]),
            Tile::LEFT.down(Cut::START, Cut::of(6, 10))
        );
    }

    #[test]
    fn a_half_dropped_where_a_narrower_tile_lies_against_that_edge_goes_over_it() {
        let narrow = Tile::across(Cut::START, Cut::of(4, 10));
        let beside = Tile::across(Cut::of(4, 10), Cut::END);
        assert_eq!(Tile::LEFT.beside([narrow]), narrow);
        assert_eq!(Tile::LEFT.beside([narrow, beside]), narrow);
        let narrow_right = Tile::across(Cut::of(6, 10), Cut::END);
        assert_eq!(Tile::RIGHT.beside([narrow_right]), narrow_right);
        // Short of the edge, the room between it and the edge.
        let inside = Tile::across(Cut::of(6, 10), Cut::of(8, 10));
        assert_eq!(
            Tile::RIGHT.beside([inside]),
            Tile::across(Cut::of(8, 10), Cut::END)
        );
        let quarter = Tile::LEFT.down(Cut::START, Cut::of(1, 2));
        let narrow_quarter =
            Tile::across(Cut::START, Cut::of(4, 10)).down(Cut::START, Cut::of(1, 2));
        assert_eq!(quarter.beside([narrow_quarter]), narrow_quarter);
    }

    #[test]
    fn a_tile_resized_is_laid_where_it_was_resized_to() {
        let area = Rectangle::new((0, 0).into(), (1000, 800).into());
        let gaps = TileGaps { inner: 8, outer: 8 };
        for frame in [
            Rectangle::new((8, 8).into(), (551, 390).into()),
            Rectangle::new((567, 406).into(), (425, 386).into()),
            Tile::TOP_RIGHT.area(area, gaps),
        ] {
            assert_eq!(Tile::at(frame, area, gaps).area(area, gaps), frame);
        }
    }

    #[test]
    fn edges_dragged_carry_the_tiles_along_them() {
        let area = Rectangle::new((0, 0).into(), (1000, 800).into());
        let gaps = TileGaps { inner: 8, outer: 8 };
        let [main, above, below] = [WindowId(1), WindowId(2), WindowId(3)];
        let tiles = [
            (main, Tile::LEFT.area(area, gaps)),
            (above, Tile::TOP_RIGHT.area(area, gaps)),
            (below, Tile::BOTTOM_RIGHT.area(area, gaps)),
        ];
        let edges = |left, right, top, bottom| Edges {
            left,
            right,
            top,
            bottom,
            centred: false,
        };
        let (left, right) = (
            edges(true, false, false, false),
            edges(false, true, false, false),
        );
        let (top, bottom) = (
            edges(false, false, true, false),
            edges(false, false, false, true),
        );
        // From beside the upper one, the lower one comes along too.
        assert_eq!(
            along_edges(above, left, &tiles, 8),
            [(main, right), (above, left), (below, left)]
        );
        assert_eq!(
            along_edges(below, top, &tiles, 8),
            [(above, bottom), (below, top)]
        );
        // Against the output's edges, none, and a corner keeps the edge
        // with tiles across.
        assert_eq!(along_edges(main, left, &tiles, 8), []);
        assert_eq!(
            along_edges(main, edges(false, true, false, true), &tiles, 8),
            [(main, right), (above, left), (below, left)]
        );
    }

    #[test]
    fn an_edge_between_quarters_carries_those_lined_up_along_it() {
        let area = Rectangle::new((0, 0).into(), (1000, 800).into());
        let gaps = TileGaps { inner: 8, outer: 8 };
        let ids = [WindowId(1), WindowId(2), WindowId(3), WindowId(4)];
        let tiles: Vec<(WindowId, Rectangle<i32, Logical>)> = ids
            .into_iter()
            .zip([
                Tile::TOP_LEFT,
                Tile::TOP_RIGHT,
                Tile::BOTTOM_LEFT,
                Tile::BOTTOM_RIGHT,
            ])
            .map(|(id, tile)| (id, tile.area(area, gaps)))
            .collect();
        let right = Edges {
            right: true,
            ..Edges::default()
        };
        let left = Edges {
            left: true,
            ..Edges::default()
        };
        let mut followed = along_edges(ids[0], right, &tiles, 8);
        followed.sort_by_key(|&(id, _)| id);
        assert_eq!(
            followed,
            [
                (ids[0], right),
                (ids[1], left),
                (ids[2], right),
                (ids[3], left)
            ]
        );
        // Moved out of line, the lower two no longer follow.
        let mut apart = tiles.clone();
        apart[2].1.size.w -= 60;
        apart[3].1.loc.x -= 60;
        apart[3].1.size.w += 60;
        assert_eq!(
            along_edges(ids[0], right, &apart, 8),
            [(ids[0], right), (ids[1], left)]
        );
    }

    #[test]
    fn thirds_meet_and_two_thirds_end_where_a_third_begins() {
        let area = Rectangle::new((10, 30).into(), (1001, 700).into());
        let [left, middle, right] = [Tile::LEFT_THIRD, Tile::MIDDLE_THIRD, Tile::RIGHT_THIRD]
            .map(|tile| tile.area(area, TileGaps::default()));
        assert_eq!(left.loc.x, 10);
        assert_eq!(left.loc.x + left.size.w, middle.loc.x);
        assert_eq!(middle.loc.x + middle.size.w, right.loc.x);
        assert_eq!(right.loc.x + right.size.w, 1011);
        assert_eq!(middle.size.h, 700);
        let wide = Tile::LEFT_TWO_THIRDS.area(area, TileGaps::default());
        assert_eq!(wide.loc.x + wide.size.w, right.loc.x);
        assert_eq!(
            Tile::RIGHT_TWO_THIRDS.area(area, TileGaps::default()).loc.x,
            middle.loc.x
        );
    }
}
