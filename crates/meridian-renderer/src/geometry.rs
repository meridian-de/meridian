//! Points, sizes and rectangles, each in the coordinate space it belongs
//! to, and the scales and transforms that take them from one to another.
//!
//! Integer arithmetic saturates on overflow, and a size never
//! goes below zero.

use std::{
    fmt,
    marker::PhantomData,
    ops::{Add, AddAssign, Div, Mul, Sub, SubAssign},
};

/// The compositor's space, the one windows are laid out in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Logical;

/// A display's pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Physical;

/// A client buffer's pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Buffer;

/// Pixels of no space in particular, as of an image.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Raw;

mod sealed {
    pub trait Sealed {}
    impl Sealed for i32 {}
    impl Sealed for f64 {}
}

/// What coordinates are counted in: whole pixels, or fractions of them.
pub trait Coordinate:
    sealed::Sealed + Copy + Default + PartialOrd + fmt::Debug + Add<Output = Self> + Sub<Output = Self>
{
    const ZERO: Self;

    fn to_f64(self) -> f64;
    #[must_use]
    fn saturating_add(self, other: Self) -> Self;
    #[must_use]
    fn saturating_sub(self, other: Self) -> Self;
    #[must_use]
    fn upscale(self, scale: Self) -> Self;
    #[must_use]
    fn downscale(self, scale: Self) -> Self;

    #[must_use]
    fn min(self, other: Self) -> Self {
        if other < self { other } else { self }
    }

    #[must_use]
    fn max(self, other: Self) -> Self {
        if other > self { other } else { self }
    }

    fn non_negative(self) -> bool {
        self >= Self::ZERO
    }
}

impl Coordinate for i32 {
    const ZERO: Self = 0;

    fn to_f64(self) -> f64 {
        f64::from(self)
    }

    fn saturating_add(self, other: Self) -> Self {
        i32::saturating_add(self, other)
    }

    fn saturating_sub(self, other: Self) -> Self {
        i32::saturating_sub(self, other)
    }

    fn upscale(self, scale: Self) -> Self {
        self.saturating_mul(scale)
    }

    fn downscale(self, scale: Self) -> Self {
        self / scale
    }
}

impl Coordinate for f64 {
    const ZERO: Self = 0.0;

    fn to_f64(self) -> f64 {
        self
    }

    fn saturating_add(self, other: Self) -> Self {
        self + other
    }

    fn saturating_sub(self, other: Self) -> Self {
        self - other
    }

    fn upscale(self, scale: Self) -> Self {
        self * scale
    }

    fn downscale(self, scale: Self) -> Self {
        self / scale
    }
}

fn whole(value: f64) -> i32 {
    value as i32
}

/// How much bigger one space is than another, across and down.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Scale<N: Coordinate> {
    pub x: N,
    pub y: N,
}

impl<N: Coordinate> Scale<N> {
    pub fn to_f64(self) -> Scale<f64> {
        Scale {
            x: self.x.to_f64(),
            y: self.y.to_f64(),
        }
    }
}

impl<N: Coordinate> From<N> for Scale<N> {
    fn from(scale: N) -> Self {
        Self { x: scale, y: scale }
    }
}

impl<N: Coordinate> From<(N, N)> for Scale<N> {
    fn from((x, y): (N, N)) -> Self {
        Self { x, y }
    }
}

impl<N: Coordinate, T: Into<Scale<N>>> Mul<T> for Scale<N> {
    type Output = Self;

    fn mul(self, other: T) -> Self {
        let other = other.into();
        Self {
            x: self.x.upscale(other.x),
            y: self.y.upscale(other.y),
        }
    }
}

pub struct Point<N, Kind> {
    pub x: N,
    pub y: N,
    kind: PhantomData<Kind>,
}

pub struct Size<N, Kind> {
    pub w: N,
    pub h: N,
    kind: PhantomData<Kind>,
}

pub struct Rectangle<N, Kind> {
    pub loc: Point<N, Kind>,
    pub size: Size<N, Kind>,
}

/// What a client draws around its window's content, as its shadows.
pub struct FrameExtents<N, Kind> {
    pub left: N,
    pub right: N,
    pub top: N,
    pub bottom: N,
    kind: PhantomData<Kind>,
}

impl<N, Kind> Point<N, Kind> {
    pub const fn new(x: N, y: N) -> Self {
        Self {
            x,
            y,
            kind: PhantomData,
        }
    }
}

impl<N: Coordinate, Kind> Point<N, Kind> {
    /// The size from the origin to it, which is in its positive quarter.
    pub fn to_size(self) -> Size<N, Kind> {
        Size::new(self.x, self.y)
    }

    pub fn to_f64(self) -> Point<f64, Kind> {
        Point::new(self.x.to_f64(), self.y.to_f64())
    }

    #[must_use]
    pub fn upscale(self, scale: impl Into<Scale<N>>) -> Self {
        let scale = scale.into();
        Self::new(self.x.upscale(scale.x), self.y.upscale(scale.y))
    }

    #[must_use]
    pub fn downscale(self, scale: impl Into<Scale<N>>) -> Self {
        let scale = scale.into();
        Self::new(self.x.downscale(scale.x), self.y.downscale(scale.y))
    }
}

impl<Kind> Point<f64, Kind> {
    pub fn to_i32_round(self) -> Point<i32, Kind> {
        Point::new(whole(self.x.round()), whole(self.y.round()))
    }

    pub fn to_i32_floor(self) -> Point<i32, Kind> {
        Point::new(whole(self.x.floor()), whole(self.y.floor()))
    }

