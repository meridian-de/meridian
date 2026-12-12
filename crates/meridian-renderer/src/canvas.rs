//! A canvas' tree drawn as elements: each node placed by the groups above
//! it, at the output's own scale, with its animations where they are.

mod builder;
mod layer;
pub mod model;
mod node;
mod path;
mod reach;
mod shapes;
mod spinner;
mod surface;
#[cfg(test)]
mod tests;
mod transform;

use std::{cell::RefCell, time::Instant};

use meridian_canvas::NodeId;
use meridian_vulkan::Renderer;

use self::{
    builder::built,
    model::{CachedElements, ElementsKey, Model, Resources, Sight},
    surface::{cut_to, faded, stretched, whole},
    transform::Placing,
};
pub use self::{
    layer::{Layer, Layers},
    shapes::Shapes,
};
use super::{
    OutputElement,
    glass::{Contrast, Placed},
    icon::Icons,
    raster::Rasterizer,
    rounded::Radii,
    target::Target,
    text::Glyphs,
};
use crate::{
    geometry::{Logical, Physical, Point, Rectangle, Scale},
    scene::Id,
};

// Deviations past which a blur leaves less than a byte of alpha, as
// `box_shadow.frag` has it.
const REACH: f64 = 4.0;

/// What a frame draws with: when it is drawn, in what colors, and what of
/// the output it draws, in its pixels; none when that is all of what is
/// drawn.
#[derive(Debug, Clone, Copy)]
pub struct Painting<'a> {
    pub now: Instant,
    pub target: &'a Target,
    pub area: Option<Rectangle<i32, Physical>>,
    pub glyphs: &'a Glyphs,
    pub icons: &'a Icons,
    /// What glyphs and shapes are rasterized with.
    pub raster: &'a RefCell<Rasterizer>,
    /// The rounded shape of the window it is drawn in, which it is cut to.
    pub shape: Option<(Rectangle<f64, Physical>, Radii)>,
    /// How much larger than at its own scale it is drawn, as a window is in
    /// the overview.
    pub stretch: Scale<f64>,
    /// Whether it goes into a display's frame.
    pub display: bool,
}

/// A pane of glass of a canvas, as it was last drawn: its element, which
/// draws nothing, marks where among an output's elements the blur of what
/// is under it goes.
#[derive(Debug, Clone, Copy)]
pub struct GlassPane {
    pub id: Id,
    pub placed: Placed,
    /// The same in the surface's coordinates, for a picture of it.
    pub shape: super::glass::Shape,
    pub contrast: Contrast,
    pub frost: u32,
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

    fn surface(&self, rect: Rectangle<f64, Physical>) -> Rectangle<f64, Logical> {
        Rectangle::new(
            (
                (rect.loc.x - self.origin.x) / self.scale.x,
                (rect.loc.y - self.origin.y) / self.scale.y,
            )
                .into(),
            (rect.size.w / self.scale.x, rect.size.h / self.scale.y).into(),
        )
    }

    fn snapped(&self, placing: Placing) -> Placing {
        let whole = |offset: f64, scale: f64| (offset * scale).round() / scale;
        Placing {
            offset: (
                whole(placing.offset.0, self.scale.x),
                whole(placing.offset.1, self.scale.y),
            ),
            scale: placing.scale,
        }
    }

    fn physical(&self, rect: Rectangle<f64, Logical>) -> Rectangle<i32, Physical> {
        let exact = self.exact(rect);
        let loc = exact.loc.to_i32_round();
        let end = (exact.loc + exact.size).to_i32_round();
        Rectangle::new(loc, (end - loc).to_size())
    }
}

