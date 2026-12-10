//! Leaf canvas nodes lowered to scene elements: rectangles, images, shadows,
//! glass panes, and group look parameters.

use meridian_canvas::{
    Contrast as CanvasContrast, Filter, Glass, Group, Image, Rect, Rectangle as Filled, Shadow,
};
use meridian_vulkan::Texture;

use super::{
    GlassPane, Painting, REACH, Spot,
    layer::{self, Cast, Look},
    model::Resources,
    premultiplied,
    transform::Placing,
};
use crate::{
    OutputElement,
    geometry::{Buffer, Physical, Point, Rectangle},
    glass::{Contrast, Placed},
    gpu::programs::{blocks, box_shadow},
    rounded::{RoundedRect, shaped, unit_space},
    scene::{Draw, Element, Id, Input, Sampled},
};

pub(super) fn pane(id: Id, glass: &Glass, placing: Placing, spot: Spot) -> Option<GlassPane> {
    let logical = placing.rect(glass.rect);
    let rect = spot.exact(logical);
    if rect.size.w <= 0.0 || rect.size.h <= 0.0 || glass.opacity <= 0.0 {
        return None;
    }
    let corners = placing.radii(glass.radii);
    let radii = corners.scaled(spot.scale.x);
    Some(GlassPane {
        id,
        shape: crate::glass::Shape {
            rect: logical.to_i32_round(),
            radii: [
                corners.top_left,
                corners.top_right,
                corners.bottom_right,
                corners.bottom_left,
            ]
            .map(|radius| radius.round() as i32),
            opacity: glass.opacity,
        },
        placed: Placed {
            rect,
            radii: [
                radii.top_left,
                radii.top_right,
                radii.bottom_right,
                radii.bottom_left,
            ],
            opacity: glass.opacity,
            fade: f64::from(glass.fade) * placing.scale.1 * spot.scale.y,
            scale: placing.scale.0.min(placing.scale.1) * spot.scale.x,
            at_edge: [false; 4],
        },
        contrast: match glass.contrast {
            CanvasContrast::None => Contrast::None,
            CanvasContrast::Dark => Contrast::Dark,
            CanvasContrast::Light => Contrast::Light,
        },
        frost: u32::from(glass.frost),
    })
}

pub(super) fn look(
    group: &Group,
    placed: Placing,
    spot: Spot,
    painting: Painting<'_>,
    fade: [f32; 4],
) -> Look {
    let pixels = (placed.scale.0 * spot.scale.x, placed.scale.1 * spot.scale.y);
    let output_scale = spot.scale.x.max(spot.scale.y);
    let max_blur =
        (f64::from(meridian_canvas::limits::BLUR) * output_scale).min(layer::MAX_BLUR_DEVIATION);
    let max_offset = f64::from(meridian_canvas::limits::COORDINATE) * output_scale;
    let filter = group.filter.unwrap_or(Filter {
        blur: 0.0,
        brightness: 1.0,
        saturation: 1.0,
    });
    Look {
        clip: group
            .clip
            .filter(|clip| {
                clip.radii.iter().any(|&radius| radius > 0.0)
                    || fade.iter().any(|&width| width > 0.0)
            })
            .map(|clip| {
                (
                    spot.exact(placed.rect(clip.rect)),
                    placed.radii(clip.radii).scaled(spot.scale.x),
                )
            }),
        blur: (
            (f64::from(filter.blur) * pixels.0).min(max_blur),
            (f64::from(filter.blur) * pixels.1).min(max_blur),
        ),
        brightness: filter.brightness,
        saturation: filter.saturation,
        shadows: group
            .shadows
            .iter()
            .filter(|shadow| shadow.color[3] > 0.0)
            .map(|shadow| Cast {
                offset: (
                    (f64::from(shadow.offset.x) * pixels.0).clamp(-max_offset, max_offset),
                    (f64::from(shadow.offset.y) * pixels.1).clamp(-max_offset, max_offset),
                ),
                // A drop shadow's blur is twice its deviation, as CSS's.
                deviation: (
                    (f64::from(shadow.blur) / 2.0 * pixels.0).min(max_blur),
                    (f64::from(shadow.blur) / 2.0 * pixels.1).min(max_blur),
                ),
                color: premultiplied(shadow.color, painting),
            })
            .collect(),
        fade,
        opacity: group.opacity,
    }
}