    pub fn to_i32_ceil(self) -> Point<i32, Kind> {
        Point::new(whole(self.x.ceil()), whole(self.y.ceil()))
    }
}

impl<N: Coordinate> Point<N, Logical> {
    pub fn to_physical(self, scale: impl Into<Scale<N>>) -> Point<N, Physical> {
        let scale = scale.into();
        Point::new(self.x.upscale(scale.x), self.y.upscale(scale.y))
    }

    pub fn to_physical_precise_round<S: Coordinate>(
        self,
        scale: impl Into<Scale<S>>,
    ) -> Point<i32, Physical> {
        self.to_f64()
            .to_physical(scale.into().to_f64())
            .to_i32_round()
    }

    /// In a buffer shown on a surface of `area` with `transform`.
    pub fn to_buffer(
        self,
        scale: impl Into<Scale<N>>,
        transform: Transform,
        area: &Size<N, Logical>,
    ) -> Point<N, Buffer> {
        let point = transform.transform_point_in(self, area);
        let scale = scale.into();
        Point::new(point.x.upscale(scale.x), point.y.upscale(scale.y))
    }
}

impl<N: Coordinate> Point<N, Physical> {
    pub fn to_logical(self, scale: impl Into<Scale<N>>) -> Point<N, Logical> {
        let scale = scale.into();
        Point::new(self.x.downscale(scale.x), self.y.downscale(scale.y))
    }
}

impl<N: Coordinate> Point<N, Buffer> {
    /// On a surface of the buffer's `area` shown with `transform`.
    pub fn to_logical(
        self,
        scale: impl Into<Scale<N>>,
        transform: Transform,
        area: &Size<N, Buffer>,
    ) -> Point<N, Logical> {
        let point = transform.invert().transform_point_in(self, area);
        let scale = scale.into();
        Point::new(point.x.downscale(scale.x), point.y.downscale(scale.y))
    }
}

impl<N: Coordinate, Kind> Size<N, Kind> {
    pub fn new(w: N, h: N) -> Self {
        debug_assert!(
            w.non_negative() && h.non_negative(),
            "a negative size: {w:?}x{h:?}"
        );
        Self {
            w,
            h,
            kind: PhantomData,
        }
    }

    pub fn to_point(self) -> Point<N, Kind> {
        Point::new(self.w, self.h)
    }

    pub fn to_f64(self) -> Size<f64, Kind> {
        Size::new(self.w.to_f64(), self.h.to_f64())
    }

    #[must_use]
    pub fn upscale(self, scale: impl Into<Scale<N>>) -> Self {
        let scale = scale.into();
        Self::new(self.w.upscale(scale.x), self.h.upscale(scale.y))
    }

    #[must_use]
    pub fn downscale(self, scale: impl Into<Scale<N>>) -> Self {
        let scale = scale.into();
        Self::new(self.w.downscale(scale.x), self.h.downscale(scale.y))
    }

    #[must_use]
    pub fn clamp(self, min: impl Into<Self>, max: impl Into<Self>) -> Self {
        let (min, max) = (min.into(), max.into());
        Self::new(self.w.max(min.w).min(max.w), self.h.max(min.h).min(max.h))
    }

    /// Whether it covers nothing, either way.
    pub fn is_empty(&self) -> bool {
        self.w == N::ZERO || self.h == N::ZERO
    }
}

impl<Kind> Size<f64, Kind> {
    pub fn to_i32_round(self) -> Size<i32, Kind> {
        Size::new(whole(self.w.round()), whole(self.h.round()))
    }

    pub fn to_i32_floor(self) -> Size<i32, Kind> {
        Size::new(whole(self.w.floor()), whole(self.h.floor()))
    }

    pub fn to_i32_ceil(self) -> Size<i32, Kind> {
        Size::new(whole(self.w.ceil()), whole(self.h.ceil()))
    }
}

impl<N: Coordinate> Size<N, Logical> {
    pub fn to_physical(self, scale: impl Into<Scale<N>>) -> Size<N, Physical> {
        let scale = scale.into();
        Size::new(self.w.upscale(scale.x), self.h.upscale(scale.y))
    }

    pub fn to_physical_precise_round<S: Coordinate>(
        self,
        scale: impl Into<Scale<S>>,
    ) -> Size<i32, Physical> {
        self.to_f64()
            .to_physical(scale.into().to_f64())
            .to_i32_round()
    }

    /// The size of a buffer shown at it with `transform`.
    pub fn to_buffer(self, scale: impl Into<Scale<N>>, transform: Transform) -> Size<N, Buffer> {
        let scale = scale.into();
        transform.transform_size(Size::new(self.w.upscale(scale.x), self.h.upscale(scale.y)))
    }
}

impl<N: Coordinate> Size<N, Physical> {
    pub fn to_logical(self, scale: impl Into<Scale<N>>) -> Size<N, Logical> {
        let scale = scale.into();
        Size::new(self.w.downscale(scale.x), self.h.downscale(scale.y))
    }
}

impl<N: Coordinate> Size<N, Buffer> {
    /// The size a buffer of it shows at with `transform`.
    pub fn to_logical(self, scale: impl Into<Scale<N>>, transform: Transform) -> Size<N, Logical> {
        let scale = scale.into();
        transform.invert().transform_size(Size::new(
            self.w.downscale(scale.x),
            self.h.downscale(scale.y),
        ))
    }
}

impl<N: Coordinate, Kind> Rectangle<N, Kind> {
    pub fn new(loc: Point<N, Kind>, size: Size<N, Kind>) -> Self {
        Self { loc, size }
    }

