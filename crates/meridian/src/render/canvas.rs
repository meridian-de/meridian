//! A canvas' tree drawn as elements: each node placed by the groups above
//! it, at the output's own scale, with its animations where they are.

use std::time::Instant;

use meridian_canvas::{Image, NodeData, NodeId, Rect, Rectangle as Filled, Shadow};
use meridian_vulkan::Texture;

use super::{
    OutputElement,
    rounded::{Radii, RoundedRect, shaped, unit_space},
    target::Target,
};
use crate::{
    canvas::{Canvas, image_of},
    geometry::{Buffer, Logical, Physical, Point, Rectangle, Scale},
    renderer::programs::box_shadow,
    scene::{Draw, Element, Sampled},
};

/// Deviations past which a blur leaves less than a byte of alpha, as
/// `box_shadow.frag` has it.
const REACH: f64 = 4.0;

/// What a frame draws with: when it is drawn, and in what colors.
#[derive(Debug, Clone, Copy)]
pub struct Painting<'a> {
    pub now: Instant,
    pub target: &'a Target,
}

#[derive(Debug, Clone, Copy)]
struct Placing {
    offset: (f64, f64),
    scale: (f64, f64),
    opacity: f32,
    clip: Option<Rectangle<f64, Logical>>,
}

impl Placing {
    fn rect(&self, rect: Rect) -> Rectangle<f64, Logical> {
        Rectangle::new(
            Point::from((
                self.offset.0 + f64::from(rect.x) * self.scale.0,
                self.offset.1 + f64::from(rect.y) * self.scale.1,
            )),
            (
                f64::from(rect.width) * self.scale.0,
                f64::from(rect.height) * self.scale.1,
            )
                .into(),
        )
    }

    fn radii(&self, radii: [f32; 4]) -> Radii {
        let by = self.scale.0.min(self.scale.1);
        let [top_left, top_right, bottom_right, bottom_left] =
            radii.map(|radius| f64::from(radius) * by);
        Radii {
            top_left,
            top_right,
            bottom_right,
            bottom_left,
        }
    }
}

/// Where the canvas goes on the output: its origin in the output's pixels,
/// and the output's scale.
#[derive(Debug, Clone, Copy)]
pub struct Spot {
    pub origin: Point<f64, Physical>,
    pub scale: Scale<f64>,
    pub alpha: f32,
}

impl Spot {
    fn logical(&self, rect: Rectangle<f64, Logical>) -> Rectangle<f64, Logical> {
        let origin = Point::<f64, Logical>::from((
            self.origin.x / self.scale.x,
            self.origin.y / self.scale.y,
        ));
        Rectangle::new(rect.loc + origin, rect.size)
    }

    fn exact(&self, rect: Rectangle<f64, Logical>) -> Rectangle<f64, Physical> {
        Rectangle::new(
            (
                self.origin.x + rect.loc.x * self.scale.x,
                self.origin.y + rect.loc.y * self.scale.y,
            )
                .into(),
            (rect.size.w * self.scale.x, rect.size.h * self.scale.y).into(),
        )
    }

    fn physical(&self, rect: Rectangle<f64, Logical>) -> Rectangle<i32, Physical> {
        let exact = self.exact(rect);
        let loc = exact.loc.to_i32_round();
        let end = (exact.loc + exact.size).to_i32_round();
        Rectangle::new(loc, (end - loc).to_size())
    }
}

