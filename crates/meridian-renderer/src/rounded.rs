//! Shapes with rounded corners: client surfaces cut to a window's corners,
//! textures, and rectangles of one color, all smooth at the edge.

use glam::{Mat3, Vec2};
use meridian_vulkan::Texture;

use super::OutputElement;
use crate::{
    color::Conversion,
    geometry::{Logical, Physical, Rectangle, Scale, Size},
    gpu::programs::{rounded_rect, rounded_texture, rounded_texture_converted},
    scene::{Draw, Element, Id, Image, Input, Sampled, opaque_within, sampling_matrix},
};

const CONTINUOUS: f64 = 1.4;

/// How far each corner is rounded.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Radii {
    pub top_left: f64,
    pub top_right: f64,
    pub bottom_right: f64,
    pub bottom_left: f64,
}

impl Radii {
    pub fn all(radius: f64) -> Self {
        Self {
            top_left: radius,
            top_right: radius,
            bottom_right: radius,
            bottom_left: radius,
        }
    }

    pub fn bottom(radius: f64) -> Self {
        Self {
            bottom_right: radius,
            bottom_left: radius,
            ..Self::default()
        }
    }

    #[must_use]
    pub fn scaled(self, scale: f64) -> Self {
        Self {
            top_left: self.top_left * scale,
            top_right: self.top_right * scale,
            bottom_right: self.bottom_right * scale,
            bottom_left: self.bottom_left * scale,
        }
    }

    pub fn is_square(&self) -> bool {
        self.largest() <= 0.0
    }

    pub fn largest(&self) -> f64 {
        self.top_left
            .max(self.top_right)
            .max(self.bottom_right)
            .max(self.bottom_left)
    }

    pub fn params(&self) -> [f32; 4] {
        [
            self.top_left as f32,
            self.top_right as f32,
            self.bottom_right as f32,
            self.bottom_left as f32,
        ]
    }

    pub(crate) fn from_params(radii: [f32; 4]) -> Self {
        Self {
            top_left: f64::from(radii[0]),
            top_right: f64::from(radii[1]),
            bottom_right: f64::from(radii[2]),
            bottom_left: f64::from(radii[3]),
        }
    }

    fn span(&self, shorter: f64, radius: f64, simple_corners: bool) -> f64 {
        let radius = radius.min(shorter);
        if radius <= 0.0 {
            return 0.0;
        }
        if simple_corners || radius >= shorter - 0.01 {
            return radius;
        }
        let largest = self.largest() * CONTINUOUS;
        radius * CONTINUOUS * (shorter / largest.max(1e-6)).min(1.0)
    }

    pub(super) fn corners(
        &self,
        shape: Rectangle<i32, Physical>,
        simple_corners: bool,
    ) -> Vec<Rectangle<i32, Physical>> {
        // The shader takes no corner past half the shape's shorter side.
        let most = f64::from(shape.size.w.min(shape.size.h)) / 2.0;
        let side = |radius: f64| self.span(most, radius, simple_corners).ceil() as i32;
        corner_squares(
            shape,
            [
                side(self.top_left),
                side(self.top_right),
                side(self.bottom_right),
                side(self.bottom_left),
            ],
        )
    }
}