    pub fn from_size(size: Size<N, Kind>) -> Self {
        Self::new(Point::new(N::ZERO, N::ZERO), size)
    }

    pub fn zero() -> Self {
        Self::from_size(Size::new(N::ZERO, N::ZERO))
    }

    /// From its top left corner to its bottom right one.
    pub fn from_extremities(
        top_left: impl Into<Point<N, Kind>>,
        bottom_right: impl Into<Point<N, Kind>>,
    ) -> Self {
        let top_left = top_left.into();
        Self::new(top_left, (bottom_right.into() - top_left).to_size())
    }

    fn end(self) -> Point<N, Kind> {
        self.loc + self.size
    }

    pub fn to_f64(self) -> Rectangle<f64, Kind> {
        Rectangle::new(self.loc.to_f64(), self.size.to_f64())
    }

    #[must_use]
    pub fn upscale(self, scale: impl Into<Scale<N>>) -> Self {
        let scale = scale.into();
        Self::new(self.loc.upscale(scale), self.size.upscale(scale))
    }

    #[must_use]
    pub fn downscale(self, scale: impl Into<Scale<N>>) -> Self {
        let scale = scale.into();
        Self::new(self.loc.downscale(scale), self.size.downscale(scale))
    }

    pub fn is_empty(&self) -> bool {
        self.size.is_empty()
    }

    /// Whether `point` is in it; its bottom and right edges are not.
    pub fn contains(self, point: impl Into<Point<N, Kind>>) -> bool {
        let (point, end) = (point.into(), self.end());
        point.x >= self.loc.x && point.x < end.x && point.y >= self.loc.y && point.y < end.y
    }

    pub fn contains_rect(self, rect: impl Into<Self>) -> bool {
        let rect = rect.into();
        let (end, inner) = (self.end(), rect.end());
        rect.loc.x >= self.loc.x && rect.loc.y >= self.loc.y && inner.x <= end.x && inner.y <= end.y
    }

    /// Whether they share some area; edges touching are not enough.
    pub fn overlaps(self, other: impl Into<Self>) -> bool {
        let other = other.into();
        let (end, other_end) = (self.end(), other.end());
        self.loc.x < other_end.x
            && other.loc.x < end.x
            && self.loc.y < other_end.y
            && other.loc.y < end.y
    }

    pub fn intersection(self, other: impl Into<Self>) -> Option<Self> {
        let other = other.into();
        if !self.overlaps(other) {
            return None;
        }
        let (end, other_end) = (self.end(), other.end());
        Some(Self::from_extremities(
            (self.loc.x.max(other.loc.x), self.loc.y.max(other.loc.y)),
            (end.x.min(other_end.x), end.y.min(other_end.y)),
        ))
    }

    /// The smallest rectangle covering both.
    #[must_use]
    pub fn merge(self, other: Self) -> Self {
        let (end, other_end) = (self.end(), other.end());
        Self::from_extremities(
            (self.loc.x.min(other.loc.x), self.loc.y.min(other.loc.y)),
            (end.x.max(other_end.x), end.y.max(other_end.y)),
        )
    }

    /// Removes every area covered by `others` from `left`, reusing `next`
    /// only when an item in `others` actually overlaps `left`.
    pub(crate) fn subtract_rects_into(
        left: &mut Vec<Self>,
        next: &mut Vec<Self>,
        others: impl IntoIterator<Item = Self>,
    ) {
        for other in others {
            if left.is_empty() {
                break;
            }
            if other.is_empty() || !left.iter().any(|rect| rect.overlaps(other)) {
                continue;
            }
            next.clear();
            next.reserve(left.len());
            for &rect in left.iter() {
                match rect.intersection(other) {
                    None => next.push(rect),
                    Some(cut) => next.extend(rect.around(cut)),
                }
            }
            std::mem::swap(left, next);
        }
    }

    /// What of `rects` none of `others` covers, as rectangles that do not
    /// overlap one another unless `rects` did.
    pub fn subtract_rects_many(
        rects: impl IntoIterator<Item = Self>,
        others: impl IntoIterator<Item = Self>,
    ) -> Vec<Self> {
        let mut left: Vec<Self> = rects.into_iter().collect();
        let mut next = Vec::new();
        Self::subtract_rects_into(&mut left, &mut next, others);
        left
    }

    fn around(self, cut: Self) -> impl Iterator<Item = Self> {
        let (end, cut_end) = (self.end(), cut.end());
        [
            Self::from_extremities(self.loc, (end.x, cut.loc.y)),
            Self::from_extremities((self.loc.x, cut.loc.y), (cut.loc.x, cut_end.y)),
            Self::from_extremities((cut_end.x, cut.loc.y), (end.x, cut_end.y)),
            Self::from_extremities((self.loc.x, cut_end.y), end),
        ]
        .into_iter()
        .filter(|piece| !piece.is_empty())
    }
}

impl<Kind> Rectangle<f64, Kind> {
    /// Its corner and size each rounded.
    pub fn to_i32_round(self) -> Rectangle<i32, Kind> {
        Rectangle::new(self.loc.to_i32_round(), self.size.to_i32_round())
    }

    /// The whole pixels that cover all of it.
    pub fn to_i32_up(self) -> Rectangle<i32, Kind> {
        Rectangle::from_extremities(self.loc.to_i32_floor(), self.end().to_i32_ceil())
    }
}

impl<N: Coordinate> Rectangle<N, Logical> {
    pub fn to_physical(self, scale: impl Into<Scale<N>>) -> Rectangle<N, Physical> {
        let scale = scale.into();
        Rectangle::new(self.loc.to_physical(scale), self.size.to_physical(scale))
    }