/// A canvas' elements, topmost first, none outside its surface: groups
/// that need a picture of their own drawn into one first.
pub fn elements(
    canvas: &mut Model,
    resources: &Resources,
    renderer: &mut Renderer,
    spot: Spot,
    painting: Painting<'_>,
) -> Vec<OutputElement> {
    let Some(root) = canvas.tree.root() else {
        canvas.pictures.elements = None;
        canvas.pictures.last_elements_key = None;
        return Vec::new();
    };
    let own_scale = canvas.draw_for(Sight {
        scale: Scale::from((
            spot.scale.x / painting.stretch.x,
            spot.scale.y / painting.stretch.y,
        )),
        target: *painting.target,
        display: painting.display,
    });
    canvas.pictures.drawn = Some(painting.now);
    canvas.drawn_at(painting.now);
    canvas.window = painting.shape.map(|(rect, _)| rect);
    let surface = spot.physical(whole(canvas));
    let Some(shown) = painting
        .area
        .map_or(Some(surface), |area| area.intersection(surface))
    else {
        return Vec::new();
    };
    // A surface no larger than the output is drawn whole, off it too: one
    // moving across its edge, as a window sliding to another workspace
    // does, then translates its cached group pictures without re-rasterizing,
    // at another size, every frame.
    let fits = painting
        .area
        .is_none_or(|area| surface.size.w <= area.size.w && surface.size.h <= area.size.h);
    let bounds = if fits { surface } else { shown };
    let stretching = painting.stretch != Scale::from(1.0);
    let key = (!canvas.animating() && !stretching && !canvas.spinning).then(|| {
        elements_key(
            canvas,
            resources,
            renderer,
            (root, spot, painting),
            (bounds, surface),
        )
    });
    if let Some(key) = key
        && let Some((cached_elements, cached_glass, active_layers)) = canvas
            .pictures
            .elements
            .as_ref()
            .filter(|cached| cached.key == key)
            .map(|cached| {
                (
                    cached.elements.clone(),
                    cached.glass.clone(),
                    cached.active_layers.clone(),
                )
            })
    {
        canvas.glass = cached_glass;
        refresh_marks(canvas, spot);
        canvas.pictures.layers.touch_active(
            &active_layers,
            painting.now,
            model::PICTURES_KEPT_FOR,
            layer::MAX_INACTIVE_LAYER_BYTES,
        );
        return cached_elements;
    }
    let promote = key.is_some() && canvas.pictures.last_elements_key == key;
    canvas.pictures.elements = None;
    canvas.pictures.last_elements_key = None;
    let drawn = render_elements(
        canvas,
        resources,
        renderer,
        (root, spot, own_scale, painting),
        (bounds, surface, stretching),
    );
    if let Some(key) = key
        && !canvas.animating()
        && !canvas.spinning
        && !renderer.device_lost()
        && painting.glyphs.changes() == key.glyphs
        && painting.icons.changes() == key.icons
        && !drawn.iter().any(|element| element.held.is_some())
    {
        canvas.pictures.last_elements_key = Some(key);
        if promote {
            canvas.pictures.elements = Some(CachedElements {
                key,
                elements: drawn.clone(),
                glass: canvas.glass.clone(),
                active_layers: canvas.pictures.layers.active_keys(),
            });
        }
    }
    drawn
}

fn render_elements(
    canvas: &mut Model,
    resources: &Resources,
    renderer: &mut Renderer,
    (root, spot, own_scale, painting): (NodeId, Spot, Scale<f64>, Painting<'_>),
    (bounds, surface, stretching): (Rectangle<i32, Physical>, Rectangle<i32, Physical>, bool),
) -> Vec<OutputElement> {
    let mut drawn = if stretching {
        stretched(canvas, resources, renderer, root, spot, own_scale, painting)
    } else {
        built(
            canvas,
            resources,
            renderer,
            root,
            spot,
            painting,
            (bounds, surface),
        )
    };
    if let Some(shape) = painting.shape {
        drawn = cut_to(canvas, renderer, drawn, (shape, spot), bounds);
    } else {
        canvas.pictures.shaped.clear();
    }
    if spot.alpha < 1.0 && !stretching {
        drawn = faded(canvas, renderer, drawn, spot.alpha, bounds, painting.now);
    }
    drawn.reverse();
    for element in &mut drawn {
        element.clip_to(surface);
    }
    drawn
}

fn refresh_marks(canvas: &mut Model, spot: Spot) {
    if let Some(gauge) = canvas.gauge.as_mut() {
        gauge.placed = Some(spot.exact(gauge.rect));
    }
    if let Some(tint) = canvas.tint.as_mut() {
        tint.placed = Some(spot.exact(tint.rect));
    }
}

fn rect_bits<Kind>(rect: Rectangle<f64, Kind>) -> [u64; 4] {
    [
        rect.loc.x.to_bits(),
        rect.loc.y.to_bits(),
        rect.size.w.to_bits(),
        rect.size.h.to_bits(),
    ]
}

fn shape_bits(shape: Option<(Rectangle<f64, Physical>, Radii)>) -> Option<([u64; 4], [u64; 4])> {
    shape.map(|(rect, radii)| {
        (
            rect_bits(rect),
            [
                radii.top_left.to_bits(),
                radii.top_right.to_bits(),
                radii.bottom_right.to_bits(),
                radii.bottom_left.to_bits(),
            ],
        )
    })
}

fn elements_key(
    canvas: &Model,
    resources: &Resources,
    renderer: &Renderer,
    (root, spot, painting): (NodeId, Spot, Painting<'_>),
    (bounds, surface): (Rectangle<i32, Physical>, Rectangle<i32, Physical>),
) -> ElementsKey {
    let root_changed = canvas
        .tree
        .get(root)
        .map_or(0, meridian_canvas::Node::changed);
    ElementsKey {
        root,
        root_changed,
        resources: resources.changes(),
        icons: painting.icons.changes(),
        glyphs: painting.glyphs.changes(),
        hinting: painting.glyphs.hinting(),
        origin: (spot.origin.x.to_bits(), spot.origin.y.to_bits()),
        scale: (spot.scale.x.to_bits(), spot.scale.y.to_bits()),
        alpha: spot.alpha.to_bits(),
        bounds,
        surface,
        target: *painting.target,
        display: painting.display,
        shape: shape_bits(painting.shape),
        simple_corners: renderer.simple_corners,
        floor: canvas.floor,
        gauge: canvas.gauge.map(|marked| rect_bits(marked.rect)),
        tint: canvas.tint.map(|marked| rect_bits(marked.rect)),
    }
}

fn premultiplied(color: [f32; 4], painting: Painting<'_>) -> [f32; 4] {
    painting.target.color(crate::svg::premultiplied(color))
}