pub(super) fn rectangle(
    drawn: &mut Vec<OutputElement>,
    [fill_id, border_id]: [Id; 2],
    filled: &Filled,
    placing: Placing,
    spot: Spot,
    painting: Painting<'_>,
) {
    let area = placing.rect(filled.rect);
    if area.size.w <= 0.0 || area.size.h <= 0.0 {
        return;
    }
    let radii = placing.radii(filled.radii);
    let logical = spot.logical(area);
    let bottom = filled.bottom.unwrap_or(filled.color);
    if filled.color[3] > 0.0 || bottom[3] > 0.0 {
        let color = premultiplied(filled.color, painting);
        let bottom = premultiplied(bottom, painting);
        let element = RoundedRect::new(fill_id, logical, color, radii, 1.0)
            .shaded_to(bottom)
            .element(spot.scale);
        drawn.push(element);
    }
    if let Some(border) = filled
        .border
        .filter(|border| border.width > 0.0 && border.color[3] > 0.0)
    {
        let width = f64::from(border.width) * placing.scale.0.min(placing.scale.1);
        let color = premultiplied(border.color, painting);
        drawn.push(
            RoundedRect::new(border_id, logical, color, radii, 1.0)
                .hollowed([width; 4])
                .element(spot.scale),
        );
    }
}

pub(super) fn picture(
    resources: &Resources,
    id: Id,
    image: &Image,
    placing: Placing,
    spot: Spot,
) -> Option<OutputElement> {
    let picture = resources.image(image.image).cloned()?;
    let area = placing.rect(image.rect);
    let geometry = spot.physical(area);
    if geometry.is_empty() {
        return None;
    }
    let (width, height) = picture.texture.size();
    let src = image.source.map_or_else(
        || Rectangle::<f64, Buffer>::from_size((f64::from(width), f64::from(height)).into()),
        |source| {
            Rectangle::new(
                (f64::from(source.x), f64::from(source.y)).into(),
                (f64::from(source.width), f64::from(source.height)).into(),
            )
        },
    );
    let sampled: Sampled<Texture> = Sampled {
        image: picture.texture.clone(),
        src,
        transform: crate::geometry::Transform::of_wire(u32::from(image.transform.wire())),
        content: picture.content,
    };
    let draw = if image.blocks > 0 {
        let params = blocks::Params {
            size: [width as f32, height as f32],
            origin: [src.loc.x as f32, src.loc.y as f32],
            block: f32::from(image.blocks),
        };
        Draw::effect(&blocks::SHADER, &params, Input::Texture(sampled))
    } else {
        let radii = placing.radii(image.radii);
        let shape = spot.exact(area);
        shaped(
            sampled,
            geometry,
            Some((shape, radii.scaled(spot.scale.x))),
            None,
        )
    };
    let mut element = Element::new(id, geometry, draw);
    element.held = picture.held;
    Some(element)
}

fn spread_radius(radius: f32, grow: f32) -> f32 {
    let change = grow.abs();
    let by = if radius < change {
        grow * (1.0 + (radius / change - 1.0).powi(3))
    } else {
        grow
    };
    (radius + by).max(0.0)
}

fn from(rect: Rectangle<f64, Physical>, origin: Point<i32, Physical>) -> ([f32; 2], [f32; 2]) {
    (
        [
            (rect.loc.x - f64::from(origin.x)) as f32,
            (rect.loc.y - f64::from(origin.y)) as f32,
        ],
        [rect.size.w as f32, rect.size.h as f32],
    )
}

fn inside(
    rect: Rectangle<f64, Physical>,
    radius: f64,
    margin: f64,
) -> Option<Rectangle<i32, Physical>> {
    let by = radius + margin;
    let start = Point::<f64, Physical>::from((rect.loc.x + by, rect.loc.y + by)).to_i32_ceil();
    let end = Point::<f64, Physical>::from((
        rect.loc.x + rect.size.w - by,
        rect.loc.y + rect.size.h - by,
    ))
    .to_i32_floor();
    (end.x > start.x && end.y > start.y).then(|| Rectangle::from_extremities(start, end))
}