    pub fn to_physical_precise_round<S: Coordinate>(
        self,
        scale: impl Into<Scale<S>>,
    ) -> Rectangle<i32, Physical> {
        self.to_f64()
            .to_physical(scale.into().to_f64())
            .to_i32_round()
    }

    /// Where in a buffer shown on a surface of `area` with `transform`.
    pub fn to_buffer(
        self,
        scale: impl Into<Scale<N>>,
        transform: Transform,
        area: &Size<N, Logical>,
    ) -> Rectangle<N, Buffer> {
        let rect = transform.transform_rect_in(self, area);
        let scale = scale.into();
        Rectangle::new(
            Point::new(rect.loc.x.upscale(scale.x), rect.loc.y.upscale(scale.y)),
            Size::new(rect.size.w.upscale(scale.x), rect.size.h.upscale(scale.y)),
        )
    }
}

impl<N: Coordinate> Rectangle<N, Physical> {
    pub fn to_logical(self, scale: impl Into<Scale<N>>) -> Rectangle<N, Logical> {
        let scale = scale.into();
        Rectangle::new(self.loc.to_logical(scale), self.size.to_logical(scale))
    }
}

impl<N: Coordinate> Rectangle<N, Buffer> {
    /// Where on a surface of the buffer's `area` shown with `transform`.
    pub fn to_logical(
        self,
        scale: impl Into<Scale<N>>,
        transform: Transform,
        area: &Size<N, Buffer>,
    ) -> Rectangle<N, Logical> {
        let rect = transform.invert().transform_rect_in(self, area);
        let scale = scale.into();
        Rectangle::new(
            Point::new(rect.loc.x.downscale(scale.x), rect.loc.y.downscale(scale.y)),
            Size::new(
                rect.size.w.downscale(scale.x),
                rect.size.h.downscale(scale.y),
            ),
        )
    }
}

impl<N, Kind> FrameExtents<N, Kind> {
    pub const fn new(left: N, right: N, top: N, bottom: N) -> Self {
        Self {
            left,
            right,
            top,
            bottom,
            kind: PhantomData,
        }
    }
}

impl<N: Coordinate, Kind> Sub<FrameExtents<N, Kind>> for Rectangle<N, Kind> {
    type Output = Self;

    fn sub(self, frame: FrameExtents<N, Kind>) -> Self {
        let w = self
            .size
            .w
            .saturating_sub(frame.left)
            .saturating_sub(frame.right);
        let h = self
            .size
            .h
            .saturating_sub(frame.top)
            .saturating_sub(frame.bottom);
        let loc = Point::new(
            self.loc.x.saturating_add(frame.left),
            self.loc.y.saturating_add(frame.top),
        );
        Self::new(loc, Size::new(w.max(N::ZERO), h.max(N::ZERO)))
    }
}

impl<N: Coordinate, Kind> From<(N, N)> for Point<N, Kind> {
    fn from((x, y): (N, N)) -> Self {
        Self::new(x, y)
    }
}

impl<N, Kind> From<Point<N, Kind>> for (N, N) {
    fn from(point: Point<N, Kind>) -> Self {
        (point.x, point.y)
    }
}

impl<N: Coordinate, Kind> From<(N, N)> for Size<N, Kind> {
    fn from((w, h): (N, N)) -> Self {
        Self::new(w, h)
    }
}

impl<N, Kind> From<Size<N, Kind>> for (N, N) {
    fn from(size: Size<N, Kind>) -> Self {
        (size.w, size.h)
    }
}

impl<N: Coordinate, Kind> Add for Point<N, Kind> {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self::new(
            self.x.saturating_add(other.x),
            self.y.saturating_add(other.y),
        )
    }
}

impl<N: Coordinate, Kind> Sub for Point<N, Kind> {
    type Output = Self;

    fn sub(self, other: Self) -> Self {
        Self::new(
            self.x.saturating_sub(other.x),
            self.y.saturating_sub(other.y),
        )
    }
}

impl<N: Coordinate, Kind> AddAssign for Point<N, Kind> {
    fn add_assign(&mut self, other: Self) {
        *self = *self + other;
    }
}

impl<N: Coordinate, Kind> SubAssign for Point<N, Kind> {
    fn sub_assign(&mut self, other: Self) {
        *self = *self - other;
    }
}

impl<N: Coordinate, Kind> Add<Size<N, Kind>> for Point<N, Kind> {
    type Output = Self;

    fn add(self, size: Size<N, Kind>) -> Self {
        self + size.to_point()
    }
}

impl<N: Coordinate, Kind> Sub<Size<N, Kind>> for Point<N, Kind> {
    type Output = Self;

    fn sub(self, size: Size<N, Kind>) -> Self {
        self - size.to_point()
    }
}

impl<N: Coordinate, Kind> Add for Size<N, Kind> {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self::new(
            self.w.saturating_add(other.w),
            self.h.saturating_add(other.h),
        )
    }
}

impl<N: Coordinate, Kind> Sub for Size<N, Kind> {
    type Output = Self;

    fn sub(self, other: Self) -> Self {
        Self::new(
            self.w.saturating_sub(other.w).max(N::ZERO),
            self.h.saturating_sub(other.h).max(N::ZERO),
        )
    }
}

impl<N: Coordinate, Kind> AddAssign for Size<N, Kind> {
    fn add_assign(&mut self, other: Self) {
        *self = *self + other;
    }
}

impl<N: Coordinate, Kind> SubAssign for Size<N, Kind> {
    fn sub_assign(&mut self, other: Self) {
        *self = *self - other;
    }
}