fn corner_squares(
    shape: Rectangle<i32, Physical>,
    sides: [i32; 4],
) -> Vec<Rectangle<i32, Physical>> {
    let (x, y, w, h) = (shape.loc.x, shape.loc.y, shape.size.w, shape.size.h);
    let square = |side: i32, left: bool, top: bool| {
        (side > 0).then(|| {
            Rectangle::new(
                (
                    if left { x } else { x + w - side },
                    if top { y } else { y + h - side },
                )
                    .into(),
                (side, side).into(),
            )
        })
    };
    [
        square(sides[0], true, true),
        square(sides[1], false, true),
        square(sides[2], false, false),
        square(sides[3], true, false),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// A texture drawn over `dst`, cut to `shape`, rounded by `radii`, both in
/// output pixels, its colors converted as `conversion` says: as it is
/// when neither cuts nor converts it.
pub fn shaped(
    sampled: Sampled<Texture>,
    dst: Rectangle<i32, Physical>,
    shape: Option<(Rectangle<f64, Physical>, Radii)>,
    conversion: Option<Conversion>,
) -> Draw<Texture> {
    faded(sampled, dst, shape, [0.0; 4], conversion)
}

fn is_whole(shape: Rectangle<f64, Physical>) -> bool {
    shape.loc.x.fract() == 0.0
        && shape.loc.y.fract() == 0.0
        && shape.size.w.fract() == 0.0
        && shape.size.h.fract() == 0.0
}

fn shape_corners(
    shape: Rectangle<f64, Physical>,
    radii: Radii,
    in_place: bool,
    simple_corners: Option<bool>,
) -> Vec<Rectangle<i32, Physical>> {
    let whole = is_whole(shape);
    if in_place
        && whole
        && let Some(simple) = simple_corners
    {
        return radii.corners(shape.to_i32_round(), simple);
    }
    let (o_left, o_top) = (shape.loc.x.floor(), shape.loc.y.floor());
    let o_right = (shape.loc.x + shape.size.w).ceil();
    let o_bottom = (shape.loc.y + shape.size.h).ceil();
    let outer = Rectangle::new(
        (o_left as i32, o_top as i32).into(),
        ((o_right - o_left) as i32, (o_bottom - o_top) as i32).into(),
    );
    let pad = if in_place && whole { 0.0 } else { 1.0 };
    let most = shape.size.w.min(shape.size.h) / 2.0;
    let limit = outer.size.w.min(outer.size.h);
    let side = |radius: f64| {
        let span = match simple_corners {
            Some(simple) => radii.span(most, radius, simple),
            None => radii
                .span(most, radius, false)
                .max(radii.span(most, radius, true)),
        };
        if span > 0.0 {
            ((span + pad).ceil() as i32).min(limit)
        } else {
            0
        }
    };
    corner_squares(
        outer,
        [
            side(radii.top_left),
            side(radii.top_right),
            side(radii.bottom_right),
            side(radii.bottom_left),
        ],
    )
}

pub(crate) fn uncut_region(
    shape: Rectangle<f64, Physical>,
    radii: Radii,
    fade: [f32; 4],
) -> Vec<Rectangle<i32, Physical>> {
    let left = (shape.loc.x + f64::from(fade[0].max(0.0))).ceil();
    let right = (shape.loc.x + shape.size.w - f64::from(fade[1].max(0.0))).floor();
    let top = (shape.loc.y + f64::from(fade[2].max(0.0))).ceil();
    let bottom = (shape.loc.y + shape.size.h - f64::from(fade[3].max(0.0))).floor();
    if right <= left || bottom <= top {
        return Vec::new();
    }
    let inner = Rectangle::new(
        (left as i32, top as i32).into(),
        ((right - left) as i32, (bottom - top) as i32).into(),
    );
    if radii.is_square() {
        return vec![inner];
    }
    let corners = shape_corners(shape, radii, true, None);
    Rectangle::subtract_rects_many([inner], corners)
}

/// The same, what reaches past the left, right, top and bottom of `shape`
/// faded out over as many output pixels inside each as `fade` says.
pub fn faded(
    sampled: Sampled<Texture>,
    dst: Rectangle<i32, Physical>,
    shape: Option<(Rectangle<f64, Physical>, Radii)>,
    fade: [f32; 4],
    conversion: Option<Conversion>,
) -> Draw<Texture> {
    let fades = fade.iter().any(|&width| width > 0.0);
    let shape = shape.filter(|&(rect, radii)| {
        (fades || !radii.is_square())
            && !Rectangle::subtract_rects_many([dst], uncut_region(rect, radii, fade)).is_empty()
    });
    if shape.is_none() && conversion.is_none() {
        return Draw::Texture(sampled);
    }
    // A shape no point lies within cuts nothing.
    let (to_shape, shape_size, radii, fade) = match shape {
        Some((shape, radii)) => (
            to_shape(&sampled, dst, shape).to_cols_array_2d(),
            [shape.size.w as f32, shape.size.h as f32],
            radii.params(),
            fade,
        ),
        None => (
            Mat3::IDENTITY.to_cols_array_2d(),
            [-1.0, -1.0],
            [0.0; 4],
            [0.0; 4],
        ),
    };
    let input = Input::Texture(sampled);
    match conversion {
        Some(conversion) => Draw::effect(
            &rounded_texture_converted::SHADER,
            &rounded_texture_converted::Params {
                to_shape,
                shape_size,
                radii,
                fade,
                tf: conversion.transfer.0,
                tf_power: conversion.transfer.1,
                source_lum: conversion.source,
                output_lum: conversion.output,
                to_output: conversion.to_output(),
            },
            input,
        ),
        None => Draw::effect(
            &rounded_texture::SHADER,
            &rounded_texture::Params {
                to_shape,
                shape_size,
                radii,
                fade,
            },
            input,
        ),
    }
}

/// From a texture's coordinates, as it is drawn over `dst`, to the pixels
/// of `shape`: the inverse of the very matrix it is sampled with, so that a
/// texture turned, cropped or stored bottom first is cut where it shows.
fn to_shape<T: Image>(
    sampled: &Sampled<T>,
    dst: Rectangle<i32, Physical>,
    shape: Rectangle<f64, Physical>,
) -> Mat3 {
    let offset = Vec2::new(
        (f64::from(dst.loc.x) - shape.loc.x) as f32,
        (f64::from(dst.loc.y) - shape.loc.y) as f32,
    );
    Mat3::from_translation(offset) * sampling_matrix(sampled, dst.size).inverse()
}

/// A client surface's element cut to a rounded `shape`, in output pixels,
/// its colors converted as `conversion` says: what the corners cut away is
/// not opaque. Unless it is drawn `in_place`, where its client put it, the
/// shape need not lie on whole pixels, and the corners take in every pixel
/// they may reach into.
pub fn rounded_surface(
    mut element: OutputElement,
    shape: Rectangle<f64, Physical>,
    radii: Radii,
    in_place: bool,
    simple_corners: bool,
    conversion: Option<Conversion>,
) -> OutputElement {
    let whole = is_whole(shape);
    if !radii.is_square() {
        let corners = shape_corners(shape, radii, in_place, Some(simple_corners));
        element.opaque =
            Rectangle::subtract_rects_many(std::mem::take(&mut element.opaque), corners);
    }
    // A pixel the shape's fractional edge only partly covers stays blended
    // even when drawn in place (e.g. fractional output or thumbnail scales).
    if !in_place || !whole {
        let inside = opaque_within(shape, (0.0, 0.0));
        element.opaque = std::mem::take(&mut element.opaque)
            .into_iter()
            .filter_map(|rect| rect.intersection(inside?))
            .collect();
    }
    if let Draw::Texture(sampled) = element.draw {
        element.draw = shaped(sampled, element.geometry, Some((shape, radii)), conversion);
    }
    element
}

/// A rectangle of one color, with rounded corners.
#[derive(Debug, Clone)]
pub struct RoundedRect {
    id: Id,
    area: Rectangle<f64, Logical>,
    color: [f32; 4],
    bottom: Option<[f32; 4]>,
    angle: f64,
    radii: Radii,
    alpha: f32,
    hollow: Option<[f64; 4]>,
}

impl RoundedRect {
    pub fn recolor(&mut self, convert: impl Fn([f32; 4]) -> [f32; 4]) {
        self.color = convert(self.color);
        self.bottom = self.bottom.map(convert);
    }

    /// The id is the caller's, kept from frame to frame so that only what
    /// changes is drawn again.
    pub fn new(
        id: Id,
        area: Rectangle<f64, Logical>,
        color: [f32; 4],
        radii: Radii,
        alpha: f32,
    ) -> Self {
        Self {
            id,
            area,
            color,
            bottom: None,
            angle: 90.0,
            radii,
            alpha,
            hollow: None,
        }
    }

    /// Shading from its color at its top to `bottom`, premultiplied, at
    /// its bottom.
    #[must_use]
    pub fn shaded_to(self, bottom: [f32; 4]) -> Self {
        Self {
            bottom: Some(bottom),
            ..self
        }
    }

    /// Shading from its color to `end`, premultiplied, along `angle`
    /// degrees: 0 from left to right, 90 from top to bottom.
    #[must_use]
    pub fn shaded_along(self, end: [f32; 4], angle: f64) -> Self {
        Self {
            bottom: Some(end),
            angle,
            ..self
        }
    }

    /// Only what of it is left with itself moved in by `inset`, from the
    /// left, top, right and bottom, cut out: by 1 all round its rim.
    #[must_use]
    pub fn hollowed(self, inset: [f64; 4]) -> Self {
        Self {
            hollow: Some(inset),
            ..self
        }
    }

    /// Where it is on an output at `scale`, the area being relative to the
    /// output.
    pub fn element(&self, scale: Scale<f64>) -> OutputElement {
        let dst = self.area.to_physical_precise_round(scale);
        let factor = scale.x.min(scale.y);
        let logical_half = self.area.size.w.min(self.area.size.h) / 2.0;
        let physical_half = f64::from(dst.size.w.min(dst.size.h)) / 2.0;
        let scale_radius = |r: f64| {
            if logical_half > 0.0 && r >= logical_half - 0.01 {
                physical_half
            } else {
                r * factor
            }
        };
        let radii = Radii {
            top_left: scale_radius(self.radii.top_left),
            top_right: scale_radius(self.radii.top_right),
            bottom_right: scale_radius(self.radii.bottom_right),
            bottom_left: scale_radius(self.radii.bottom_left),
        };
        let uniform = self
            .bottom
            .is_none_or(|bottom| bottom.map(f32::to_bits) == self.color.map(f32::to_bits));
        let opaque = self.hollow.is_none()
            && self.alpha >= 1.0
            && self.color[3] >= 1.0
            && self.bottom.is_none_or(|bottom| bottom[3] >= 1.0);
        if self.hollow.is_none() && radii.is_square() && uniform {
            let mut element = Element::new(self.id, dst, Draw::Solid(self.color));
            element.alpha = self.alpha;
            if opaque {
                element.opaque = vec![dst];
            }
            return element;
        }
        let inset = self.hollow.unwrap_or_default().map(|by| by * factor);
        // Moved in all round, it is as much less round; moved along, as
        // round.
        let inner = Radii {
            top_left: (radii.top_left - inset[0].min(inset[1]).max(0.0)).max(0.0),
            top_right: (radii.top_right - inset[2].min(inset[1]).max(0.0)).max(0.0),
            bottom_right: (radii.bottom_right - inset[2].min(inset[3]).max(0.0)).max(0.0),
            bottom_left: (radii.bottom_left - inset[0].min(inset[3]).max(0.0)).max(0.0),
        };
        let params = rounded_rect::Params {
            color: self.color,
            bottom: self.bottom.unwrap_or(self.color),
            direction: {
                let (down, across) = self.angle.to_radians().sin_cos();
                [across as f32, down as f32]
            },
            shape_size: [dst.size.w as f32, dst.size.h as f32],
            radii: radii.params(),
            hollow: f32::from(u8::from(self.hollow.is_some())),
            inset: inset.map(|by| by as f32),
            inner_radii: inner.params(),
        };
        let mut element = Element::new(
            self.id,
            dst,
            Draw::effect(&rounded_rect::SHADER, &params, unit_space()),
        );
        element.alpha = self.alpha;
        if opaque {
            element.opaque = uncut_region(dst.to_f64(), radii, [0.0; 4]);
        }
        if self.hollow.is_some() {
            // Clear of the inner corners, and of the pixel either side of
            // the inner edge that is blended.
            let round = [
                inner.top_left,
                inner.top_right,
                inner.bottom_right,
                inner.bottom_left,
            ]
            .into_iter()
            .fold(0.0, f64::max);
            let [left, top, right, bottom] = inset.map(|by| (by + round + 1.0).ceil() as i32);
            let (width, height) = (dst.size.w - left - right, dst.size.h - top - bottom);
            element.hole = (width > 0 && height > 0).then(|| {
                Rectangle::new(
                    (dst.loc.x + left, dst.loc.y + top).into(),
                    (width, height).into(),
                )
            });
        }
        element
    }
}

/// Coordinates from 0 to 1 across what is drawn, for a shape drawn from
/// nothing.
pub fn unit_space() -> Input<Texture> {
    Input::Space {
        src: Rectangle::from_size((1.0, 1.0).into()),
        size: Size::from((1, 1)),
    }
}

#[cfg(test)]
mod tests {
    use crate::geometry::{Buffer, Transform};

    use super::*;
    use crate::scene::tests::Picture;

    fn shape_point(matrix: Mat3, u: f32, v: f32) -> (f32, f32) {
        let point = matrix * glam::Vec3::new(u, v, 1.0);
        (point.x, point.y)
    }

    fn sampled(src: Rectangle<f64, Buffer>, transform: Transform) -> Sampled<Picture> {
        Sampled {
            image: Picture(1, (100, 50)),
            src,
            transform,
            content: None,
        }
    }

    #[test]
    fn texture_corners_land_on_the_drawn_box() {
        let matrix = to_shape(
            &sampled(
                Rectangle::from_size((100.0, 50.0).into()),
                Transform::Normal,
            ),
            Rectangle::new((10, 20).into(), (200, 100).into()),
            Rectangle::new((10.0, 20.0).into(), (200.0, 100.0).into()),
        );
        assert_eq!(shape_point(matrix, 0.0, 0.0), (0.0, 0.0));
        assert_eq!(shape_point(matrix, 1.0, 1.0), (200.0, 100.0));
    }

    #[test]
    fn a_cropped_texture_is_placed_by_what_shows() {
        // The right half of the texture, drawn 30 pixels into the shape.
        let matrix = to_shape(
            &sampled(
                Rectangle::new((50.0, 0.0).into(), (50.0, 50.0).into()),
                Transform::Normal,
            ),
            Rectangle::new((30, 0).into(), (50, 50).into()),
            Rectangle::from_size((80.0, 50.0).into()),
        );
        assert_eq!(shape_point(matrix, 0.5, 0.0), (30.0, 0.0));
        assert_eq!(shape_point(matrix, 1.0, 1.0), (80.0, 50.0));
    }

    #[test]
    fn a_flipped_texture_maps_its_left_edge_to_the_right() {
        let matrix = to_shape(
            &sampled(
                Rectangle::from_size((100.0, 50.0).into()),
                Transform::Flipped,
            ),
            Rectangle::from_size((100, 50).into()),
            Rectangle::from_size((100.0, 50.0).into()),
        );
        assert_eq!(shape_point(matrix, 0.0, 0.0), (100.0, 0.0));
        assert_eq!(shape_point(matrix, 1.0, 1.0), (0.0, 50.0));
    }

    #[test]
    fn a_corner_is_cut_no_deeper_than_half_the_shape() {
        for simple in [false, true] {
            let corners = Radii::all(40.0).corners(Rectangle::from_size((100, 20).into()), simple);
            assert_eq!(corners.len(), 4);
            assert!(corners.iter().all(|corner| corner.size == (10, 10).into()));
        }
    }

    #[test]
    fn only_rounded_corners_are_cut_from_what_is_opaque() {
        let shape = Rectangle::from_size((100, 80).into());
        assert_eq!(
            Radii::bottom(15.0).corners(shape, true),
            [
                Rectangle::new((85, 65).into(), (15, 15).into()),
                Rectangle::new((0, 65).into(), (15, 15).into()),
            ]
        );
        assert_eq!(
            Radii::bottom(15.0).corners(shape, false),
            [
                Rectangle::new((79, 59).into(), (21, 21).into()),
                Rectangle::new((0, 59).into(), (21, 21).into()),
            ]
        );
    }

    #[test]
    fn a_surface_moved_is_opaque_only_on_pixels_its_shape_covers() {
        let geometry = Rectangle::from_size((100, 80).into());
        let shape = Rectangle::new((0.5, 0.5).into(), (99.0, 79.0).into());
        let cut = |simple: bool| {
            let mut element = OutputElement::new(Id::new(), geometry, Draw::Solid([1.0; 4]));
            element.opaque = vec![geometry];
            rounded_surface(element, shape, Radii::all(10.0), false, simple, None)
        };
        let simple = cut(true);
        let area: i32 = simple
            .opaque
            .iter()
            .map(|rect| rect.size.w * rect.size.h)
            .sum();
        // The pixels its edges cover half of, and the corners, are left out.
        assert_eq!(area, 98 * 78 - 4 * 10 * 10);
        assert!(!simple.opaque.iter().any(|rect| rect.contains((10, 10))));
        assert!(!simple.opaque.iter().any(|rect| rect.contains((0, 40))));

        let continuous = cut(false);
        let continuous_area: i32 = continuous
            .opaque
            .iter()
            .map(|rect| rect.size.w * rect.size.h)
            .sum();
        assert_eq!(continuous_area, 98 * 78 - 4 * 14 * 14);
        assert!(!continuous.opaque.iter().any(|rect| rect.contains((13, 1))));
    }

    #[test]
    fn a_continuous_surface_in_place_blends_all_along_its_bend() {
        use crate::{
            geometry::Size,
            gpu::{self, testing::Gpu},
            scene::{self, Tracker},
        };
        const SIZE: (i32, i32) = (60, 60);
        let mut gpu = Gpu::any().expect("a GPU");
        gpu.renderer.simple_corners = false;
        let whole = Rectangle::from_size(Size::from(SIZE));
        let white = gpu::texture(&mut gpu.renderer, "white", SIZE).expect("a texture");
        scene::draw_into(
            &mut gpu.renderer,
            &white,
            vec![OutputElement::new(Id::new(), whole, Draw::Solid([1.0; 4]))],
            Size::from(SIZE),
            Transform::Normal,
            [0.0; 4],
        )
        .expect("filled");
        let mut surface = OutputElement::new(
            Id::new(),
            whole,
            Draw::Texture(Sampled {
                image: white,
                src: Rectangle::from_size((60.0, 60.0).into()),
                transform: Transform::Normal,
                content: None,
            }),
        );
        surface.opaque = vec![whole];
        let surface = rounded_surface(surface, whole.to_f64(), Radii::all(20.0), true, false, None);
        let mut backdrop = OutputElement::new(Id::new(), whole, Draw::Solid([1.0, 0.0, 0.0, 1.0]));
        backdrop.opaque = vec![whole];
        let target = gpu::texture(&mut gpu.renderer, "target", SIZE).expect("a texture");
        let mut tracker = Tracker::default();
        let drawn = tracker.frame(vec![surface, backdrop], Size::from(SIZE), 0, [0.0; 4]);
        let mut frame = gpu
            .renderer
            .frame(&target, (SIZE.0.cast_unsigned(), SIZE.1.cast_unsigned()))
            .expect("frame");
        scene::draw(
            &mut frame,
            &drawn,
            Size::from(SIZE),
            Transform::Normal,
            [0.0; 4],
        )
        .expect("drawn");
        frame.finish().expect("finished");
        let image = crate::gpu::testing::read(&mut gpu.renderer, &target, whole).expect("read");
        let pixel = |x: i32, y: i32| {
            let at = usize::try_from((y * SIZE.0 + x) * 4).expect("within");
            [image.pixels[at], image.pixels[at + 1], image.pixels[at + 2]]
        };
        // Past 20 and inside 28, the bend still lets the red backdrop show.
        let [r, g, b] = pixel(21, 0);
        assert_eq!(r, 0xFF, "at (21, 0): [{r}, {g}, {b}]");
        assert!(g < 0xFA && g == b, "at (21, 0): [{r}, {g}, {b}]");
        assert_eq!(pixel(30, 0), [0xFF, 0xFF, 0xFF]);
    }

    fn shaded(angle: f64) -> impl Fn(i32, i32) -> [u8; 3] {
        use crate::{
            geometry::Size,
            gpu::{self, testing::Gpu},
            scene,
        };
        const SIZE: (i32, i32) = (100, 50);
        let mut gpu = Gpu::any().expect("a GPU");
        let area = Rectangle::from_size((100.0, 50.0).into());
        let element = RoundedRect::new(Id::new(), area, [1.0, 0.0, 0.0, 1.0], Radii::all(0.0), 1.0)
            .shaded_along([0.0, 0.0, 1.0, 1.0], angle)
            .element(Scale::from(1.0));
        let texture = gpu::texture(&mut gpu.renderer, "test", SIZE).expect("a texture");
        scene::draw_into(
            &mut gpu.renderer,
            &texture,
            vec![element],
            Size::from(SIZE),
            Transform::Normal,
            [0.0; 4],
        )
        .expect("drawn");
        let image = crate::gpu::testing::read(
            &mut gpu.renderer,
            &texture,
            Rectangle::from_size(Size::from(SIZE)),
        )
        .expect("read back");
        move |x, y| {
            let at = usize::try_from((y * SIZE.0 + x) * 4).expect("within");
            [image.pixels[at], image.pixels[at + 1], image.pixels[at + 2]]
        }
    }

    fn corner(simple: bool) -> impl Fn(i32, i32) -> u8 {
        use crate::{
            geometry::Size,
            gpu::{self, testing::Gpu},
            scene,
        };
        const SIZE: (i32, i32) = (60, 60);
        let mut gpu = Gpu::any().expect("a GPU");
        gpu.renderer.simple_corners = simple;
        let area = Rectangle::from_size((60.0, 60.0).into());
        let element = RoundedRect::new(Id::new(), area, [1.0; 4], Radii::all(20.0), 1.0)
            .element(Scale::from(1.0));
        let texture = gpu::texture(&mut gpu.renderer, "test", SIZE).expect("a texture");
        scene::draw_into(
            &mut gpu.renderer,
            &texture,
            vec![element],
            Size::from(SIZE),
            Transform::Normal,
            [0.0; 4],
        )
        .expect("drawn");
        let image = crate::gpu::testing::read(
            &mut gpu.renderer,
            &texture,
            Rectangle::from_size(Size::from(SIZE)),
        )
        .expect("read back");
        move |x, y| image.pixels[usize::try_from((y * SIZE.0 + x) * 4 + 3).expect("within")]
    }

    #[test]
    fn simple_corners_are_circular_arcs_and_continuous_ones_ease_into_the_sides() {
        let (simple, continuous) = (corner(true), corner(false));
        let (arc, curve) = (simple(16, 0), continuous(16, 0));
        assert!(arc > curve + 0x40, "the arc at {arc}, the curve at {curve}");
        assert_eq!(simple(22, 0), 0xFF, "past the arc the edge is straight");
        assert!(continuous(22, 0) < 0xFF, "the curve still bends at 22");
        assert_eq!(simple(1, 1), 0, "outside the arc");
        assert!(simple(10, 10).abs_diff(continuous(10, 10)) < 0x10);
    }

    fn cut_short() -> impl Fn(i32, i32) -> u8 {
        use crate::{
            geometry::Size,
            gpu::{self, testing::Gpu},
            scene,
        };
        const SIZE: (i32, i32) = (40, 40);
        let mut gpu = Gpu::any().expect("a GPU");
        let whole = Rectangle::from_size(Size::from(SIZE));
        let source = gpu::texture(&mut gpu.renderer, "source", SIZE).expect("a texture");
        scene::draw_into(
            &mut gpu.renderer,
            &source,
            vec![OutputElement::new(Id::new(), whole, Draw::Solid([1.0; 4]))],
            Size::from(SIZE),
            Transform::Normal,
            [0.0; 4],
        )
        .expect("filled");
        let element = OutputElement::new(
            Id::new(),
            whole,
            Draw::Texture(Sampled {
                image: source,
                src: Rectangle::from_size((40.0, 40.0).into()),
                transform: Transform::Normal,
                content: None,
            }),
        );
        let shape = Rectangle::from_size((39.25, 40.0).into());
        let element = rounded_surface(element, shape, Radii::all(10.0), false, false, None);
        let target = gpu::texture(&mut gpu.renderer, "target", SIZE).expect("a texture");
        scene::draw_into(
            &mut gpu.renderer,
            &target,
            vec![element],
            Size::from(SIZE),
            Transform::Normal,
            [0.0; 4],
        )
        .expect("drawn");
        let image = crate::gpu::testing::read(&mut gpu.renderer, &target, whole).expect("read");
        move |x, y| image.pixels[usize::try_from((y * SIZE.0 + x) * 4 + 3).expect("within")]
    }

    #[test]
    fn a_pixel_the_edge_of_a_shape_passes_through_is_cut_by_it() {
        let alpha = cut_short();
        assert_eq!(alpha(38, 20), 0xFF, "inside");
        let edge = alpha(39, 20);
        assert!(edge > 0x10 && edge < 0x80, "the edge's pixel at {edge}");
        assert!(alpha(39, 1) < 0x08, "the corner's at {}", alpha(39, 1));
    }

    #[test]
    fn a_shape_shades_from_corner_to_corner_along_its_angle() {
        let across = shaded(0.0);
        assert!(across(0, 25)[0] > 0xF0 && across(99, 25)[2] > 0xF0);
        assert_eq!(across(50, 0), across(50, 49), "the same all the way down");
        let down = shaded(90.0);
        assert!(down(50, 0)[0] > 0xF0 && down(50, 49)[2] > 0xF0);
        assert_eq!(down(0, 25), down(99, 25), "the same all the way across");
        // Diagonally, its corners are its ends, the top right further
        // along than the bottom left.
        let diagonal = shaded(45.0);
        assert!(diagonal(0, 0)[0] > 0xF0 && diagonal(99, 49)[2] > 0xF0);
        assert!(diagonal(99, 0)[2] > diagonal(0, 49)[2]);
    }

    #[test]
    fn fractional_width_pill_keeps_circular_pill_corners() {
        for (size, radius, scale) in [
            ((180.25, 44.0), 22.0, 1.0),
            ((180.25, 34.0), 17.0, 1.25),
            ((180.75, 44.0), 22.0, 1.5),
        ] {
            let area = Rectangle::from_size(size.into());
            let element = RoundedRect::new(Id::new(), area, [1.0; 4], Radii::all(radius), 1.0)
                .element(Scale::from(scale));
            let Draw::Effect { params, .. } = &element.draw else {
                panic!("expected rounded rect effect");
            };
            // `Params` starts with color(16), bottom(16), direction(8), shape_size(8), radii(16).
            let shape_w = f32::from_ne_bytes(params[40..44].try_into().unwrap());
            let shape_h = f32::from_ne_bytes(params[44..48].try_into().unwrap());
            let shorter_half = shape_w.min(shape_h) / 2.0;
            for corner in 0..4 {
                let start = 48 + corner * 4;
                let r = f32::from_ne_bytes(params[start..start + 4].try_into().unwrap());
                assert!(
                    r >= shorter_half - 0.01,
                    "size={size:?} scale={scale}: corner {corner} radius {r} < {shorter_half}"
                );
            }
        }
    }

    #[test]
    fn fractional_in_place_rounded_surface_excludes_partial_edge_from_opaque() {
        let mut element = Element::new(
            Id::new(),
            Rectangle::new((10, 20).into(), (40, 30).into()),
            Draw::Solid([1.0; 4]),
        );
        element.opaque = vec![element.geometry];
        // Fractional left/right edges (as at fractional output or thumbnail scales).
        let shape = Rectangle::new((10.25, 20.0).into(), (39.5, 30.0).into());
        let cut = rounded_surface(element, shape, Radii::all(4.0), true, false, None);
        assert!(
            cut.opaque.iter().all(|rect| rect.loc.x >= 11),
            "left partial pixel x=10 must stay blended: {:?}",
            cut.opaque
        );
        assert!(
            cut.opaque.iter().all(|rect| rect.loc.x + rect.size.w <= 49),
            "right partial pixel x=49 must stay blended: {:?}",
            cut.opaque
        );
    }

    #[test]
    fn faded_skips_rounded_shader_for_tiles_clear_of_corners_and_fade() {
        let mut gpu = crate::gpu::testing::Gpu::any().expect("a GPU");
        let abgr = u32::from_le_bytes(*b"AB24");
        let texture = gpu
            .renderer
            .create_texture(abgr, (64, 64), "tile")
            .expect("tile");
        let sampled = Sampled {
            image: texture,
            src: Rectangle::from_size((64.0, 64.0).into()),
            transform: crate::geometry::Transform::Normal,
            content: None,
        };
        let clip = Rectangle::new((0.0, 0.0).into(), (1000.0, 1000.0).into());
        let radii = Radii::all(16.0);
        // Interior tile well clear of corners and 20 px top/bottom fade emits plain Draw::Texture.
        let interior = Rectangle::new((200, 200).into(), (512, 512).into());
        assert!(matches!(
            faded(
                sampled.clone(),
                interior,
                Some((clip, radii)),
                [0.0, 0.0, 20.0, 20.0],
                None,
            ),
            Draw::Texture(_)
        ));
        // Corner tile keeps rounded_texture shader.
        let corner = Rectangle::new((0, 0).into(), (512, 512).into());
        assert!(matches!(
            faded(sampled.clone(), corner, Some((clip, radii)), [0.0; 4], None,),
            Draw::Effect { .. }
        ));
        // Tile touching top fade keeps rounded_texture shader.
        let faded_top = Rectangle::new((200, 0).into(), (512, 512).into());
        assert!(matches!(
            faded(
                sampled.clone(),
                faded_top,
                Some((clip, radii)),
                [0.0, 0.0, 20.0, 0.0],
                None,
            ),
            Draw::Effect { .. }
        ));

        // Color-converted interior tile zeroes fade when shape is elided so
        // rounded_texture_converted does not multiply color by 0.
        let conversion = Conversion {
            transfer: (9.0, 0.0),
            source: [0.2, 80.0, 80.0],
            matrix: Mat3::IDENTITY.to_cols_array(),
            output: [0.2, 80.0, 80.0],
        };
        let Draw::Effect { shader, params, .. } = faded(
            sampled,
            interior,
            Some((clip, radii)),
            [16.0, 16.0, 20.0, 20.0],
            Some(conversion),
        ) else {
            panic!("color conversion must keep rounded_texture_converted shader");
        };
        assert_eq!(shader.name, rounded_texture_converted::SHADER.name);
        assert_eq!(
            &params[80..96],
            &[0u8; 16],
            "elided shape on color-converted tile must zero fade"
        );
    }
}