pub(super) fn cast(
    id: Id,
    shadow: &Shadow,
    placing: Placing,
    spot: Spot,
    painting: Painting<'_>,
) -> Option<OutputElement> {
    if shadow.color[3] <= 0.0 {
        return None;
    }
    let grow = if shadow.inset {
        -shadow.spread
    } else {
        shadow.spread
    };
    let rect = shadow.rect;
    let cast = Rect {
        x: rect.x - grow + shadow.offset.x,
        y: rect.y - grow + shadow.offset.y,
        width: (rect.width + 2.0 * grow).max(0.0),
        height: (rect.height + 2.0 * grow).max(0.0),
    };
    let shape = spot.exact(placing.rect(rect));
    if shape.size.w <= 0.0 || shape.size.h <= 0.0 {
        return None;
    }
    let to_pixels = spot.scale.x;
    let shape_radii = placing.radii(shadow.radii).scaled(to_pixels);
    let cast_radii = placing
        .radii(shadow.radii.map(|radius| spread_radius(radius, grow)))
        .scaled(to_pixels);
    let cast = spot.exact(placing.rect(cast));
    // A blur radius is twice the deviation, as CSS's; a pixel's own width
    // blurs as a deviation of the square root of a twelfth would.
    let deviation = |scale: f64, spot: f64| {
        let pixels = f64::from(shadow.blur) / 2.0 * scale * spot;
        (pixels * pixels + 1.0 / 12.0).sqrt()
    };
    let deviation = (
        deviation(placing.scale.0, spot.scale.x),
        deviation(placing.scale.1, spot.scale.y),
    );
    let (geometry, hole) = if shadow.inset {
        let reach = REACH * deviation.0.max(deviation.1);
        (shape.to_i32_up(), inside(cast, cast_radii.largest(), reach))
    } else {
        if cast.size.w <= 0.0 || cast.size.h <= 0.0 {
            return None;
        }
        let reach = Rectangle::<f64, Physical>::new(
            (
                cast.loc.x - REACH * deviation.0,
                cast.loc.y - REACH * deviation.1,
            )
                .into(),
            (
                cast.size.w + 2.0 * REACH * deviation.0,
                cast.size.h + 2.0 * REACH * deviation.1,
            )
                .into(),
        );
        (reach.to_i32_up(), inside(shape, shape_radii.largest(), 1.0))
    };
    let (shape_origin, shape_size) = from(shape, geometry.loc);
    let (cast_origin, cast_size) = from(cast, geometry.loc);
    let params = box_shadow::Params {
        color: premultiplied(shadow.color, painting),
        area: [geometry.size.w as f32, geometry.size.h as f32],
        shape_origin,
        shape_size,
        shape_radii: shape_radii.params(),
        cast_origin,
        cast_size,
        cast_radii: cast_radii.params(),
        deviation: [deviation.0 as f32, deviation.1 as f32],
        inset: f32::from(u8::from(shadow.inset)),
    };
    let mut element = Element::new(
        id,
        geometry,
        Draw::effect(&box_shadow::SHADER, &params, unit_space()),
    );
    element.hole = hole.and_then(|hole| hole.intersection(geometry));
    Some(element)
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, time::Instant};

    use meridian_canvas::{Point as At, Rect, Shadow};

    use super::{Painting, Placing, Spot, cast, spread_radius};
    use crate::{
        geometry::{Point, Rectangle, Scale, Size, Transform},
        gpu::{self, testing::Gpu},
        icon::Icons,
        scene,
        target::Target,
        text::Glyphs,
    };

    const SIZE: (i32, i32) = (200, 160);

    fn rounded(inset: bool, spread: f32) -> Shadow {
        Shadow {
            rect: Rect {
                x: 40.0,
                y: 40.0,
                width: 120.0,
                height: 80.0,
            },
            radii: [24.0; 4],
            offset: At { x: 0.0, y: 0.0 },
            blur: 16.0,
            spread,
            color: [0.0, 0.0, 0.0, 1.0],
            inset,
        }
    }

    fn drawn(shadow: &Shadow) -> Vec<u8> {
        let mut gpu = Gpu::any().expect("a GPU");
        let spot = Spot {
            origin: Point::from((0.0, 0.0)),
            scale: Scale::from(1.0),
            alpha: 1.0,
        };
        let whole = Placing {
            offset: (0.0, 0.0),
            scale: (1.0, 1.0),
        };
        let (glyphs, icons, raster) = (Glyphs::default(), Icons::default(), RefCell::default());
        let painting = Painting {
            now: Instant::now(),
            target: &Target::SDR,
            area: None,
            glyphs: &glyphs,
            icons: &icons,
            raster: &raster,
            shape: None,
            stretch: Scale::from(1.0),
            display: false,
        };
        let element = cast(scene::Id::new(), shadow, whole, spot, painting).expect("a shadow");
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
        image
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .map(|pixel| pixel[3])
            .collect()
    }

    fn within(
        (x, y): (f64, f64),
        (left, top, width, height): (f64, f64, f64, f64),
        radius: f64,
    ) -> bool {
        let (right, bottom) = (left + width, top + height);
        if x < left || x > right || y < top || y > bottom {
            return false;
        }
        let near_x = x.clamp(left + radius, right - radius);
        let near_y = y.clamp(top + radius, bottom - radius);
        (x - near_x).hypot(y - near_y) <= radius
    }

    fn blurred(p: (f64, f64), shape: (f64, f64, f64, f64), radius: f64, deviation: f64) -> f64 {
        const STEP: f64 = 0.1;
        let reach = (5.0 * deviation / STEP).ceil() as i32;
        let mut sum = 0.0;
        for j in -reach..=reach {
            for i in -reach..=reach {
                let (dx, dy) = (f64::from(i) * STEP, f64::from(j) * STEP);
                if within((p.0 + dx, p.1 + dy), shape, radius) {
                    sum += (-(dx * dx + dy * dy) / (2.0 * deviation * deviation)).exp();
                }
            }
        }
        sum * STEP * STEP / (2.0 * std::f64::consts::PI * deviation * deviation)
    }

    fn deviation() -> f64 {
        (8.0_f64 * 8.0 + 1.0 / 12.0).sqrt()
    }

    #[test]
    fn a_rounded_shadow_is_the_gaussian_blur_of_its_shape() {
        let alpha = drawn(&rounded(false, 0.0));
        let shape = (40.0, 40.0, 120.0, 80.0);
        for (x, y) in [
            (30, 30),
            (34, 36),
            (36, 20),
            (20, 36),
            (24, 80),
            (100, 30),
            (165, 125),
            (170, 100),
            (8, 8),
        ] {
            let expected = blurred(
                (f64::from(x) + 0.5, f64::from(y) + 0.5),
                shape,
                24.0,
                deviation(),
            );
            let seen = alpha[(y * SIZE.0 + x) as usize];
            let expected = (expected * 255.0).round() as i32;
            assert!(
                (i32::from(seen) - expected).abs() <= 2,
                "at ({x}, {y}): {seen}, expected {expected}"
            );
        }
        // None under the rectangle.
        assert_eq!(alpha[(80 * SIZE.0 + 100) as usize], 0);
    }

    #[test]
    fn an_inset_shadow_is_what_the_blur_of_its_hole_leaves() {
        let alpha = drawn(&rounded(true, 6.0));
        // Shrunk by 6, the hole's corners are rounded by 18.
        let hole = (46.0, 46.0, 108.0, 68.0);
        for (x, y) in [
            (52, 52),
            (50, 50),
            (48, 80),
            (100, 44),
            (100, 60),
            (150, 110),
            (100, 80),
        ] {
            let expected = 1.0
                - blurred(
                    (f64::from(x) + 0.5, f64::from(y) + 0.5),
                    hole,
                    18.0,
                    deviation(),
                );
            let seen = alpha[(y * SIZE.0 + x) as usize];
            let expected = (expected * 255.0).round() as i32;
            assert!(
                (i32::from(seen) - expected).abs() <= 2,
                "at ({x}, {y}): {seen}, expected {expected}"
            );
        }
        assert_eq!(alpha[(30 * SIZE.0 + 100) as usize], 0);
    }

    #[test]
    fn a_spread_keeps_a_square_corner_square_and_rounds_a_round_one_on() {
        assert!((spread_radius(0.0, 8.0)).abs() < f32::EPSILON);
        assert!((spread_radius(24.0, 8.0) - 32.0).abs() < 1e-5);
        assert!((spread_radius(24.0, -6.0) - 18.0).abs() < 1e-5);
        assert!((spread_radius(2.0, -6.0)).abs() < f32::EPSILON);
        // Below the spread, the corner grows by less, smoothly from none.
        let small = spread_radius(2.0, 8.0);
        assert!(small > 2.0 && small < 10.0, "{small}");
    }
}