impl<N: Coordinate + Mul<Output = N>, Kind> Mul<N> for Size<N, Kind> {
    type Output = Self;

    fn mul(self, factor: N) -> Self {
        Self::new(self.w * factor, self.h * factor)
    }
}

impl<N: Coordinate + Div<Output = N>, Kind> Div<N> for Size<N, Kind> {
    type Output = Self;

    fn div(self, divisor: N) -> Self {
        Self::new(self.w / divisor, self.h / divisor)
    }
}

impl<N: Coordinate + Div<Output = N>, Kind, Other> Div<Size<N, Other>> for Size<N, Kind> {
    type Output = Scale<N>;

    fn div(self, other: Size<N, Other>) -> Scale<N> {
        Scale {
            x: self.w / other.w,
            y: self.h / other.h,
        }
    }
}

impl<N: Copy, Kind> Clone for Point<N, Kind> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<N: Copy, Kind> Copy for Point<N, Kind> {}

impl<N: Copy, Kind> Clone for Size<N, Kind> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<N: Copy, Kind> Copy for Size<N, Kind> {}

impl<N: Copy, Kind> Clone for Rectangle<N, Kind> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<N: Copy, Kind> Copy for Rectangle<N, Kind> {}

impl<N: Copy, Kind> Clone for FrameExtents<N, Kind> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<N: Copy, Kind> Copy for FrameExtents<N, Kind> {}

impl<N: PartialEq, Kind> PartialEq for Point<N, Kind> {
    fn eq(&self, other: &Self) -> bool {
        self.x == other.x && self.y == other.y
    }
}

impl<N: Eq, Kind> Eq for Point<N, Kind> {}

impl<N: PartialEq, Kind> PartialEq for Size<N, Kind> {
    fn eq(&self, other: &Self) -> bool {
        self.w == other.w && self.h == other.h
    }
}

impl<N: Eq, Kind> Eq for Size<N, Kind> {}

impl<N: PartialEq, Kind> PartialEq for Rectangle<N, Kind> {
    fn eq(&self, other: &Self) -> bool {
        self.loc == other.loc && self.size == other.size
    }
}

impl<N: Eq, Kind> Eq for Rectangle<N, Kind> {}

impl<N: PartialEq, Kind> PartialEq for FrameExtents<N, Kind> {
    fn eq(&self, other: &Self) -> bool {
        (&self.left, &self.right, &self.top, &self.bottom)
            == (&other.left, &other.right, &other.top, &other.bottom)
    }
}

impl<N: Default, Kind> Default for Point<N, Kind> {
    fn default() -> Self {
        Self::new(N::default(), N::default())
    }
}

impl<N: Default, Kind> Default for Size<N, Kind> {
    fn default() -> Self {
        Self {
            w: N::default(),
            h: N::default(),
            kind: PhantomData,
        }
    }
}

impl<N: Default, Kind> Default for Rectangle<N, Kind> {
    fn default() -> Self {
        Self {
            loc: Point::default(),
            size: Size::default(),
        }
    }
}

impl<N: Default, Kind> Default for FrameExtents<N, Kind> {
    fn default() -> Self {
        Self::new(N::default(), N::default(), N::default(), N::default())
    }
}

fn space<Kind>() -> &'static str {
    let name = std::any::type_name::<Kind>();
    name.rsplit("::").next().unwrap_or(name)
}

impl<N: fmt::Debug, Kind> fmt::Debug for Point<N, Kind> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "Point<{}>({:?}, {:?})",
            space::<Kind>(),
            self.x,
            self.y
        )
    }
}

impl<N: fmt::Debug, Kind> fmt::Debug for Size<N, Kind> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "Size<{}>({:?}x{:?})",
            space::<Kind>(),
            self.w,
            self.h
        )
    }
}

impl<N: fmt::Debug, Kind> fmt::Debug for Rectangle<N, Kind> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "Rectangle<{}>({:?}, {:?} {:?}x{:?})",
            space::<Kind>(),
            self.loc.x,
            self.loc.y,
            self.size.w,
            self.size.h
        )
    }
}

impl<N: fmt::Debug, Kind> fmt::Debug for FrameExtents<N, Kind> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("FrameExtents")
            .field("left", &self.left)
            .field("right", &self.right)
            .field("top", &self.top)
            .field("bottom", &self.bottom)
            .finish()
    }
}

/// How content is turned to be shown: a turn counterclockwise, after a
/// flip around the vertical axis for the flipped ones, as `wl_output` has it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Transform {
    #[default]
    Normal,
    _90,
    _180,
    _270,
    Flipped,
    Flipped90,
    Flipped180,
    Flipped270,
}

impl Transform {
    pub const ALL: [Self; 8] = [
        Self::Normal,
        Self::_90,
        Self::_180,
        Self::_270,
        Self::Flipped,
        Self::Flipped90,
        Self::Flipped180,
        Self::Flipped270,
    ];

    pub fn flipped(self) -> bool {
        matches!(
            self,
            Self::Flipped | Self::Flipped90 | Self::Flipped180 | Self::Flipped270
        )
    }

    pub fn degrees(self) -> u32 {
        match self {
            Self::Normal | Self::Flipped => 0,
            Self::_90 | Self::Flipped90 => 90,
            Self::_180 | Self::Flipped180 => 180,
            Self::_270 | Self::Flipped270 => 270,
        }
    }

    fn of(flipped: bool, degrees: u32) -> Self {
        Self::ALL[usize::from(flipped) * 4 + (degrees % 360 / 90) as usize]
    }

