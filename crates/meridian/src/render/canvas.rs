//! A canvas' tree drawn as elements: each node placed by the groups above
//! it, at the output's own scale, with its animations where they are.

use std::time::Instant;

use meridian_canvas::{Image, NodeData, NodeId, Rect, Rectangle as Filled};
use meridian_vulkan::Texture;

use super::{
    OutputElement,
    rounded::{Radii, RoundedRect, shaped},
    target::Target,
};
use crate::{
    canvas::{Canvas, image_of},
    geometry::{Buffer, Logical, Physical, Point, Rectangle, Scale},
    scene::{Element, Sampled},
};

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

    fn physical(&self, rect: Rectangle<f64, Logical>) -> Rectangle<i32, Physical> {
        let loc = Point::<f64, Physical>::from((
            self.origin.x + rect.loc.x * self.scale.x,
            self.origin.y + rect.loc.y * self.scale.y,
        ));
        let end = Point::<f64, Physical>::from((
            loc.x + rect.size.w * self.scale.x,
            loc.y + rect.size.h * self.scale.y,
        ));
        let (loc, end) = (loc.to_i32_round(), end.to_i32_round());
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
            NodeData::Shadow(_)
            | NodeData::Glass(_)
            | NodeData::Text(_)
            | NodeData::Icon(_)
            | NodeData::Path(_) => {}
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
    let shape = Rectangle::<f64, Physical>::new(
        (
            spot.origin.x + area.loc.x * spot.scale.x,
            spot.origin.y + area.loc.y * spot.scale.y,
        )
            .into(),
        (area.size.w * spot.scale.x, area.size.h * spot.scale.y).into(),
    );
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