/// A canvas' elements, topmost first.
pub fn elements(canvas: &Canvas, spot: Spot, painting: Painting<'_>) -> Vec<OutputElement> {
    let mut drawn = Vec::new();
    let Some(root) = canvas.tree.root() else {
        return drawn;
    };
    let whole = Placing {
        offset: (0.0, 0.0),
        scale: (1.0, 1.0),
        opacity: spot.alpha,
        clip: None,
    };
    // Bottom first, without recursing: a tree may be deep.
    let mut stack: Vec<(NodeId, Placing)> = vec![(root, whole)];
    while let Some((id, placing)) = stack.pop() {
        let Ok(node) = canvas.tree.get(id) else {
            continue;
        };
        let shown = canvas.shown(id, &node.data, painting.now);
        let start = drawn.len();
        match &shown {
            NodeData::Group(group) => {
                let placed = Placing {
                    offset: (
                        placing.offset.0 + f64::from(group.translation.x) * placing.scale.0,
                        placing.offset.1 + f64::from(group.translation.y) * placing.scale.1,
                    ),
                    scale: (
                        placing.scale.0 * f64::from(group.scale.x),
                        placing.scale.1 * f64::from(group.scale.y),
                    ),
                    opacity: placing.opacity * group.opacity,
                    clip: placing.clip,
                };
                let clip = group.clip.map(|clip| placed.rect(clip.rect));
                let placed = Placing {
                    clip: match (placed.clip, clip) {
                        (Some(outer), Some(inner)) => {
                            Some(outer.intersection(inner).unwrap_or_default())
                        }
                        (outer, inner) => inner.or(outer),
                    },
                    ..placed
                };
                if placed.opacity <= 0.0 {
                    continue;
                }
                // Pushed last first, so the first is taken first.
                stack.extend(node.children().iter().rev().map(|&child| (child, placed)));
            }
            NodeData::Rectangle(filled) => {
                rectangle(
                    &mut drawn,
                    node.attached.ids,
                    filled,
                    placing,
                    spot,
                    painting,
                );
            }
            NodeData::Image(image) => {
                if let Some(element) = picture(canvas, node.attached.ids[0], image, placing, spot) {
                    drawn.push(element);
                }
            }
            NodeData::Shadow(shadow) => {
                if let Some(element) = cast(node.attached.ids[0], shadow, placing, spot, painting) {
                    drawn.push(element);
                }
            }
            NodeData::Glass(_) | NodeData::Text(_) | NodeData::Icon(_) | NodeData::Path(_) => {}
        }
        if let Some(clip) = placing.clip {
            let clip = spot.physical(clip);
            for element in &mut drawn[start..] {
                *element = element.clone().clipped(clip);
            }
        }
    }
    drawn.reverse();
    drawn
}

fn premultiplied([red, green, blue, alpha]: [f32; 4], painting: Painting<'_>) -> [f32; 4] {
    painting
        .target
        .color([red * alpha, green * alpha, blue * alpha, alpha])
}

fn rectangle(
    drawn: &mut Vec<OutputElement>,
    [fill_id, border_id]: [crate::scene::Id; 2],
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
    if filled.color[3] > 0.0 {
        let color = premultiplied(filled.color, painting);
        let mut element =
            RoundedRect::new(fill_id, logical, color, radii, placing.opacity).element(spot.scale);
        let square = filled.radii.iter().all(|&radius| radius <= 0.0);
        if square && color[3] >= 1.0 && placing.opacity >= 1.0 {
            element.opaque = vec![element.geometry];
        }
        drawn.push(element);
    }
    if let Some(border) = filled
        .border
        .filter(|border| border.width > 0.0 && border.color[3] > 0.0)
    {
        let width = f64::from(border.width) * placing.scale.0.min(placing.scale.1);
        let color = premultiplied(border.color, painting);
        drawn.push(
            RoundedRect::new(border_id, logical, color, radii, placing.opacity)
                .hollowed([width; 4])
                .element(spot.scale),
        );
    }
}

fn picture(
    canvas: &Canvas,
    id: crate::scene::Id,
    image: &Image,
    placing: Placing,
    spot: Spot,
) -> Option<OutputElement> {
    let picture = image_of(canvas, image.image)?;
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
        transform: crate::geometry::Transform::Normal,
        content: None,
    };
    let radii = placing.radii(image.radii);
    let shape = spot.exact(area);
    let mut element = Element::new(
        id,
        geometry,
        shaped(
            sampled,
            geometry,
            Some((shape, radii.scaled(spot.scale.x))),
            None,
        ),
    );
    element.alpha = placing.opacity;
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

fn cast(
    id: crate::scene::Id,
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
    element.alpha = placing.opacity;
    element.hole = hole.and_then(|hole| hole.intersection(geometry));
    Some(element)
}

#[cfg(test)]
mod tests {
    use meridian_canvas::Point as At;

    use super::*;
    use crate::{
        backend::gpu::Gpu,
        geometry::{Size, Transform},
        renderer, scene,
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
            opacity: 1.0,
            clip: None,
        };
        let painting = Painting {
            now: Instant::now(),
            target: &Target::SDR,
        };
        let element = cast(scene::Id::new(), shadow, whole, spot, painting).expect("a shadow");
        let texture = renderer::texture(&mut gpu.renderer, SIZE).expect("a texture");
        scene::draw_into(
            &mut gpu.renderer,
            &texture,
            vec![element],
            Size::from(SIZE),
            Transform::Normal,
            [0.0; 4],
        )
        .expect("drawn");
        let image = renderer::read(
            &mut gpu.renderer,
            &texture,
            Rectangle::from_size(Size::from(SIZE)),
        )
        .expect("read back");
        image.pixels.chunks_exact(4).map(|pixel| pixel[3]).collect()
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