    /// The transform that undoes it: a flip is its own undoing, and a turn
    /// is undone by the opposite one.
    #[must_use]
    pub fn invert(self) -> Self {
        if self.flipped() {
            self
        } else {
            Self::of(false, 360 - self.degrees())
        }
    }

    fn sideways(self) -> bool {
        self.degrees() % 180 == 90
    }

    pub fn transform_size<N: Coordinate, Kind>(self, size: Size<N, Kind>) -> Size<N, Kind> {
        if self.sideways() {
            Size::new(size.h, size.w)
        } else {
            size
        }
    }

    /// `point` in content of `area`, in that content transformed.
    pub fn transform_point_in<N: Coordinate, Kind>(
        self,
        point: Point<N, Kind>,
        area: &Size<N, Kind>,
    ) -> Point<N, Kind> {
        let (x, y) = (point.x, point.y);
        let (from_right, from_bottom) = (area.w - x, area.h - y);
        let (x, y) = match self {
            Self::Normal => (x, y),
            Self::_90 => (from_bottom, x),
            Self::_180 => (from_right, from_bottom),
            Self::_270 => (y, from_right),
            Self::Flipped => (from_right, y),
            Self::Flipped90 => (y, x),
            Self::Flipped180 => (x, from_bottom),
            Self::Flipped270 => (from_bottom, from_right),
        };
        Point::new(x, y)
    }

    /// `rect` in content of `area`, in that content transformed.
    pub fn transform_rect_in<N: Coordinate, Kind>(
        self,
        rect: Rectangle<N, Kind>,
        area: &Size<N, Kind>,
    ) -> Rectangle<N, Kind> {
        let corners = [rect.loc, rect.loc + rect.size].map(|at| self.transform_point_in(at, area));
        let top_left = Point::new(
            corners[0].x.min(corners[1].x),
            corners[0].y.min(corners[1].y),
        );
        Rectangle::new(top_left, self.transform_size(rect.size))
    }
}

impl Transform {
    /// Its number in `wl_output`'s transform enum, which buffer transforms
    /// use too.
    pub const fn wire(self) -> u32 {
        match self {
            Self::Normal => 0,
            Self::_90 => 1,
            Self::_180 => 2,
            Self::_270 => 3,
            Self::Flipped => 4,
            Self::Flipped90 => 5,
            Self::Flipped180 => 6,
            Self::Flipped270 => 7,
        }
    }

    /// The transform numbered `wire` in `wl_output`'s enum, normal for a
    /// number it does not have.
    pub const fn of_wire(wire: u32) -> Self {
        match wire {
            1 => Self::_90,
            2 => Self::_180,
            3 => Self::_270,
            4 => Self::Flipped,
            5 => Self::Flipped90,
            6 => Self::Flipped180,
            7 => Self::Flipped270,
            _ => Self::Normal,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Rect = Rectangle<i32, Logical>;

    fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rectangle::new(Point::new(x, y), Size::new(w, h))
    }

    fn pixels(rects: &[Rect]) -> Vec<(i32, i32)> {
        let mut pixels: Vec<_> = rects
            .iter()
            .flat_map(|rect| {
                let end = rect.end();
                (rect.loc.y..end.y).flat_map(move |y| (rect.loc.x..end.x).map(move |x| (x, y)))
            })
            .collect();
        pixels.sort_unstable();
        pixels
    }

    #[test]
    fn integer_arithmetic_saturates_and_sizes_stay_whole() {
        let edge = Point::<i32, Logical>::new(i32::MAX, i32::MIN);
        assert_eq!(edge + Point::new(1, 0), edge);
        assert_eq!(edge - Point::new(0, 1), edge);
        assert_eq!(edge + Size::new(1, 0), edge);
        assert_eq!(
            Size::<i32, Logical>::new(3, 3) - Size::new(5, 1),
            Size::new(0, 2)
        );
        assert_eq!(
            Size::<i32, Logical>::new(i32::MAX, 1) + Size::new(1, 1),
            Size::new(i32::MAX, 2)
        );
        assert_eq!(
            Point::<i32, Logical>::new(5, 5) - Size::new(2, 3),
            Point::new(3, 2)
        );
        let mut point = Point::<i32, Logical>::new(1, 1);
        point += Point::new(2, 2);
        point -= Point::new(1, 0);
        assert_eq!(point, Point::new(2, 3));
    }

    #[test]
    #[should_panic = "a negative size"]
    fn a_negative_size_is_a_bug() {
        let _ = Size::<i32, Logical>::new(-1, 0);
    }

    #[test]
    fn fractions_become_whole_pixels() {
        let point = Point::<f64, Logical>::new(2.5, -2.5);
        assert_eq!(point.to_i32_round(), Point::new(3, -3));
        assert_eq!(point.to_i32_floor(), Point::new(2, -3));
        assert_eq!(point.to_i32_ceil(), Point::new(3, -2));
        assert_eq!(
            Point::<f64, Logical>::new(1e20, f64::NAN).to_i32_round(),
            Point::new(i32::MAX, 0)
        );
        let size = Size::<f64, Logical>::new(1.5, 2.4);
        assert_eq!(size.to_i32_round(), Size::new(2, 2));
        assert_eq!(size.to_i32_floor(), Size::new(1, 2));
        assert_eq!(size.to_i32_ceil(), Size::new(2, 3));
        let fraction = Rectangle::<f64, Logical>::new(Point::new(0.2, 0.6), Size::new(1.0, 1.0));
        assert_eq!(fraction.to_i32_up(), rect(0, 0, 2, 2));
        assert_eq!(fraction.to_i32_round(), rect(0, 1, 1, 1));
    }

    #[test]
    fn scales_take_coordinates_between_spaces() {
        let logical = rect(1, 2, 3, 4);
        let physical = logical.to_physical(2);
        assert_eq!(
            (
                physical.loc.x,
                physical.loc.y,
                physical.size.w,
                physical.size.h
            ),
            (2, 4, 6, 8)
        );
        assert_eq!(physical.to_logical(2), logical);
        let precise = logical.to_physical_precise_round(1.5);
        assert_eq!(
            (precise.loc.x, precise.loc.y, precise.size.w, precise.size.h),
            (2, 3, 5, 6)
        );
        assert_eq!(
            logical.loc.to_physical_precise_round(1.25),
            Point::new(1, 3)
        );
        assert_eq!(
            logical.size.to_physical_precise_round(1.25),
            Size::new(4, 5)
        );
        assert_eq!(logical.upscale((2, 3)).downscale((2, 3)), logical);
        assert_eq!(Size::<i32, Logical>::new(4, 6) * 2, Size::new(8, 12));
        assert_eq!(Size::<i32, Logical>::new(4, 6) / 2, Size::new(2, 3));
        let ratio = Size::<f64, Physical>::new(4.0, 6.0) / Size::<f64, Logical>::new(2.0, 2.0);
        assert_eq!(ratio, Scale { x: 2.0, y: 3.0 });
        assert_eq!(Scale::from(2.0) * (1.5, 2.0), Scale { x: 3.0, y: 4.0 });
        assert_eq!(Scale::from(2).to_f64(), Scale::from(2.0));
        assert_eq!(
            Size::<i32, Logical>::new(5, 50).clamp((10, 10), (20, 20)),
            Size::new(10, 20)
        );
    }

    #[test]
    fn rectangles_cover_their_inside_but_not_their_far_edges() {
        let window = rect(10, 10, 20, 10);
        assert!(window.contains((10, 10)) && window.contains((29, 19)));
        assert!(!window.contains((30, 10)) && !window.contains((10, 20)));
        assert!(window.contains_rect(window) && window.contains_rect(rect(15, 12, 5, 8)));
        assert!(!window.contains_rect(rect(15, 12, 5, 9)));
        assert!(window.overlaps(rect(29, 19, 5, 5)));
        assert!(!window.overlaps(rect(30, 10, 5, 5)) && !window.overlaps(rect(0, 20, 50, 5)));
        assert!(!window.overlaps(rect(0, 10, 10, 5)) && !window.overlaps(rect(10, 0, 5, 10)));
        assert_eq!(
            window.intersection(rect(25, 0, 10, 15)),
            Some(rect(25, 10, 5, 5))
        );
        assert_eq!(window.intersection(rect(30, 10, 5, 5)), None);
        assert_eq!(window.merge(rect(0, 25, 5, 5)), rect(0, 10, 30, 20));
        assert_eq!(
            Rectangle::from_extremities((1, 2), (4, 6)),
            rect(1, 2, 3, 4)
        );
        assert_eq!(Rect::zero(), rect(0, 0, 0, 0));
        assert!(Rect::zero().is_empty() && rect(0, 0, 3, 0).is_empty() && !window.is_empty());
        assert_eq!(Rect::from_size(Size::new(3, 4)), rect(0, 0, 3, 4));
    }

    #[test]
    fn what_is_left_after_subtracting_is_exact_and_without_overlap() {
        let base = rect(2, 2, 6, 5);
        let cuts = [
            rect(0, 0, 1, 1),
            rect(3, 3, 2, 2),
            rect(0, 0, 20, 20),
            rect(2, 2, 6, 5),
            rect(5, 0, 2, 20),
            rect(0, 4, 20, 1),
            rect(7, 6, 5, 5),
            rect(0, 0, 3, 3),
            rect(8, 2, 3, 3),
        ];
        for cut in cuts {
            let left = Rect::subtract_rects_many([base], [cut]);
            let mut expected = pixels(&[base]);
            expected.retain(|&(x, y)| !cut.contains((x, y)));
            assert_eq!(pixels(&left), expected, "{base:?} less {cut:?}");
            assert!(left.iter().all(|piece| !piece.is_empty()));
        }
        let left =
            Rect::subtract_rects_many([base, rect(20, 20, 2, 2)], [cuts[1], rect(0, 0, 22, 22)]);
        assert!(left.is_empty());
        let left = Rect::subtract_rects_many([base], [rect(3, 3, 2, 2), rect(5, 0, 2, 20)]);
        let mut expected = pixels(&[base]);
        expected.retain(|&(x, y)| !rect(3, 3, 2, 2).contains((x, y)) && !(5..7).contains(&x));
        assert_eq!(pixels(&left), expected);
    }

    #[test]
    fn a_frame_comes_off_a_rectangle_down_to_nothing() {
        let frame = FrameExtents::new(4, 6, 3, 7);
        assert_eq!(rect(10, 10, 100, 50) - frame, rect(14, 13, 90, 40));
        assert_eq!(rect(10, 10, 8, 8) - frame, rect(14, 13, 0, 0));
        assert_eq!(
            FrameExtents::<i32, Logical>::default(),
            FrameExtents::new(0, 0, 0, 0)
        );
    }

    #[test]
    fn a_flipped_transform_turns_then_flips() {
        let area = Size::<i32, Logical>::new(4, 3);
        let quarter = |point| Transform::_90.transform_point_in(point, &area);
        // The top left corner goes to the top right.
        assert_eq!(quarter(Point::new(0, 0)), Point::new(3, 0));
        let turns = [
            Transform::Normal,
            Transform::_90,
            Transform::_180,
            Transform::_270,
        ];
        let flips = [
            Transform::Flipped,
            Transform::Flipped90,
            Transform::Flipped180,
            Transform::Flipped270,
        ];
        for y in 0..=area.h {
            for x in 0..=area.w {
                let point = Point::new(x, y);
                let mut turned = (point, area);
                for (turn, flip) in turns.into_iter().zip(flips) {
                    assert_eq!(turn.transform_point_in(point, &area), turned.0, "{turn:?}");
                    let flipped = Transform::Flipped.transform_point_in(turned.0, &turned.1);
                    assert_eq!(flip.transform_point_in(point, &area), flipped, "{flip:?}");
                    let (at, size) = turned;
                    turned = (
                        Transform::_90.transform_point_in(at, &size),
                        Size::new(size.h, size.w),
                    );
                }
            }
        }
    }

    #[test]
    fn transforms_are_undone_by_their_inverse() {
        let area = Size::<i32, Logical>::new(4, 3);
        for transform in Transform::ALL {
            let turned = transform.transform_size(area);
            assert_eq!(turned == area, transform.degrees() % 180 == 0);
            assert_eq!(transform.invert().invert(), transform);
            for y in 0..=area.h {
                for x in 0..=area.w {
                    let point = Point::new(x, y);
                    let there = transform.transform_point_in(point, &area);
                    assert_eq!(
                        transform.invert().transform_point_in(there, &turned),
                        point,
                        "{transform:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_transformed_rectangle_covers_the_transformed_pixels() {
        let area = Size::<f64, Logical>::new(5.0, 3.0);
        let inside = Rectangle::<f64, Logical>::new(Point::new(1.0, 0.0), Size::new(3.0, 2.0));
        for transform in Transform::ALL {
            let turned = transform.transform_rect_in(inside, &area);
            for y in 0..3 {
                for x in 0..5 {
                    let center = Point::new(f64::from(x) + 0.5, f64::from(y) + 0.5);
                    let there = transform.transform_point_in(center, &area);
                    assert_eq!(
                        turned.contains(there),
                        inside.contains(center),
                        "{transform:?} at {x}, {y}"
                    );
                }
            }
        }
    }

    #[test]
    fn buffer_coordinates_go_there_and_back() {
        let area = Size::<i32, Logical>::new(40, 30);
        let place = rect(5, 6, 10, 8);
        for transform in Transform::ALL {
            let buffer_area = area.to_buffer(2, transform);
            let in_buffer = place.to_buffer(2, transform, &area);
            assert_eq!(in_buffer.to_logical(2, transform, &buffer_area), place);
            let point = place.loc.to_buffer(2, transform, &area);
            assert_eq!(point.to_logical(2, transform, &buffer_area), place.loc);
            assert_eq!(buffer_area.to_logical(2, transform), area);
        }
    }

    #[test]
    fn transforms_name_the_wire_ones() {
        for transform in Transform::ALL {
            assert_eq!(Transform::of_wire(transform.wire()), transform);
            assert_eq!(transform.flipped(), transform.wire() >= 4);
        }
        assert_eq!(Transform::Flipped270.degrees(), 270);
    }

    #[test]
    fn subtract_rects_into_skips_disjoint_and_touching_without_allocating() {
        let mut left = vec![rect(10, 10, 20, 20)];
        let ptr = left.as_ptr();
        let cap = left.capacity();
        let mut next = Vec::new();
        Rectangle::subtract_rects_into(
            &mut left,
            &mut next,
            [
                rect(0, 0, 10, 10),
                rect(30, 10, 10, 20),
                rect(10, 30, 20, 10),
                rect(50, 50, 10, 10),
                rect(15, 15, 0, 10),
            ],
        );
        assert_eq!(left, [rect(10, 10, 20, 20)]);
        assert_eq!(left.as_ptr(), ptr);
        assert_eq!(left.capacity(), cap);
        assert_eq!(next.capacity(), 0);
    }

    #[test]
    fn subtract_rects_many_handles_partial_full_and_multiple_overlaps() {
        let base = rect(0, 0, 40, 40);
        let partial = Rectangle::subtract_rects_many([base], [rect(10, 10, 20, 20)]);
        let partial_area: i32 = partial.iter().map(|r| r.size.w * r.size.h).sum();
        assert_eq!(partial_area, 40 * 40 - 20 * 20);
        assert!(partial.iter().all(|r| !r.overlaps(rect(10, 10, 20, 20))));

        let covered =
            Rectangle::subtract_rects_many([base], [rect(0, 0, 40, 40), rect(10, 10, 10, 10)]);
        assert!(covered.is_empty());

        let multi = Rectangle::subtract_rects_many(
            [base],
            [
                rect(0, 0, 20, 25),
                rect(15, 15, 25, 25),
                rect(100, 0, 10, 10),
            ],
        );
        for (idx, a) in multi.iter().enumerate() {
            for b in &multi[idx + 1..] {
                assert!(!a.overlaps(*b), "{a:?} and {b:?} overlap");
            }
            assert!(!a.overlaps(rect(0, 0, 20, 25)));
            assert!(!a.overlaps(rect(15, 15, 25, 25)));
        }
        let expected_area = 40 * 40 - 20 * 25 - 25 * 25 + 5 * 10;
        let multi_area: i32 = multi.iter().map(|r| r.size.w * r.size.h).sum();
        assert_eq!(multi_area, expected_area);
    }
}
