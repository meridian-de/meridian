//! A canvas' tree drawn as elements: each node placed by the groups above
//! it, at the output's own scale, with its animations where they are.

mod layer;
pub mod model;
mod reach;
mod shapes;
mod spinner;

use std::{cell::RefCell, time::Instant};

use glam::{Mat3, Vec2};
use meridian_canvas::{
    Cap, Channel, Contrast as CanvasContrast, FillRule, Filter, Glass, Group, Icon, Image, Join,
    NodeData, NodeId, Paint, Path, PathElement, Rect, Rectangle as Filled, Shadow, Sticky, Stroke,
    Text, limits,
};
use meridian_vulkan::{Renderer, Texture};
use tiny_skia_path::{LineCap, LineJoin, PathBuilder, PathSegment, PathStroker, StrokeDash};

use self::{
    layer::{Cast, Look},
    model::{Model, PICTURES_KEPT_FOR, Resources, Sight},
    reach::Reach,
    shapes::{Outlined, Shape},
};
pub use self::{
    layer::{Layer, Layers},
    shapes::Shapes,
};
use super::{
    OutputElement,
    glass::{Contrast, Placed},
    icon::Icons,
    raster::{Outline, Rasterizer, Rule, extent},
    rounded::{Radii, RoundedRect, shaped, unit_space},
    target::Target,
    text::{Glyphs, Run, drawn as glyphs_drawn, piece},
};
use crate::{
    geometry::{Buffer, Logical, Physical, Point, Rectangle, Scale},
    gpu::programs::{blocks, box_shadow, masked, palette, symbolic, turned},
    scene::{self, Draw, Element, Id, Input, Sampled},
};

/// Deviations past which a blur leaves less than a byte of alpha, as
/// `box_shadow.frag` has it.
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

#[derive(Debug, Clone, Copy)]
struct Placing {
    offset: (f64, f64),
    scale: (f64, f64),
}

impl Placing {
    fn within(&self, group: &Group) -> Self {
        let max_scale = f64::from(meridian_canvas::limits::SCALE);
        Self {
            offset: (
                self.offset.0 + f64::from(group.translation.x) * self.scale.0,
                self.offset.1 + f64::from(group.translation.y) * self.scale.1,
            ),
            scale: (
                (self.scale.0 * f64::from(group.scale.x)).min(max_scale),
                (self.scale.1 * f64::from(group.scale.y)).min(max_scale),
            ),
        }
    }

    fn at(&self, x: f32, y: f32) -> (f64, f64) {
        (
            self.offset.0 + f64::from(x) * self.scale.0,
            self.offset.1 + f64::from(y) * self.scale.1,
        )
    }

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

#[derive(Debug, Clone, Copy)]
struct Resize {
    times: (f64, f64),
    by: (f64, f64),
    logical: (f64, f64),
}

impl Resize {
    fn between(from: Placing, to: Placing, spot: Spot) -> Option<Self> {
        let positive_finite = |value: f64| value > 0.0 && value.is_finite();
        if !positive_finite(from.scale.0)
            || !positive_finite(from.scale.1)
            || !to.scale.0.is_finite()
            || !to.scale.1.is_finite()
        {
            return None;
        }
        let times = (to.scale.0 / from.scale.0, to.scale.1 / from.scale.1);
        if !times.0.is_finite() || !times.1.is_finite() {
            return None;
        }
        let logical = (
            to.offset.0 - times.0 * from.offset.0,
            to.offset.1 - times.1 * from.offset.1,
        );
        Some(Self {
            times,
            by: (
                spot.origin.x * (1.0 - times.0) + spot.scale.x * logical.0,
                spot.origin.y * (1.0 - times.1) + spot.scale.y * logical.1,
            ),
            logical,
        })
    }

    fn exact(&self, rect: Rectangle<f64, Physical>) -> Rectangle<f64, Physical> {
        Rectangle::new(
            (
                rect.loc.x * self.times.0 + self.by.0,
                rect.loc.y * self.times.1 + self.by.1,
            )
                .into(),
            (rect.size.w * self.times.0, rect.size.h * self.times.1).into(),
        )
    }

    fn physical(&self, rect: Rectangle<i32, Physical>) -> Rectangle<i32, Physical> {
        let exact = self.exact(rect.to_f64());
        let loc = exact.loc.to_i32_round();
        let end = (exact.loc + exact.size).to_i32_round();
        Rectangle::new(loc, (end - loc).to_size())
    }

    fn pane(&self, pane: &mut GlassPane) {
        let least = self.times.0.min(self.times.1);
        pane.placed.rect = self.exact(pane.placed.rect);
        pane.placed.radii = pane.placed.radii.map(|radius| radius * least);
        pane.placed.fade *= self.times.1;
        pane.placed.scale *= least;
        let rect = pane.shape.rect.to_f64();
        pane.shape.rect = Rectangle::<f64, Logical>::new(
            (
                rect.loc.x * self.times.0 + self.logical.0,
                rect.loc.y * self.times.1 + self.logical.1,
            )
                .into(),
            (rect.size.w * self.times.0, rect.size.h * self.times.1).into(),
        )
        .to_i32_round();
        pane.shape.radii = pane
            .shape
            .radii
            .map(|radius| (f64::from(radius) * least).round() as i32);
    }
}

#[derive(Debug, Clone, Copy)]
struct Turn {
    degrees: f64,
    pivot: (f64, f64),
}

impl Turn {
    fn of(self, element: OutputElement) -> OutputElement {
        let Draw::Texture(sampled) = &element.draw else {
            return element;
        };
        let geometry = element.geometry.to_f64();
        let (sin, cos) = self.degrees.to_radians().sin_cos();
        let (px, py) = self.pivot;
        let turned = |x: f64, y: f64| {
            let (dx, dy) = (x - px, y - py);
            (px + dx * cos - dy * sin, py + dx * sin + dy * cos)
        };
        let (left, top) = (geometry.loc.x, geometry.loc.y);
        let (right, bottom) = (left + geometry.size.w, top + geometry.size.h);
        let corners = [
            turned(left, top),
            turned(right, top),
            turned(right, bottom),
            turned(left, bottom),
        ];
        let least =
            |pick: fn(&(f64, f64)) -> f64| corners.iter().map(pick).fold(f64::MAX, f64::min);
        let most = |pick: fn(&(f64, f64)) -> f64| corners.iter().map(pick).fold(f64::MIN, f64::max);
        let (x0, y0) = (least(|c| c.0).floor(), least(|c| c.1).floor());
        let (x1, y1) = (most(|c| c.0).ceil(), most(|c| c.1).ceil());
        let covered = Rectangle::<i32, Physical>::new(
            (x0 as i32, y0 as i32).into(),
            ((x1 - x0) as i32, (y1 - y0) as i32).into(),
        );
        if covered.is_empty() || geometry.size.w <= 0.0 || geometry.size.h <= 0.0 {
            return element;
        }
        // Its texture's pixels a pixel of the output across and down.
        let per = (
            sampled.src.size.w / geometry.size.w,
            sampled.src.size.h / geometry.size.h,
        );
        let src = Rectangle::new(
            (
                sampled.src.loc.x + (x0 - left) * per.0,
                sampled.src.loc.y + (y0 - top) * per.1,
            )
                .into(),
            ((x1 - x0) * per.0, (y1 - y0) * per.1).into(),
        );
        let shown = Sampled {
            src,
            ..sampled.clone()
        };
        let (width, height) = sampled.image.size();
        // From where a pixel is drawn to where it shows of the picture: its
        // texture coordinates over what it covers to its place on the
        // output, turned back about the pivot, to its place on the picture,
        // and on to the picture's texture coordinates.
        let back = Mat3::from_translation(Vec2::new(px as f32, py as f32))
            * Mat3::from_angle(-self.degrees.to_radians() as f32)
            * Mat3::from_translation(Vec2::new(-px as f32, -py as f32));
        let turn = scene::sampling_matrix(sampled, element.geometry.size)
            * Mat3::from_translation(Vec2::new(-left as f32, -top as f32))
            * back
            * Mat3::from_translation(Vec2::new(x0 as f32, y0 as f32))
            * scene::sampling_matrix(&shown, covered.size).inverse();
        let bounds = [
            sampled.src.loc.x as f32,
            sampled.src.loc.y as f32,
            (sampled.src.loc.x + sampled.src.size.w) as f32,
            (sampled.src.loc.y + sampled.src.size.h) as f32,
        ];
        let draw = Draw::effect(
            &turned::SHADER,
            &turned::Params {
                turn: turn.to_cols_array_2d(),
                bounds,
                size: [width as f32, height as f32],
            },
            Input::Texture(shown),
        );
        Element {
            geometry: covered,
            draw,
            opaque: Vec::new(),
            hole: None,
            // A change anywhere in the picture may show anywhere it covers.
            reach: covered.size.w.max(covered.size.h),
            ..element
        }
    }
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
    // One picture stretched, it is cut as a buffer is, not drawn again.
    if let Some(shape) = painting.shape.filter(|(_, radii)| !radii.is_square())
        && !stretching
    {
        drawn = cut_to(canvas, renderer, drawn, (shape, spot), bounds);
    }
    if spot.alpha < 1.0 && !stretching {
        canvas.pictures.faded_used = Some(painting.now);
        drawn = faded(canvas, renderer, drawn, spot.alpha, bounds);
    }
    drawn.reverse();
    for element in &mut drawn {
        element.clip_to(surface);
    }
    drawn
}

fn whole(canvas: &Model) -> Rectangle<f64, Logical> {
    let (width, height) = canvas.tree.size();
    Rectangle::from_size((f64::from(width), f64::from(height)).into())
}

fn built(
    canvas: &mut Model,
    resources: &Resources,
    renderer: &mut Renderer,
    root: NodeId,
    spot: Spot,
    painting: Painting<'_>,
    (bounds, surface): (Rectangle<i32, Physical>, Rectangle<i32, Physical>),
) -> Vec<OutputElement> {
    let mut layers = std::mem::take(&mut canvas.pictures.layers);
    let mut shapes = std::mem::take(&mut canvas.pictures.shapes);
    let mut building = Building {
        canvas,
        resources,
        layers: &mut layers,
        shapes: &mut shapes,
        glass: Vec::new(),
        renderer,
        spot,
        painting,
        bounds,
        surface,
        spinning: false,
        cuts: Vec::new(),
        clips: Vec::new(),
        stuck: Vec::new(),
        reach: Reach::new(canvas, painting.now),
    };
    let whole = Placing {
        offset: (0.0, 0.0),
        scale: (1.0, 1.0),
    };
    let mut drawn = Vec::new();
    building.node(root, whole, 1, &mut drawn);
    building.rasterize();
    let glass = std::mem::take(&mut building.glass);
    let spinning = building.spinning;
    layers.let_go(painting.now, PICTURES_KEPT_FOR);
    canvas.pictures.layers = layers;
    shapes.keep_drawn();
    canvas.pictures.shapes = shapes;
    if let Some(gauge) = canvas.gauge.as_mut() {
        gauge.placed = Some(spot.exact(gauge.rect));
    }
    if let Some(tint) = canvas.tint.as_mut() {
        tint.placed = Some(spot.exact(tint.rect));
    }
    if !glass.is_empty() || canvas.gauge.is_some() || canvas.tint.is_some() {
        // What is behind the canvas starts under its floor. Its panes stay
        // where they are among what it draws: glass blurs what is under it.
        drawn.insert(0, marker(canvas.floor, surface.loc));
    }
    canvas.glass = glass;
    canvas.spinning = spinning;
    drawn
}

fn stretched(
    canvas: &mut Model,
    resources: &Resources,
    renderer: &mut Renderer,
    root: NodeId,
    spot: Spot,
    own_scale: Scale<f64>,
    painting: Painting<'_>,
) -> Vec<OutputElement> {
    let stretch = painting.stretch;
    // Drawn from the picture's own top left, for the picture to stay as it
    // is while it moves, at the canonical unstretched scale so tile cache
    // keys do not drift by floating-point rounding across stretch values.
    let own = Spot {
        origin: Point::default(),
        scale: own_scale,
        alpha: 1.0,
    };
    let unstretched = Painting {
        area: None,
        shape: None,
        stretch: Scale::from(1.0),
        ..painting
    };
    let all = own.physical(whole(canvas));
    let drawn = built(
        canvas,
        resources,
        renderer,
        root,
        own,
        unstretched,
        (all, all),
    );
    let floor = canvas.floor;
    let runs = runs(drawn, |element| {
        element.id == floor || canvas.glass.iter().any(|pane| pane.id == element.id)
    });
    let resize = Resize {
        times: (stretch.x, stretch.y),
        by: (spot.origin.x, spot.origin.y),
        logical: (0.0, 0.0),
    };
    let least = stretch.x.min(stretch.y);
    for pane in &mut canvas.glass {
        pane.placed.rect = resize.exact(pane.placed.rect);
        pane.placed.radii = pane.placed.radii.map(|radius| radius * least);
        pane.placed.fade *= stretch.y;
        pane.placed.scale *= least;
    }
    let margin = crate::scene::texel_margin((stretch.x, stretch.y));
    let look = Look {
        clip: None,
        blur: (0.0, 0.0),
        brightness: 1.0,
        saturation: 1.0,
        shadows: Vec::new(),
        fade: [0.0; 4],
        opacity: 1.0,
    };
    canvas.pictures.stretched_used = Some(painting.now);
    canvas
        .pictures
        .stretched
        .resize_with(runs.len(), Layer::default);
    let mut kept = Vec::new();
    for ((mut inner, mark), layer) in runs.into_iter().zip(&mut canvas.pictures.stretched) {
        let opaque: Vec<_> = inner
            .iter()
            .flat_map(|element| element.opaque.iter())
            .filter(|_| spot.alpha >= 1.0)
            .filter_map(|&rect| crate::scene::opaque_within(resize.exact(rect.to_f64()), margin))
            .collect();
        inner.reverse();
        match layer.elements(renderer, inner, &look, (all, true), "stretched canvas") {
            Ok(mut elements) => {
                elements.reverse();
                for element in &mut elements {
                    element.geometry = resize.physical(element.geometry);
                    element.clip = element.clip.map(|clip| resize.physical(clip));
                    element.alpha *= spot.alpha;
                    element.opaque = opaque
                        .iter()
                        .filter_map(|rect| rect.intersection(element.geometry))
                        .collect();
                }
                kept.extend(elements);
            }
            Err(error) => {
                tracing::warn!("cannot draw a canvas stretched as one picture: {error}");
            }
        }
        if let Some(mut mark) = mark {
            // Cut as the group it is in was, where it is drawn unstretched.
            mark.geometry = resize.physical(mark.geometry);
            mark.clip = mark.clip.map(|clip| resize.physical(clip));
            mark.alpha *= spot.alpha;
            if spot.alpha < 1.0 {
                mark.opaque.clear();
            }
            kept.push(mark);
        }
    }
    kept
}

/// `drawn`, bottom first, faded to `alpha` as one picture, for what
/// overlaps within it not to show through: drawn into it only where it
/// changed, so a fade costs a picture a frame. Its glass fades on its own,
/// between the picture of what is under each pane and of what is over it.
fn faded(
    canvas: &mut Model,
    renderer: &mut Renderer,
    drawn: Vec<OutputElement>,
    alpha: f32,
    bounds: Rectangle<i32, Physical>,
) -> Vec<OutputElement> {
    let floor = canvas.floor;
    let runs = runs(drawn, |element| {
        element.id == floor || canvas.glass.iter().any(|pane| pane.id == element.id)
    });
    let look = Look {
        clip: None,
        blur: (0.0, 0.0),
        brightness: 1.0,
        saturation: 1.0,
        shadows: Vec::new(),
        fade: [0.0; 4],
        opacity: alpha,
    };
    canvas
        .pictures
        .faded
        .resize_with(runs.len(), Layer::default);
    let mut kept = Vec::new();
    for ((mut inner, mark), layer) in runs.into_iter().zip(&mut canvas.pictures.faded) {
        inner.reverse();
        match layer.elements(renderer, inner, &look, (bounds, false), "faded canvas") {
            Ok(mut elements) => {
                elements.reverse();
                kept.extend(elements);
            }
            Err(error) => tracing::warn!("cannot fade a canvas as one picture: {error}"),
        }
        if let Some(mut mark) = mark {
            mark.alpha *= alpha;
            mark.opaque.clear();
            kept.push(mark);
        }
    }
    kept
}

#[derive(Default)]
struct Over {
    tiles: Option<(Point<i32, Physical>, Rectangle<i32, Physical>)>,
    source: Option<layer::Source>,
    kept: Option<[f32; 4]>,
    within: Option<Rectangle<i32, Physical>>,
}

type Clipped = (f64, Rectangle<i32, Physical>);

struct Building<'a, 'b> {
    canvas: &'a Model,
    resources: &'a Resources,
    layers: &'a mut Layers,
    shapes: &'a mut Shapes,
    glass: Vec<GlassPane>,
    renderer: &'a mut Renderer,
    spot: Spot,
    painting: Painting<'b>,
    bounds: Rectangle<i32, Physical>,
    surface: Rectangle<i32, Physical>,
    spinning: bool,
    cuts: Vec<Rectangle<i32, Physical>>,
    clips: Vec<Clipped>,
    stuck: Vec<(Id, usize)>,
    reach: Reach<'a>,
}

impl Building<'_, '_> {
    fn node(&mut self, id: NodeId, placing: Placing, depth: usize, drawn: &mut Vec<OutputElement>) {
        let canvas = self.canvas;
        let Ok(node) = canvas.tree.get(id) else {
            return;
        };
        let ids = node.attached.ids;
        let (spot, painting) = (self.spot, self.painting);
        match &*self.canvas.shown(id, &node.data, painting.now) {
            NodeData::Group(group) if group.sticky.is_some() => {
                // It shows wherever the clip it keeps in sight in does, over
                // what is drawn in tiles kept there.
                let shown_bounds = self.bounds;
                let sticks_in = self.sticks_in();
                if let Some(at) = sticks_in {
                    self.bounds = self.clips[at].1;
                }
                let first = drawn.len();
                self.group(id, group, placing, depth, drawn);
                if let Some(at) = sticks_in {
                    self.stuck
                        .extend(drawn[first..].iter().map(|element| (element.id, at)));
                }
                self.bounds = shown_bounds;
            }
            NodeData::Group(group) => self.group(id, group, placing, depth, drawn),
            NodeData::Rectangle(filled) => rectangle(drawn, ids, filled, placing, spot, painting),
            NodeData::Image(image) => {
                drawn.extend(picture(self.resources, ids[0], image, placing, spot));
            }
            NodeData::Shadow(shadow) => {
                drawn.extend(cast(ids[0], shadow, placing, spot, painting));
            }
            NodeData::Glass(glass) => {
                if let Some(pane) = pane(ids[0], glass, placing, spot) {
                    drawn.push(marker(pane.id, pane.placed.rect.loc.to_i32_round()));
                    self.glass.push(pane);
                }
            }
            NodeData::Text(text) => self.text(id, &node.attached.runs, text, placing, drawn),
            NodeData::Path(path) => self.path(id, ids[0], path, placing, drawn),
            NodeData::Icon(icon) => drawn.extend(self.icon(ids[0], icon, placing)),
            NodeData::Spinner(spinning) => {
                let clock = canvas
                    .spinners
                    .get(&id)
                    .copied()
                    .unwrap_or_else(|| spinner::SpinnerClock::start(painting.now));
                let element = spinner::element(
                    ids[0],
                    spinning,
                    clock,
                    canvas.pace,
                    placing,
                    spot,
                    painting,
                );
                self.spinning |= element.is_some();
                drawn.extend(element);
            }
        }
    }

    /// Where what is in a group goes at the scale it is seen at rest, and
    /// from there to where it shows, while its scale is on its way: where it
    /// comes to rest, or where it started when it fades away as it goes, so
    /// that it is rasterized at a stable resting size instead of a transient
    /// intermediate scale, and a picture drawn as it came is
    /// taken up again as it goes.
    fn resize(&self, id: NodeId, group: &Group, placing: Placing) -> Option<(Placing, Resize)> {
        let [from_x, from_y, ..] = self.canvas.started_from(id, Channel::Scale)?;
        let NodeData::Group(rest) = &self.canvas.tree.get(id).ok()?.data else {
            return None;
        };
        if rest.scale == group.scale {
            return None;
        }
        let mut seen = rest.clone();
        if rest.opacity <= 0.0 {
            (seen.scale.x, seen.scale.y) = (from_x, from_y);
            if let Some([x, y, ..]) = self.canvas.started_from(id, Channel::Translation) {
                (seen.translation.x, seen.translation.y) = (x, y);
            }
        }
        if seen.scale.x <= 0.0 || seen.scale.y <= 0.0 {
            return None;
        }
        let seen = placing.within(&seen);
        let resize = Resize::between(seen, placing.within(group), self.spot)?;
        Some((seen, resize))
    }

    fn placed(
        &self,
        group: &Group,
        placing: Placing,
        resize: Option<(Placing, Resize)>,
        turned: bool,
    ) -> (Placing, Rectangle<i32, Physical>) {
        if let Some((rest, _)) = resize {
            (rest, self.surface)
        } else if turned {
            (self.spot.snapped(placing.within(group)), self.surface)
        } else {
            let within = self.kept_in_sight(placing.within(group), group.sticky, placing);
            (self.spot.snapped(within), self.bounds)
        }
    }

    fn turn(&self, group: &Group, placing: Placing) -> Option<Turn> {
        if group.turn == 0.0 {
            return None;
        }
        let (x, y) = placing.within(group).at(group.pivot.x, group.pivot.y);
        Some(Turn {
            degrees: f64::from(group.turn),
            pivot: (
                self.spot.origin.x + x * self.spot.scale.x,
                self.spot.origin.y + y * self.spot.scale.y,
            ),
        })
    }

    fn icon(&self, id: Id, icon: &Icon, placing: Placing) -> Option<OutputElement> {
        let rect = placing.rect(icon.rect);
        let geometry = self.spot.physical(rect);
        if geometry.is_empty() {
            return None;
        }
        let painting = self.painting;
        // Drawn as large as it is, wherever it lies across pixels, so as not
        // to be drawn again a pixel larger as it moves.
        let drawing = super::icon::icon_pixels(self.spot.exact(rect).size, self.spot.scale.x);
        let found = painting.icons.icon(&icon.names, drawing)?;
        let (width, height) = found.texture.size();
        let sampled = Sampled {
            image: found.texture,
            src: Rectangle::from_size((f64::from(width), f64::from(height)).into()),
            transform: crate::geometry::Transform::Normal,
            content: None,
        };
        let draw = if found.symbolic {
            let [foreground, success, warning, error] =
                icon.palette.map(|color| premultiplied(color, painting));
            let params = palette::Params {
                foreground,
                success,
                warning,
                error,
            };
            Draw::effect(&palette::SHADER, &params, Input::Texture(sampled))
        } else {
            Draw::Texture(sampled)
        };
        Some(Element::new(id, geometry, draw))
    }

    fn path(
        &mut self,
        id: NodeId,
        element: Id,
        path: &Path,
        placing: Placing,
        drawn: &mut Vec<OutputElement>,
    ) {
        let color = match &path.paint {
            Paint::Fill { color, .. } => *color,
            Paint::Stroke(stroke) => stroke.color,
        };
        if color[3] <= 0.0 {
            return;
        }
        let (spot, painting) = (self.spot, self.painting);
        let at = (
            spot.origin.x + placing.offset.0 * spot.scale.x,
            spot.origin.y + placing.offset.1 * spot.scale.y,
        );
        let base = Point::<i32, Physical>::from((at.0.floor() as i32, at.1.floor() as i32));
        let placed = [
            placing.scale.0 * spot.scale.x,
            placing.scale.1 * spot.scale.y,
            at.0 - at.0.floor(),
            at.1 - at.1.floor(),
        ];
        let shape = Shape::Path {
            elements: &path.elements,
            paint: &path.paint,
            placed,
        };
        let coverage = self.shapes.coverage(
            self.renderer,
            &mut painting.raster.borrow_mut(),
            ((id, 0), shape),
            from_base(self.bounds, base),
            || outlined(path, placed),
        );
        match coverage {
            Ok(Some((texture, shown))) => drawn.push(masked_by(
                element,
                texture,
                to_base(shown, base),
                premultiplied(color, painting),
            )),
            Ok(None) => {}
            Err(error) => tracing::warn!("cannot rasterize a canvas path: {error}"),
        }
    }

    fn text(
        &mut self,
        id: NodeId,
        runs: &RefCell<Vec<Id>>,
        text: &Text,
        placing: Placing,
        drawn: &mut Vec<OutputElement>,
    ) {
        let Some(face) = self.resources.font(text.font).cloned() else {
            return;
        };
        if text.color[3] <= 0.0 {
            return;
        }
        let (spot, painting) = (self.spot, self.painting);
        let across = placing.scale.0 * spot.scale.x;
        let down = placing.scale.1 * spot.scale.y;
        let run = Run {
            foreground: text.color,
            face: &face,
            ppem: f64::from(text.size) * down,
            stretch: across / down,
        };
        let pens = text.glyphs.iter().map(|glyph| {
            let at = placing.at(
                text.origin.x + glyph.offset.x,
                text.origin.y + glyph.offset.y,
            );
            let pen = Point::from((
                spot.origin.x + at.0 * spot.scale.x,
                spot.origin.y + at.1 * spot.scale.y,
            ));
            (glyph.id, pen)
        });
        let glyphs = painting.glyphs;
        let (placed, large) = match glyphs.place(self.renderer, run, pens, self.bounds) {
            Ok(placed) => placed,
            Err(error) => {
                tracing::warn!("cannot place a canvas text's glyphs: {error}");
                return;
            }
        };
        let color = premultiplied(text.color, painting);
        let mut runs = runs.borrow_mut();
        let mut count = glyphs_drawn(&placed, color, &mut runs, drawn);
        for (at, glyph) in (0..).zip(&large) {
            let base = glyph.place.loc;
            let coverage = self.shapes.coverage(
                self.renderer,
                &mut painting.raster.borrow_mut(),
                ((id, at), Shape::Glyph(glyph.key)),
                from_base(self.bounds, base),
                || {
                    let lines = glyphs.outline(&face, glyph);
                    Some((Rectangle::from_size(glyph.place.size), lines, Rule::NonZero))
                },
            );
            match coverage {
                Ok(Some((texture, shown))) => {
                    let element = piece(&mut runs, count);
                    count += 1;
                    drawn.push(masked_by(element, texture, to_base(shown, base), color));
                }
                Ok(None) => {}
                Err(error) => tracing::warn!("cannot rasterize a large glyph: {error}"),
            }
        }
    }

    fn rasterize(&mut self) {
        let painting = self.painting;
        if let Err(error) = painting
            .glyphs
            .flush(self.renderer, &mut painting.raster.borrow_mut())
        {
            tracing::warn!("cannot rasterize a canvas text's glyphs: {error}");
        }
    }

    fn children(
        &mut self,
        children: &[NodeId],
        placed: Placing,
        (depth, within, clip): (usize, Option<Rectangle<i32, Physical>>, Option<Clipped>),
        drawn: &mut Vec<OutputElement>,
    ) -> bool {
        let clips = self.clips.len();
        self.clips.extend(clip);
        let panes = self.glass.len();
        let spinning = std::mem::take(&mut self.spinning);
        let shown_bounds = self.bounds;
        // With nothing of it to draw, the sticky groups in it are drawn all
        // the same: they show in the bounds of the clip they keep in sight
        // in, over its tiles, wherever they lie.
        self.bounds = within.unwrap_or_default();
        for &child in children {
            if self.within_bounds(child, placed) || self.reach.sticks(child) {
                self.node(child, placed, depth + 1, drawn);
            }
        }
        self.bounds = shown_bounds;
        self.clips.truncate(clips);
        let held = self.glass.len() == panes && !self.spinning;
        self.spinning |= spinning;
        held
    }

    fn over(
        &mut self,
        id: NodeId,
        group: &Group,
        placed: Placing,
        cut: Option<Rectangle<i32, Physical>>,
        (bounds, unscaled): (Rectangle<i32, Physical>, bool),
    ) -> Over {
        let canvas = self.canvas;
        let Ok(node) = canvas.tree.get(id) else {
            return Over::default();
        };
        // Pictured in tiles, what is in it may show anywhere the tiles that
        // show reach, and is drawn that far: else what is at the edge of
        // what shows would change as it moves, and every tile it is in.
        let widest = group.clip.map_or([0.0; 4], |clip| {
            [clip.fade.x, clip.fade.x, clip.fade.y, clip.fade.y]
        });
        let widest = look(group, placed, self.spot, self.painting, widest);
        let tiles = (unscaled && widest.cut_only())
            .then(|| self.tiles_origin(node.children(), placed))
            .zip(cut)
            .map(|(origin, cut)| (origin.unwrap_or(cut.loc), cut));
        // Its tiles drawn from what it still is, what is in it is drawn only
        // where tiles come into sight, and fades as it did.
        let source = tiles
            .filter(|_| !self.reach.moves(id))
            .map(|_| self.source(node.changed(), placed));
        // Only a group without glass, pictured in one run, keeps its tiles.
        let kept = source.zip(tiles).and_then(|(source, (origin, cut))| {
            let layer = self.layers.of(id, 0, self.painting.now);
            Some((
                layer.kept_from(&source)?,
                layer.missing(origin, cut, bounds),
            ))
        });
        // What its blur and shadows spread into sight is drawn too.
        let within = match &kept {
            Some((_, missing)) => missing.iter().copied().reduce(Rectangle::merge),
            None if bounds.is_empty() => None,
            None => Some(
                tiles
                    .and_then(|(origin, cut)| layer::tiles_cover(origin, cut, bounds))
                    .unwrap_or_else(|| crate::glass::grown(bounds, widest.spill())),
            ),
        };
        Over {
            tiles,
            source,
            kept: kept.map(|(fade, _)| fade),
            within,
        }
    }

    fn source(&self, changed: u64, placed: Placing) -> layer::Source {
        let painting = self.painting;
        layer::Source {
            changed,
            resources: self.resources.changes(),
            icons: painting.icons.changes(),
            hinting: painting.glyphs.hinting(),
            scale: (
                placed.scale.0 * self.spot.scale.x,
                placed.scale.1 * self.spot.scale.y,
            ),
            within_pixel: (self.spot.origin.x.fract(), self.spot.origin.y.fract()),
            target: *painting.target,
            display: painting.display,
            simple_corners: self.renderer.simple_corners,
        }
    }

    fn within_bounds(&self, id: NodeId, placing: Placing) -> bool {
        if self.bounds.is_empty() {
            return false;
        }
        if placing.scale.0 <= 0.0 || placing.scale.1 <= 0.0 {
            return true;
        }
        self.reach.of(id).is_some_and(|reach| {
            let shown = self.spot.exact(placing.rect(reach));
            shown.overlaps(crate::glass::grown(self.bounds, 1).to_f64())
        })
    }

    fn tiles_origin(&self, children: &[NodeId], placing: Placing) -> Option<Point<i32, Physical>> {
        let &[id] = children else {
            return None;
        };
        let node = self.canvas.tree.get(id).ok()?;
        let shown = self.canvas.shown(id, &node.data, self.painting.now);
        let NodeData::Group(group) = &*shown else {
            return None;
        };
        let placed = self.spot.snapped(placing.within(group));
        Some(self.spot.physical(placed.rect(Rect::default())).loc)
    }

    #[expect(
        clippy::too_many_lines,
        reason = "a group's clip, children, fade and picture, in the order they are drawn"
    )]
    fn group(
        &mut self,
        id: NodeId,
        group: &Group,
        placing: Placing,
        depth: usize,
        drawn: &mut Vec<OutputElement>,
    ) {
        if depth > limits::DEPTH || group.opacity <= 0.0 {
            return;
        }
        let Ok(node) = self.canvas.tree.get(id) else {
            return;
        };
        // While it is scaled on its way, what is in it is drawn once at the
        // scale it goes to, and that picture scaled: text and paths drawn
        // afresh at each scale would be rasterized again every frame.
        let resize = self.resize(id, group, placing);
        let turn = self.turn(group, placing);
        let (placed, bounds) = self.placed(group, placing, resize, turn.is_some());
        // Drawn into one picture whole, to be scaled or turned.
        let whole = resize.is_some() || turn.is_some();
        let cut = group
            .clip
            .map(|clip| (clip, self.spot.physical(placed.rect(clip.rect))));
        let Over {
            tiles,
            source,
            kept,
            within,
        } = self.over(
            id,
            group,
            placed,
            cut.map(|(_, cut)| cut),
            (bounds, resize.is_none()),
        );
        let panes_before = self.glass.len();
        // What is in it goes straight into `drawn`, so that an element is
        // not copied again at every group above it.
        let (first, cuts) = (drawn.len(), self.cuts.len());
        let (stuck_before, clips) = (self.stuck.len(), self.clips.len());
        let clip = cut.map(|(clip, _)| (placed.rect(clip.rect).loc.y, bounds));
        let held = self.children(node.children(), placed, (depth, within, clip), drawn);
        let cut_to = cut.map(|(_, cut)| cut);
        let stuck = self.take_stuck(drawn, (first, stuck_before, clips), cut_to, group.opacity);
        if let Some((_, resize)) = resize {
            for pane in &mut self.glass[panes_before..] {
                resize.pane(pane);
            }
        }
        let mut fade = [0.0; 4];
        if let Some(faded) = kept {
            fade = faded;
        } else if let Some((clip, cut)) = cut {
            let widths = (
                f64::from(clip.fade.x) * placed.scale.0 * self.spot.scale.x,
                f64::from(clip.fade.y) * placed.scale.1 * self.spot.scale.y,
            );
            fade = faded_sides(&drawn[first..], &self.cuts[cuts..], cut, widths);
        }
        let look = look(group, placed, self.spot, self.painting, fade);
        let pictured = !whole && look.cut_only();
        if let Some((_, cut)) = cut {
            // Tiles are cut as they are shown, and hold what is in them
            // whole; glass under them is cut square with them.
            for element in &mut drawn[first..] {
                if !pictured || self.glass.iter().any(|pane| pane.id == element.id) {
                    element.clip_to(cut);
                }
            }
        }
        self.cuts.truncate(cuts);
        self.cuts.extend(cut.map(|(_, cut)| cut));
        let direct = !whole
            && look.plain()
            && self.fades_directly(
                group.opacity,
                node.children(),
                &drawn[first..],
                self.glass.len() > panes_before,
            );
        if direct {
            if group.opacity < 1.0 {
                for element in &mut drawn[first..] {
                    element.alpha *= group.opacity;
                    element.opaque.clear();
                }
            }
            drawn.extend(stuck);
            return;
        }
        // Glass blurs what is under it, which a picture of the group that
        // held what is over it too would hide: what is in it is pictured in
        // runs, each pane between what is under it and what is over it,
        // faded and cut square with the group. Its shadows are cast from
        // the lowest run that draws anything.
        let runs = runs(drawn.drain(first..).collect(), |element| {
            self.glass.iter().any(|pane| pane.id == element.id)
        });
        let casting = runs.iter().position(|(inner, _)| !inner.is_empty());
        let tiled = tiles
            .filter(|_| pictured)
            .map(|(origin, _)| (origin, source.filter(|_| held)));
        let moved = (resize.map(|(_, resize)| resize), turn);
        self.rasterize();
        for (run, (mut inner, pane)) in runs.into_iter().enumerate() {
            inner.reverse();
            let look = if Some(run) == casting {
                look.clone()
            } else {
                Look {
                    shadows: Vec::new(),
                    ..look.clone()
                }
            };
            drawn.extend(self.picture((id, run), inner, &look, tiled.as_ref(), bounds, moved));
            if let Some(mut pane) = pane {
                pane.alpha *= group.opacity;
                if let Some(resize) = moved.0 {
                    pane.geometry = resize.physical(pane.geometry);
                }
                drawn.push(pane);
            }
        }
        drawn.extend(stuck);
    }

    fn fades_directly(
        &self,
        opacity: f32,
        children: &[NodeId],
        drawn: &[OutputElement],
        has_glass: bool,
    ) -> bool {
        if opacity >= 1.0 {
            return true;
        }
        if has_glass {
            return false;
        }
        if children.len() == 1
            && matches!(
                self.canvas.tree.get(children[0]).map(|child| &child.data),
                Ok(NodeData::Text(_))
            )
        {
            return true;
        }
        !elements_overlap(drawn)
    }

    fn take_stuck(
        &mut self,
        drawn: &mut Vec<OutputElement>,
        (first, stuck_before, at): (usize, usize, usize),
        cut: Option<Rectangle<i32, Physical>>,
        opacity: f32,
    ) -> Vec<OutputElement> {
        let Some(cut) = cut.filter(|_| self.stuck.len() > stuck_before) else {
            return Vec::new();
        };
        let ids: Vec<Id> = self.stuck[stuck_before..]
            .iter()
            .map(|&(id, _)| id)
            .collect();
        self.stuck.retain(|&(_, sticks_in)| sticks_in < at);
        let (mut stuck, kept): (Vec<_>, Vec<_>) = drawn
            .drain(first..)
            .partition(|element| ids.contains(&element.id));
        drawn.extend(kept);
        for element in &mut stuck {
            element.clip_to(cut);
            element.alpha *= opacity;
            element.opaque.clear();
        }
        stuck
    }

    fn sticks_in(&self) -> Option<usize> {
        (0..self.clips.len())
            .rev()
            .max_by(|&a, &b| self.clips[a].0.total_cmp(&self.clips[b].0))
    }

    fn kept_in_sight(&self, within: Placing, sticky: Option<Sticky>, placing: Placing) -> Placing {
        let (Some(sticky), Some(at)) = (sticky, self.sticks_in()) else {
            return within;
        };
        let top = self.clips[at].0;
        let highest = top + f64::from(sticky.top) * placing.scale.1;
        let until = placing.offset.1 + f64::from(sticky.until) * placing.scale.1;
        let y = within.offset.1;
        if y >= highest {
            return within;
        }
        Placing {
            offset: (within.offset.0, highest.min(until).max(y)),
            ..within
        }
    }

    fn picture(
        &mut self,
        (id, run): (NodeId, usize),
        inner: Vec<OutputElement>,
        look: &Look,
        tiled: Option<&(Point<i32, Physical>, Option<layer::Source>)>,
        bounds: Rectangle<i32, Physical>,
        (resize, turn): (Option<Resize>, Option<Turn>),
    ) -> Vec<OutputElement> {
        let layer = self.layers.of(id, run, self.painting.now);
        let elements = match tiled {
            Some(&(origin, source)) => {
                layer.tiled(self.renderer, &inner, look, (origin, bounds), source)
            }
            None => layer.elements(
                self.renderer,
                inner,
                look,
                (bounds, resize.is_some() || turn.is_some()),
                "group picture",
            ),
        };
        match elements {
            Ok(mut elements) => {
                elements.reverse();
                if let Some(resize) = resize {
                    for element in &mut elements {
                        element.geometry = resize.physical(element.geometry);
                    }
                }
                match turn {
                    Some(turn) => elements
                        .into_iter()
                        .map(|element| turn.of(element))
                        .collect(),
                    None => elements,
                }
            }
            Err(error) => {
                tracing::warn!("cannot draw a canvas group on its own: {error}");
                Vec::new()
            }
        }
    }
}

fn cut_to(
    canvas: &mut Model,
    renderer: &mut Renderer,
    drawn: Vec<OutputElement>,
    (shape, spot): ((Rectangle<f64, Physical>, Radii), Spot),
    bounds: Rectangle<i32, Physical>,
) -> Vec<OutputElement> {
    let (window, radii) = shape;
    let round = [
        radii.top_left,
        radii.top_right,
        radii.bottom_right,
        radii.bottom_left,
    ];
    let logical = (
        spot.surface(window),
        round.map(|radius| radius / spot.scale.x),
    );
    canvas.glass.retain_mut(|pane| {
        let placed = within_window((pane.placed.rect, pane.placed.radii), (window, round));
        let own = (pane.shape.rect.to_f64(), pane.shape.radii.map(f64::from));
        let (Some(placed), Some(own)) = (placed, within_window(own, logical)) else {
            return false;
        };
        (pane.placed.rect, pane.placed.radii) = placed;
        pane.shape.rect = own.0.to_i32_round();
        pane.shape.radii = own.1.map(|radius| radius.round() as i32);
        true
    });
    let floor = canvas.floor;
    let runs = runs(drawn, |element| {
        element.id == floor || canvas.glass.iter().any(|pane| pane.id == element.id)
    });
    let loc = shape.0.loc.to_i32_round();
    let end = (shape.0.loc + shape.0.size.to_point()).to_i32_round();
    let whole = Rectangle::new(loc, (end - loc).to_size());
    // When unstretched, the canvas surface itself is snapped to whole output
    // pixels (`Spot::physical`). Aligning the window clip to those same whole
    // pixel edges avoids a full-window offscreen pass at fractional scales and
    // keeps only the four rounded corners pictured.
    let look = Look {
        clip: Some((whole.to_f64(), shape.1)),
        blur: (0.0, 0.0),
        brightness: 1.0,
        saturation: 1.0,
        shadows: Vec::new(),
        fade: [0.0; 4],
        opacity: 1.0,
    };
    let corners = shape.1.corners(whole, renderer.simple_corners);
    let overlapping = corners
        .iter()
        .enumerate()
        .any(|(i, a)| corners[i + 1..].iter().any(|b| a.overlaps(*b)));
    let (pictured, within) = if overlapping {
        (vec![whole], Vec::new())
    } else {
        let within = Rectangle::subtract_rects_many(vec![whole], corners.iter().copied());
        (corners, within)
    };
    canvas
        .pictures
        .shaped
        .resize_with(runs.len(), Default::default);
    let mut kept = Vec::new();
    for ((mut inner, mark), layers) in runs.into_iter().zip(&mut canvas.pictures.shaped) {
        inner.reverse();
        let mut cut = Vec::new();
        for (index, layer) in layers.iter_mut().enumerate() {
            let Some(corner) = pictured
                .get(index)
                .and_then(|corner| corner.intersection(bounds))
            else {
                let _ = layer.elements(
                    renderer,
                    Vec::new(),
                    &look,
                    (bounds, false),
                    "window corner",
                );
                continue;
            };
            let under = inner
                .iter()
                .filter(|element| element.area().is_some_and(|area| area.overlaps(corner)))
                .cloned()
                .collect();
            match layer.elements(renderer, under, &look, (corner, false), "window corner") {
                Ok(elements) => cut.extend(elements),
                Err(error) => tracing::warn!("cannot round a canvas window: {error}"),
            }
        }
        for element in inner {
            let Some(area) = element.area() else {
                continue;
            };
            cut.extend(
                within
                    .iter()
                    .filter(|rect| rect.overlaps(area))
                    .map(|&rect| element.clone().clipped(rect)),
            );
        }
        cut.reverse();
        kept.extend(cut);
        kept.extend(mark);
    }
    kept
}

fn within_window<Kind>(
    (rect, radii): (Rectangle<f64, Kind>, [f64; 4]),
    (window, round): (Rectangle<f64, Kind>, [f64; 4]),
) -> Option<(Rectangle<f64, Kind>, [f64; 4])> {
    let cut = rect.intersection(window)?;
    let left = cut.loc.x - window.loc.x;
    let top = cut.loc.y - window.loc.y;
    let right = window.loc.x + window.size.w - cut.loc.x - cut.size.w;
    let bottom = window.loc.y + window.size.h - cut.loc.y - cut.size.h;
    let past_left = rect.loc.x < window.loc.x;
    let past_top = rect.loc.y < window.loc.y;
    let past_right = rect.loc.x + rect.size.w > window.loc.x + window.size.w;
    let past_bottom = rect.loc.y + rect.size.h > window.loc.y + window.size.h;
    let corners = [
        (left.max(top), past_left || past_top),
        (right.max(top), past_right || past_top),
        (right.max(bottom), past_right || past_bottom),
        (left.max(bottom), past_left || past_bottom),
    ];
    let radii = std::array::from_fn(|corner| {
        let (inset, past) = corners[corner];
        // Cut there, its own corner is outside the window.
        let own = if past { 0.0 } else { radii[corner] };
        // A flare reaches out past the side, as no corner of a window does.
        if own < 0.0 {
            own
        } else {
            own.max(round[corner] - inset)
        }
    });
    Some((cut, radii))
}

fn elements_overlap(elements: &[OutputElement]) -> bool {
    const LIMIT: usize = 32;
    if elements.len() <= 1 {
        return false;
    }
    if elements.len() > LIMIT {
        return true;
    }
    for (at, first) in elements.iter().enumerate() {
        let Some(area) = first.area() else {
            continue;
        };
        for second in &elements[at + 1..] {
            if second.area().is_some_and(|other| area.overlaps(other)) {
                return true;
            }
        }
    }
    false
}

/// `drawn`, bottom first, in runs split where `marks` an element: each run,
/// bottom first, with the element marking its top, the last with none.
/// Glass blurs what is under it, so a picture holds what is under a pane of
/// glass or what is over it, never both.
fn runs(
    drawn: Vec<OutputElement>,
    marks: impl Fn(&OutputElement) -> bool,
) -> Vec<(Vec<OutputElement>, Option<OutputElement>)> {
    let mut runs = Vec::new();
    let mut run = Vec::new();
    for element in drawn {
        if marks(&element) {
            runs.push((std::mem::take(&mut run), Some(element)));
        } else {
            run.push(element);
        }
    }
    runs.push((run, None));
    runs
}

fn faded_sides(
    inner: &[OutputElement],
    cuts: &[Rectangle<i32, Physical>],
    cut: Rectangle<i32, Physical>,
    (across, down): (f64, f64),
) -> [f32; 4] {
    let Some(extent) = inner
        .iter()
        .filter_map(OutputElement::area)
        .chain(cuts.iter().copied())
        .reduce(Rectangle::merge)
        .filter(|_| across > 0.0 || down > 0.0)
    else {
        return [0.0; 4];
    };
    // A pixel over is rounding, not something running on past the side.
    let past = |beyond: i32, width: f64| (f64::from(beyond - 1)).clamp(0.0, width) as f32;
    [
        past(cut.loc.x - extent.loc.x, across),
        past(
            extent.loc.x + extent.size.w - cut.loc.x - cut.size.w,
            across,
        ),
        past(cut.loc.y - extent.loc.y, down),
        past(extent.loc.y + extent.size.h - cut.loc.y - cut.size.h, down),
    ]
}

fn marker(id: Id, at: Point<i32, Physical>) -> OutputElement {
    Element::new(id, Rectangle::new(at, (0, 0).into()), Draw::Solid([0.0; 4]))
}

fn from_base(
    rect: Rectangle<i32, Physical>,
    base: Point<i32, Physical>,
) -> Rectangle<i32, Physical> {
    Rectangle::new((rect.loc.x - base.x, rect.loc.y - base.y).into(), rect.size)
}

fn to_base(rect: Rectangle<i32, Physical>, base: Point<i32, Physical>) -> Rectangle<i32, Physical> {
    Rectangle::new((rect.loc.x + base.x, rect.loc.y + base.y).into(), rect.size)
}

fn outlined(path: &Path, [across, down, x, y]: [f64; 4]) -> Option<Outlined> {
    let at = |x0: f32, y0: f32| {
        (
            (x + f64::from(x0) * across) as f32,
            (y + f64::from(y0) * down) as f32,
        )
    };
    let mut outline = Outline::default();
    let rule = match &path.paint {
        Paint::Fill { rule, .. } => {
            for element in &path.elements {
                match *element {
                    PathElement::Move(to) => {
                        let (x, y) = at(to.x, to.y);
                        outline.move_to(x, y);
                    }
                    PathElement::Line(to) => {
                        let (x, y) = at(to.x, to.y);
                        outline.line_to(x, y);
                    }
                    PathElement::Quadratic(control, to) => {
                        let (x1, y1) = at(control.x, control.y);
                        let (x, y) = at(to.x, to.y);
                        outline.quad_to(x1, y1, x, y);
                    }
                    PathElement::Cubic(first, second, to) => {
                        let (x1, y1) = at(first.x, first.y);
                        let (x2, y2) = at(second.x, second.y);
                        let (x, y) = at(to.x, to.y);
                        outline.cubic_to(x1, y1, x2, y2, x, y);
                    }
                    PathElement::Close => outline.close(),
                }
            }
            match rule {
                FillRule::NonZero => Rule::NonZero,
                FillRule::EvenOdd => Rule::EvenOdd,
            }
        }
        Paint::Stroke(stroke) => {
            for segment in stroked(&path.elements, stroke, across.max(down))?.segments() {
                match segment {
                    PathSegment::MoveTo(to) => {
                        let (x, y) = at(to.x, to.y);
                        outline.move_to(x, y);
                    }
                    PathSegment::LineTo(to) => {
                        let (x, y) = at(to.x, to.y);
                        outline.line_to(x, y);
                    }
                    PathSegment::QuadTo(control, to) => {
                        let (x1, y1) = at(control.x, control.y);
                        let (x, y) = at(to.x, to.y);
                        outline.quad_to(x1, y1, x, y);
                    }
                    PathSegment::CubicTo(first, second, to) => {
                        let (x1, y1) = at(first.x, first.y);
                        let (x2, y2) = at(second.x, second.y);
                        let (x, y) = at(to.x, to.y);
                        outline.cubic_to(x1, y1, x2, y2, x, y);
                    }
                    PathSegment::Close => outline.close(),
                }
            }
            Rule::NonZero
        }
    };
    let lines = outline.lines();
    Some((extent(&lines)?, lines, rule))
}

fn stroked(elements: &[PathElement], stroke: &Stroke, scale: f64) -> Option<tiny_skia_path::Path> {
    let mut builder = PathBuilder::new();
    for element in elements {
        match *element {
            PathElement::Move(to) => builder.move_to(to.x, to.y),
            PathElement::Line(to) => builder.line_to(to.x, to.y),
            PathElement::Quadratic(control, to) => {
                builder.quad_to(control.x, control.y, to.x, to.y);
            }
            PathElement::Cubic(first, second, to) => {
                builder.cubic_to(first.x, first.y, second.x, second.y, to.x, to.y);
            }
            PathElement::Close => builder.close(),
        }
    }
    let resolution = if scale > 0.0 { scale as f32 } else { 1.0 };
    let mut path = builder.finish()?;
    if !stroke.dashes.is_empty() {
        let mut dashes = stroke.dashes.clone();
        if dashes.len() % 2 == 1 {
            dashes.extend_from_within(..);
        }
        let dash = StrokeDash::new(dashes, stroke.dash_offset)?;
        path = path.dash(&dash, resolution)?;
    }
    let style = tiny_skia_path::Stroke {
        width: stroke.width,
        miter_limit: stroke.miter_limit,
        line_cap: match stroke.cap {
            Cap::Butt => LineCap::Butt,
            Cap::Round => LineCap::Round,
            Cap::Square => LineCap::Square,
        },
        line_join: match stroke.join {
            Join::Miter => LineJoin::Miter,
            Join::Round => LineJoin::Round,
            Join::Bevel => LineJoin::Bevel,
        },
        dash: None,
    };
    PathStroker::new().stroke(&path, &style, resolution)
}

fn masked_by(
    id: Id,
    coverage: Texture,
    geometry: Rectangle<i32, Physical>,
    color: [f32; 4],
) -> OutputElement {
    let sampled = Sampled {
        image: coverage,
        src: Rectangle::from_size((f64::from(geometry.size.w), f64::from(geometry.size.h)).into()),
        transform: crate::geometry::Transform::Normal,
        content: None,
    };
    Element::new(
        id,
        geometry,
        Draw::effect(
            &masked::SHADER,
            &symbolic::Params { color },
            Input::Texture(sampled),
        ),
    )
}

fn pane(id: Id, glass: &Glass, placing: Placing, spot: Spot) -> Option<GlassPane> {
    let logical = placing.rect(glass.rect);
    let rect = spot.exact(logical);
    if rect.size.w <= 0.0 || rect.size.h <= 0.0 || glass.opacity <= 0.0 {
        return None;
    }
    let corners = placing.radii(glass.radii);
    let radii = corners.scaled(spot.scale.x);
    Some(GlassPane {
        id,
        shape: super::glass::Shape {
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

fn look(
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

fn premultiplied(color: [f32; 4], painting: Painting<'_>) -> [f32; 4] {
    painting.target.color(crate::svg::premultiplied(color))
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

fn picture(
    resources: &Resources,
    id: crate::scene::Id,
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
    element.hole = hole.and_then(|hole| hole.intersection(geometry));
    Some(element)
}

#[cfg(test)]
mod tests {
    use meridian_canvas::Point as At;

    use super::*;
    use crate::{
        geometry::{Size, Transform},
        gpu::{self, testing::Gpu},
        scene,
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
        image.pixels.chunks_exact(4).map(|pixel| pixel[3]).collect()
    }

    /// A display large enough for a canvas of [`clipped`] at scale 2.
    const DISPLAY: (i32, i32) = (1200, 1200);

    fn clipped() -> Model {
        let id = |number| NodeId(std::num::NonZeroU32::new(number).expect("not zero"));
        let all = Rect {
            x: 0.0,
            y: 0.0,
            width: 600.0,
            height: 600.0,
        };
        let half = |x, color| {
            NodeData::Rectangle(Filled {
                rect: Rect {
                    x,
                    width: 300.0,
                    ..all
                },
                radii: [0.0; 4],
                color,
                bottom: None,
                border: None,
            })
        };
        let group = Group {
            clip: Some(meridian_canvas::Clip {
                rect: all,
                radii: [16.0; 4],
                fade: At { x: 0.0, y: 0.0 },
            }),
            ..Group::default()
        };
        let mut model = Model::default();
        let mut effects = Vec::new();
        for edit in [
            meridian_canvas::Edit::Size {
                width: 600,
                height: 600,
            },
            meridian_canvas::Edit::Node {
                id: id(1),
                node: NodeData::Group(group),
            },
            meridian_canvas::Edit::Node {
                id: id(2),
                node: half(0.0, [1.0, 0.0, 0.0, 1.0]),
            },
            meridian_canvas::Edit::Node {
                id: id(3),
                node: half(300.0, [0.0, 0.0, 1.0, 1.0]),
            },
            meridian_canvas::Edit::Children {
                group: id(1),
                children: vec![id(2), id(3)],
            },
            meridian_canvas::Edit::Root(Some(id(1))),
        ] {
            model.tree.apply(edit, &mut effects).expect("applied");
        }
        model
    }

    fn shown(gpu: &mut Gpu, elements: Vec<OutputElement>) -> Vec<u8> {
        let texture = gpu::texture(&mut gpu.renderer, "test", DISPLAY).expect("a texture");
        scene::draw_into(
            &mut gpu.renderer,
            &texture,
            elements,
            Size::from(DISPLAY),
            Transform::Normal,
            [0.0; 4],
        )
        .expect("drawn");
        crate::gpu::testing::read(
            &mut gpu.renderer,
            &texture,
            Rectangle::from_size(Size::from(DISPLAY)),
        )
        .expect("read back")
        .pixels
    }

    #[test]
    fn a_canvas_drawn_alone_between_a_displays_frame_and_its_drawing_leaves_the_frame_as_built() {
        let mut gpu = Gpu::any().expect("a GPU");
        let (glyphs, icons, raster) = (Glyphs::default(), Icons::default(), RefCell::default());
        let painting = |display| Painting {
            now: Instant::now(),
            target: &Target::SDR,
            area: None,
            glyphs: &glyphs,
            icons: &icons,
            raster: &raster,
            shape: None,
            stretch: Scale::from(1.0),
            display,
        };
        let spot = |scale: f64, origin: f64| Spot {
            origin: Point::from((origin, origin)),
            scale: Scale::from(scale),
            alpha: 1.0,
        };
        let resources = Resources::default();
        let mut alone = clipped();
        let at = spot(2.0, 0.0);
        let frame = elements(
            &mut alone,
            &resources,
            &mut gpu.renderer,
            at,
            painting(true),
        );
        let expected = shown(&mut gpu, frame);

        for drawn_alone in [spot(1.0, 0.0), spot(2.0, 0.5)] {
            let mut model = clipped();
            let frame = elements(
                &mut model,
                &resources,
                &mut gpu.renderer,
                at,
                painting(true),
            );
            elements(
                &mut model,
                &resources,
                &mut gpu.renderer,
                drawn_alone,
                painting(false),
            );
            assert!(
                shown(&mut gpu, frame) == expected,
                "the frame shows what the canvas drawn alone at {drawn_alone:?} drew"
            );
        }
    }

    fn scrolled(scrolled: f32) -> Model {
        let id = |number| NodeId(std::num::NonZeroU32::new(number).expect("not zero"));
        let view = Group {
            translation: At { x: 0.0, y: 50.0 },
            clip: Some(meridian_canvas::Clip {
                rect: Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 300.0,
                    height: 400.0,
                },
                radii: [0.0; 4],
                fade: At { x: 0.0, y: 24.0 },
            }),
            ..Group::default()
        };
        let rows: Vec<NodeId> = (0..30).map(|row| id(3 + row)).collect();
        let mut edits = vec![
            meridian_canvas::Edit::Size {
                width: 300,
                height: 500,
            },
            meridian_canvas::Edit::Node {
                id: id(1),
                node: NodeData::Group(view),
            },
            meridian_canvas::Edit::Node {
                id: id(2),
                node: NodeData::Group(content(scrolled)),
            },
            meridian_canvas::Edit::Node {
                id: id(40),
                node: NodeData::Group(Group {
                    clip: Some(meridian_canvas::Clip {
                        rect: Rect {
                            x: 10.0,
                            y: 0.0,
                            width: 280.0,
                            height: 1974.0,
                        },
                        radii: [12.0; 4],
                        fade: At { x: 0.0, y: 0.0 },
                    }),
                    ..Group::default()
                }),
            },
        ];
        for (row, &node) in rows.iter().enumerate() {
            let shade = row as f32 / 30.0;
            edits.push(meridian_canvas::Edit::Node {
                id: node,
                node: NodeData::Rectangle(Filled {
                    rect: Rect {
                        x: 10.0,
                        y: row as f32 * 66.0,
                        width: 280.0,
                        height: 60.0,
                    },
                    radii: [8.0; 4],
                    color: [shade, 0.0, 1.0 - shade, 1.0],
                    bottom: None,
                    border: None,
                }),
            });
        }
        edits.extend([
            meridian_canvas::Edit::Children {
                group: id(40),
                children: rows,
            },
            meridian_canvas::Edit::Children {
                group: id(2),
                children: vec![id(40)],
            },
            meridian_canvas::Edit::Children {
                group: id(1),
                children: vec![id(2)],
            },
            meridian_canvas::Edit::Root(Some(id(1))),
        ]);
        let mut model = Model::default();
        let mut effects = Vec::new();
        for edit in edits {
            model.tree.apply(edit, &mut effects).expect("applied");
        }
        model
    }

    fn content(scrolled: f32) -> Group {
        Group {
            translation: At {
                x: 0.0,
                y: -scrolled,
            },
            clip: Some(meridian_canvas::Clip {
                rect: Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 300.0,
                    height: 1974.0,
                },
                radii: [0.0; 4],
                fade: At { x: 0.0, y: 0.0 },
            }),
            ..Group::default()
        }
    }

    fn pictures(elements: &[OutputElement]) -> Vec<(*const scene::History, u64)> {
        elements
            .iter()
            .filter_map(|element| match &element.draw {
                scene::Draw::Texture(sampled)
                | scene::Draw::Effect {
                    input: scene::Input::Texture(sampled),
                    ..
                } => sampled
                    .content
                    .as_ref()
                    .map(|content| (std::rc::Rc::as_ptr(&content.history), content.count)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_scroll_view_shows_its_content_from_tiles_drawn_before_as_it_scrolls() {
        let mut gpu = Gpu::any().expect("a GPU");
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
            display: true,
        };
        let spot = Spot {
            origin: Point::from((0.0, 0.0)),
            scale: Scale::from(2.0),
            alpha: 1.0,
        };
        let resources = Resources::default();
        let mut model = scrolled(0.0);
        let mut seen = Vec::new();
        let mut last = Vec::new();
        for step in 0..12 {
            let moved = meridian_canvas::Edit::Node {
                id: NodeId(std::num::NonZeroU32::new(2).expect("not zero")),
                node: NodeData::Group(content(40.0 + step as f32 * 7.5)),
            };
            model.tree.apply(moved, &mut Vec::new()).expect("applied");
            last = elements(&mut model, &resources, &mut gpu.renderer, spot, painting);
            seen.push(pictures(&last));
        }
        // Moved by whole pixels, the tiles drawn are shown again; one is
        // drawn only as more of the content comes into the view.
        let drawn_again: usize = seen
            .windows(2)
            .map(|pair| {
                pair[1]
                    .iter()
                    .filter(|picture| !pair[0].contains(picture))
                    .count()
            })
            .sum();
        assert!(
            drawn_again <= 2,
            "{drawn_again} pictures drawn again in 11 steps"
        );
        let mut fresh = scrolled(40.0 + 11.0 * 7.5);
        let expected = elements(&mut fresh, &resources, &mut gpu.renderer, spot, painting);
        assert!(
            shown(&mut gpu, last) == shown(&mut gpu, expected),
            "scrolled, it shows what it shows drawn there at once"
        );
    }

    fn headed(scrolled_by: f32, until: f32) -> Model {
        let mut model = scrolled(scrolled_by);
        let edits = [
            meridian_canvas::Edit::Node {
                id: node_id(50),
                node: NodeData::Group(Group {
                    sticky: Some(Sticky { top: 0.0, until }),
                    ..Group::default()
                }),
            },
            meridian_canvas::Edit::Node {
                id: node_id(51),
                node: NodeData::Rectangle(Filled {
                    rect: Rect {
                        x: 0.0,
                        y: 0.0,
                        width: 300.0,
                        height: 30.0,
                    },
                    radii: [0.0; 4],
                    color: [1.0, 0.0, 0.0, 1.0],
                    bottom: None,
                    border: None,
                }),
            },
            meridian_canvas::Edit::Children {
                group: node_id(50),
                children: vec![node_id(51)],
            },
            meridian_canvas::Edit::Children {
                group: node_id(2),
                children: vec![node_id(40), node_id(50)],
            },
        ];
        for edit in edits {
            model.tree.apply(edit, &mut Vec::new()).expect("applied");
        }
        model
    }

    #[test]
    fn a_sticky_heading_stays_at_the_top_of_its_scroll_view_until_its_part_goes_by() {
        let mut gpu = Gpu::any().expect("a GPU");
        let drawing = (Glyphs::default(), Icons::default(), RefCell::default());
        let painting = painting_at(Instant::now(), &drawing);
        let resources = Resources::default();
        // The view's top is 50 down; red there is the heading.
        let red_at_top = |pixels: &[u8]| {
            let at = (60 * DISPLAY.0 as usize + 150) * 4;
            pixels[at..at + 3] == [255, 0, 0]
        };
        let mut model = headed(0.0, 600.0);
        // Drawn again as it was, every tile kept, it still shows.
        for _ in 0..2 {
            let still = elements(
                &mut model,
                &resources,
                &mut gpu.renderer,
                at_one(),
                painting,
            );
            assert!(
                red_at_top(&shown(&mut gpu, still)),
                "the heading left with its tiles kept"
            );
        }
        let mut seen = Vec::new();
        let mut last = Vec::new();
        for step in 0..12 {
            let moved = meridian_canvas::Edit::Node {
                id: node_id(2),
                node: NodeData::Group(content(40.0 + step as f32 * 7.5)),
            };
            model.tree.apply(moved, &mut Vec::new()).expect("applied");
            last = elements(
                &mut model,
                &resources,
                &mut gpu.renderer,
                at_one(),
                painting,
            );
            seen.push(pictures(&last));
        }
        assert!(
            red_at_top(&shown(&mut gpu, last)),
            "the heading left the top"
        );
        // The tiles the content is drawn in are shown again as the heading
        // moves over them.
        let drawn_again: usize = seen
            .windows(2)
            .map(|pair| {
                pair[1]
                    .iter()
                    .filter(|picture| !pair[0].contains(picture))
                    .count()
            })
            .sum();
        assert!(
            drawn_again <= 2,
            "{drawn_again} pictures drawn again in 11 steps"
        );
        let mut past = headed(700.0, 600.0);
        let gone = elements(&mut past, &resources, &mut gpu.renderer, at_one(), painting);
        assert!(
            !red_at_top(&shown(&mut gpu, gone)),
            "the heading outstayed its part"
        );
        // Far from where it lies, past the tiles in sight, it shows all the
        // same.
        let mut far = headed(1200.0, 1500.0);
        let kept = elements(&mut far, &resources, &mut gpu.renderer, at_one(), painting);
        assert!(
            red_at_top(&shown(&mut gpu, kept)),
            "the heading was left out far down"
        );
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

    fn node_id(number: u32) -> NodeId {
        NodeId(std::num::NonZeroU32::new(number).expect("not zero"))
    }

    fn tree(edits: Vec<meridian_canvas::Edit>, children: Vec<NodeId>) -> Model {
        let mut model = Model::default();
        let whole = [
            meridian_canvas::Edit::Size {
                width: 300,
                height: 400,
            },
            meridian_canvas::Edit::Node {
                id: node_id(1),
                node: NodeData::Group(Group::default()),
            },
        ];
        let top = [
            meridian_canvas::Edit::Children {
                group: node_id(1),
                children,
            },
            meridian_canvas::Edit::Root(Some(node_id(1))),
        ];
        for edit in whole.into_iter().chain(edits).chain(top) {
            model.tree.apply(edit, &mut Vec::new()).expect("applied");
        }
        model
    }

    fn listed(rows: std::ops::Range<u32>, scrolled: f32) -> Model {
        let mut edits = vec![meridian_canvas::Edit::Node {
            id: node_id(2),
            node: NodeData::Group(Group {
                translation: At {
                    x: 0.0,
                    y: -scrolled,
                },
                ..Group::default()
            }),
        }];
        for row in rows.clone() {
            let shade = (row % 7) as f32 / 7.0;
            edits.push(meridian_canvas::Edit::Node {
                id: node_id(10 + row),
                node: NodeData::Rectangle(Filled {
                    rect: Rect {
                        x: 10.0,
                        y: row as f32 * 66.0,
                        width: 280.0,
                        height: 60.0,
                    },
                    radii: [8.0; 4],
                    color: [shade, 0.5, 1.0 - shade, 1.0],
                    bottom: None,
                    border: None,
                }),
            });
        }
        edits.push(meridian_canvas::Edit::Children {
            group: node_id(2),
            children: rows.map(|row| node_id(10 + row)).collect(),
        });
        tree(edits, vec![node_id(2)])
    }

    fn painting_at(
        now: Instant,
        (glyphs, icons, raster): &(Glyphs, Icons, RefCell<Rasterizer>),
    ) -> Painting<'_> {
        Painting {
            now,
            target: &Target::SDR,
            area: None,
            glyphs,
            icons,
            raster,
            shape: None,
            stretch: Scale::from(1.0),
            display: true,
        }
    }

    fn at_one() -> Spot {
        Spot {
            origin: Point::from((0.0, 0.0)),
            scale: Scale::from(1.0),
            alpha: 1.0,
        }
    }

    #[test]
    fn a_long_list_builds_only_the_rows_in_sight_wherever_it_is_moved() {
        let mut gpu = Gpu::any().expect("a GPU");
        let drawing = (Glyphs::default(), Icons::default(), RefCell::default());
        let resources = Resources::default();
        let now = Instant::now();
        let mut model = listed(0..200, 0.0);
        let drawn = elements(
            &mut model,
            &resources,
            &mut gpu.renderer,
            at_one(),
            painting_at(now, &drawing),
        );
        assert!(drawn.len() <= 7, "{} rows built", drawn.len());

        let moved = meridian_canvas::Edit::Node {
            id: node_id(2),
            node: NodeData::Group(Group {
                translation: At { x: 0.0, y: -3000.0 },
                ..Group::default()
            }),
        };
        model.tree.apply(moved, &mut Vec::new()).expect("moved");
        let drawn = elements(
            &mut model,
            &resources,
            &mut gpu.renderer,
            at_one(),
            painting_at(now, &drawing),
        );
        let expected = elements(
            &mut listed(45..53, 3000.0),
            &resources,
            &mut gpu.renderer,
            at_one(),
            painting_at(now, &drawing),
        );
        assert!(
            shown(&mut gpu, drawn) == shown(&mut gpu, expected),
            "moved by an edit, it shows the rows moved into sight"
        );

        let mut bytes = Vec::new();
        meridian_canvas::Edit::Animate(meridian_canvas::Animation {
            node: node_id(2),
            channel: Channel::Translation,
            target: [0.0, -1000.0, 0.0, 0.0],
            velocity: None,
            curve: meridian_canvas::Curve::Spring { response: 1.0 },
            cookie: 0,
        })
        .write(&mut bytes);
        model.apply(&bytes, now, model::Pace::default());
        let later = now + std::time::Duration::from_millis(150);
        let drawn = elements(
            &mut model,
            &resources,
            &mut gpu.renderer,
            at_one(),
            painting_at(later, &drawing),
        );
        let content = &model.tree.get(node_id(2)).expect("the list").data;
        let NodeData::Group(group) = &*model.shown(node_id(2), content, later) else {
            panic!("the list is a group");
        };
        let scrolled = -group.translation.y;
        assert!(scrolled > 1000.0 && scrolled < 3000.0, "{scrolled}");
        let first = (scrolled / 66.0) as u32;
        let expected = elements(
            &mut listed(first..first + 8, scrolled),
            &resources,
            &mut gpu.renderer,
            at_one(),
            painting_at(later, &drawing),
        );
        assert!(
            shown(&mut gpu, drawn) == shown(&mut gpu, expected),
            "on its way, it shows the rows it moves into sight"
        );
    }

    fn below(down: f32, row: f32) -> Vec<meridian_canvas::Edit> {
        vec![
            meridian_canvas::Edit::Node {
                id: node_id(2),
                node: NodeData::Group(Group {
                    translation: At { x: 0.0, y: down },
                    ..Group::default()
                }),
            },
            meridian_canvas::Edit::Node {
                id: node_id(3),
                node: NodeData::Rectangle(Filled {
                    rect: Rect {
                        x: 10.0,
                        y: row,
                        width: 100.0,
                        height: 60.0,
                    },
                    radii: [0.0; 4],
                    color: [1.0, 1.0, 1.0, 1.0],
                    bottom: None,
                    border: None,
                }),
            },
        ]
    }

    #[test]
    fn a_group_out_of_sight_shows_what_comes_into_sight_in_it() {
        let mut gpu = Gpu::any().expect("a GPU");
        let drawing = (Glyphs::default(), Icons::default(), RefCell::default());
        let resources = Resources::default();
        let now = Instant::now();
        // In a group of its own, which is not drawn but for what is in it.
        let held = |down, row| {
            let mut edits = below(down, row);
            edits.extend([
                meridian_canvas::Edit::Node {
                    id: node_id(4),
                    node: NodeData::Group(Group::default()),
                },
                meridian_canvas::Edit::Children {
                    group: node_id(2),
                    children: vec![node_id(3)],
                },
                meridian_canvas::Edit::Children {
                    group: node_id(4),
                    children: vec![node_id(2)],
                },
            ]);
            tree(edits, vec![node_id(4)])
        };
        let mut drawn_at = |model: &mut Model, at| {
            elements(
                model,
                &resources,
                &mut gpu.renderer,
                at_one(),
                painting_at(at, &drawing),
            )
            .len()
        };

        let mut model = held(0.0, 1000.0);
        assert_eq!(drawn_at(&mut model, now), 0);
        let [_, row] = below(0.0, 100.0).try_into().expect("a group and a row");
        model.tree.apply(row, &mut Vec::new()).expect("moved");
        assert_eq!(drawn_at(&mut model, now), 1, "a row moved up into sight");

        let mut model = held(1000.0, 0.0);
        let mut bytes = Vec::new();
        meridian_canvas::Edit::Animate(meridian_canvas::Animation {
            node: node_id(2),
            channel: Channel::Translation,
            target: [0.0, 0.0, 0.0, 0.0],
            velocity: None,
            curve: meridian_canvas::Curve::Spring { response: 1.0 },
            cookie: 0,
        })
        .write(&mut bytes);
        model.apply(&bytes, now, model::Pace::default());
        assert_eq!(drawn_at(&mut model, now), 0);
        let later = now + std::time::Duration::from_millis(700);
        let group = &model.tree.get(node_id(2)).expect("the group").data;
        let NodeData::Group(group) = &*model.shown(node_id(2), group, later) else {
            panic!("a group");
        };
        assert!(group.translation.y < 340.0, "{}", group.translation.y);
        assert_eq!(
            drawn_at(&mut model, later),
            1,
            "a group on its way into sight"
        );
    }

    #[test]
    fn shadows_cast_into_sight_from_outside_it_are_drawn() {
        let mut gpu = Gpu::any().expect("a GPU");
        let drawing = (Glyphs::default(), Icons::default(), RefCell::default());
        let black = [0.0, 0.0, 0.0, 1.0];
        let above = |x, height| Rect {
            x,
            y: -10.0 - height,
            width: 100.0,
            height,
        };
        let mut model = tree(
            vec![
                meridian_canvas::Edit::Node {
                    id: node_id(2),
                    node: NodeData::Shadow(Shadow {
                        rect: above(20.0, 100.0),
                        radii: [0.0; 4],
                        offset: At { x: 0.0, y: 0.0 },
                        blur: 160.0,
                        spread: 0.0,
                        color: black,
                        inset: false,
                    }),
                },
                meridian_canvas::Edit::Node {
                    id: node_id(3),
                    node: NodeData::Group(Group {
                        shadows: vec![meridian_canvas::DropShadow {
                            offset: At { x: 0.0, y: 60.0 },
                            blur: 0.0,
                            color: black,
                        }],
                        ..Group::default()
                    }),
                },
                meridian_canvas::Edit::Node {
                    id: node_id(4),
                    node: NodeData::Rectangle(Filled {
                        rect: above(160.0, 40.0),
                        radii: [0.0; 4],
                        color: [1.0, 1.0, 1.0, 1.0],
                        bottom: None,
                        border: None,
                    }),
                },
                meridian_canvas::Edit::Children {
                    group: node_id(3),
                    children: vec![node_id(4)],
                },
            ],
            vec![node_id(2), node_id(3)],
        );
        let drawn = elements(
            &mut model,
            &Resources::default(),
            &mut gpu.renderer,
            at_one(),
            painting_at(Instant::now(), &drawing),
        );
        let pixels = shown(&mut gpu, drawn);
        let alpha = |x: usize, y: usize| pixels[(y * DISPLAY.0 as usize + x) * 4 + 3];
        assert!(alpha(70, 10) > 0, "the blur of a shadow above reaches down");
        assert!(alpha(210, 30) > 200, "a group above casts its shadow down");
    }

    #[test]
    fn a_surface_moving_across_the_output_s_edge_moves_its_group_pictures_whole() {
        let mut gpu = Gpu::any().expect("a GPU");
        let drawing = (Glyphs::default(), Icons::default(), RefCell::default());
        let mut model = tree(
            vec![
                meridian_canvas::Edit::Node {
                    id: node_id(2),
                    node: NodeData::Group(Group {
                        shadows: vec![meridian_canvas::DropShadow {
                            offset: At { x: 0.0, y: 8.0 },
                            blur: 12.0,
                            color: [0.0, 0.0, 0.0, 0.5],
                        }],
                        ..Group::default()
                    }),
                },
                card_row(1, shade(1)),
                meridian_canvas::Edit::Children {
                    group: node_id(2),
                    children: vec![node_id(11)],
                },
            ],
            vec![node_id(2)],
        );
        let output = Rectangle::from_size(Size::from(DISPLAY));
        let mut at = |x: f64| {
            let mut painting = painting_at(Instant::now(), &drawing);
            painting.area = Some(output);
            let spot = Spot {
                origin: Point::from((x, 0.0)),
                ..at_one()
            };
            let drawn = elements(
                &mut model,
                &Resources::default(),
                &mut gpu.renderer,
                spot,
                painting,
            );
            drawn
                .iter()
                .map(|element| element.geometry)
                .collect::<Vec<_>>()
        };
        let partly_off = at(-150.0);
        let further_off = at(-180.0);
        assert!(!partly_off.is_empty());
        let moved: Vec<_> = partly_off
            .iter()
            .map(|place| Rectangle::new((place.loc.x - 30, place.loc.y).into(), place.size))
            .collect();
        assert_eq!(further_off, moved, "the same pictures, moved");
    }

    fn card_row(row: u32, color: [f32; 4]) -> meridian_canvas::Edit {
        meridian_canvas::Edit::Node {
            id: node_id(10 + row),
            node: NodeData::Rectangle(Filled {
                rect: Rect {
                    x: 20.0,
                    y: row as f32 * 66.0 + 10.0,
                    width: 260.0,
                    height: 50.0,
                },
                radii: [0.0; 4],
                color,
                bottom: None,
                border: None,
            }),
        }
    }

    fn shade(row: u32) -> [f32; 4] {
        let shade = (row % 5) as f32 / 5.0;
        [shade, 1.0 - shade, 0.5, 1.0]
    }

    fn card(scrolled: f32, more: Vec<(u32, NodeData)>) -> Model {
        let mut edits = vec![
            moved_to(scrolled),
            meridian_canvas::Edit::Node {
                id: node_id(3),
                node: NodeData::Group(Group {
                    clip: Some(meridian_canvas::Clip {
                        rect: Rect {
                            x: 10.0,
                            y: 0.0,
                            width: 280.0,
                            height: 40.0 * 66.0,
                        },
                        radii: [12.0; 4],
                        fade: At { x: 0.0, y: 0.0 },
                    }),
                    ..Group::default()
                }),
            },
        ];
        edits.extend((0..40).map(|row| card_row(row, shade(row))));
        let mut children: Vec<NodeId> = (0..40).map(|row| node_id(10 + row)).collect();
        for (number, node) in more {
            edits.push(meridian_canvas::Edit::Node {
                id: node_id(number),
                node,
            });
            children.push(node_id(number));
        }
        edits.extend([
            meridian_canvas::Edit::Children {
                group: node_id(3),
                children,
            },
            meridian_canvas::Edit::Children {
                group: node_id(2),
                children: vec![node_id(3)],
            },
        ]);
        tree(edits, vec![node_id(2)])
    }

    fn moved_to(scrolled: f32) -> meridian_canvas::Edit {
        meridian_canvas::Edit::Node {
            id: node_id(2),
            node: NodeData::Group(Group {
                translation: At {
                    x: 0.0,
                    y: -scrolled,
                },
                ..Group::default()
            }),
        }
    }

    #[test]
    fn a_card_shows_what_changed_in_it_in_sight_or_out_of_it() {
        let mut gpu = Gpu::any().expect("a GPU");
        let drawing = (Glyphs::default(), Icons::default(), RefCell::default());
        let resources = Resources::default();
        let now = Instant::now();
        let mut pixels_of = |model: &mut Model| {
            let drawn = elements(
                model,
                &resources,
                &mut gpu.renderer,
                at_one(),
                painting_at(now, &drawing),
            );
            shown(&mut gpu, drawn)
        };
        let mut model = card(0.0, Vec::new());
        // Its second tile drawn, then kept out of sight.
        for scrolled in [0.0, 300.0, 0.0] {
            model
                .tree
                .apply(moved_to(scrolled), &mut Vec::new())
                .expect("moved");
            pixels_of(&mut model);
        }
        let red = [1.0, 0.0, 0.0, 1.0];
        let blue = [0.0, 0.0, 1.0, 1.0];
        model
            .tree
            .apply(card_row(3, red), &mut Vec::new())
            .expect("set");
        model
            .tree
            .apply(card_row(10, blue), &mut Vec::new())
            .expect("set");
        let mut fresh = card(0.0, vec![]);
        fresh
            .tree
            .apply(card_row(3, red), &mut Vec::new())
            .expect("set");
        fresh
            .tree
            .apply(card_row(10, blue), &mut Vec::new())
            .expect("set");
        assert!(
            pixels_of(&mut model) == pixels_of(&mut fresh),
            "a row in sight changed"
        );
        model
            .tree
            .apply(moved_to(300.0), &mut Vec::new())
            .expect("moved");
        fresh
            .tree
            .apply(moved_to(300.0), &mut Vec::new())
            .expect("moved");
        let mut drawn_once = card(300.0, vec![]);
        drawn_once
            .tree
            .apply(card_row(3, red), &mut Vec::new())
            .expect("set");
        drawn_once
            .tree
            .apply(card_row(10, blue), &mut Vec::new())
            .expect("set");
        let expected = pixels_of(&mut drawn_once);
        assert!(
            pixels_of(&mut model) == expected,
            "a row changed out of sight comes into it"
        );
    }

    #[test]
    fn a_card_shows_an_image_it_holds_as_the_image_changes() {
        let mut gpu = Gpu::any().expect("a GPU");
        let drawing = (Glyphs::default(), Icons::default(), RefCell::default());
        let now = Instant::now();
        let image = NodeData::Image(Image {
            rect: Rect {
                x: 40.0,
                y: 100.0,
                width: 80.0,
                height: 80.0,
            },
            image: meridian_canvas::ImageId(1),
            source: None,
            radii: [0.0; 4],
            blocks: 0,
            transform: meridian_canvas::Transform::Normal,
        });
        let filled =
            |renderer: &mut Renderer, resources: &mut Resources, [blue, green, red]: [u8; 3]| {
                let pixels: Vec<u8> = [blue, green, red, 255].repeat(16 * 16);
                let texture = renderer
                    .import_memory(
                        &pixels,
                        drm_fourcc::DrmFourcc::Argb8888 as u32,
                        (16, 16),
                        64,
                        false,
                    )
                    .expect("an image");
                resources.set_image(
                    1,
                    model::Image {
                        texture,
                        held: None,
                        content: None,
                    },
                );
            };
        let mut resources = Resources::default();
        filled(&mut gpu.renderer, &mut resources, [0, 0, 255]);
        let mut model = card(0.0, vec![(60, image.clone())]);
        let drawn = elements(
            &mut model,
            &resources,
            &mut gpu.renderer,
            at_one(),
            painting_at(now, &drawing),
        );
        let before = shown(&mut gpu, drawn);
        filled(&mut gpu.renderer, &mut resources, [255, 0, 0]);
        let drawn = elements(
            &mut model,
            &resources,
            &mut gpu.renderer,
            at_one(),
            painting_at(now, &drawing),
        );
        let after = shown(&mut gpu, drawn);
        let mut fresh = card(0.0, vec![(60, image)]);
        let drawn = elements(
            &mut fresh,
            &resources,
            &mut gpu.renderer,
            at_one(),
            painting_at(now, &drawing),
        );
        assert!(after != before, "the image changed");
        assert!(
            after == shown(&mut gpu, drawn),
            "it shows the image as it is"
        );
    }

    #[test]
    fn what_a_card_holds_that_goes_on_by_itself_is_drawn_every_time() {
        let mut gpu = Gpu::any().expect("a GPU");
        let drawing = (Glyphs::default(), Icons::default(), RefCell::default());
        let resources = Resources::default();
        let rect = Rect {
            x: 40.0,
            y: 100.0,
            width: 60.0,
            height: 60.0,
        };
        let spinner = NodeData::Spinner(meridian_canvas::Spinner {
            rect,
            color: [1.0; 4],
        });
        let glass = NodeData::Glass(meridian_canvas::Glass {
            rect,
            radii: [8.0; 4],
            opacity: 1.0,
            contrast: meridian_canvas::Contrast::None,
            frost: 1,
            fade: 0.0,
        });
        let start = Instant::now();
        let mut spinning = card(0.0, vec![(60, spinner)]);
        let mut glazed = card(0.0, vec![(60, glass)]);
        for frame in 0..3 {
            let now = start + std::time::Duration::from_millis(frame * 16);
            for model in [&mut spinning, &mut glazed] {
                elements(
                    model,
                    &resources,
                    &mut gpu.renderer,
                    at_one(),
                    painting_at(now, &drawing),
                );
            }
            assert!(spinning.spinning, "the spinner turns at frame {frame}");
            assert_eq!(glazed.glass.len(), 1, "the glass shows at frame {frame}");
        }
    }

    #[test]
    fn a_row_on_its_way_in_a_card_is_drawn_where_it_is() {
        let mut gpu = Gpu::any().expect("a GPU");
        let drawing = (Glyphs::default(), Icons::default(), RefCell::default());
        let resources = Resources::default();
        let now = Instant::now();
        let mut model = card(0.0, Vec::new());
        elements(
            &mut model,
            &resources,
            &mut gpu.renderer,
            at_one(),
            painting_at(now, &drawing),
        );
        let mut bytes = Vec::new();
        meridian_canvas::Edit::Animate(meridian_canvas::Animation {
            node: node_id(12),
            channel: Channel::Bounds,
            target: [120.0, 142.0, 100.0, 50.0],
            velocity: None,
            curve: meridian_canvas::Curve::Spring { response: 1.0 },
            cookie: 0,
        })
        .write(&mut bytes);
        model.apply(&bytes, now, model::Pace::default());
        let sooner = now + std::time::Duration::from_millis(100);
        elements(
            &mut model,
            &resources,
            &mut gpu.renderer,
            at_one(),
            painting_at(sooner, &drawing),
        );
        let later = now + std::time::Duration::from_millis(200);
        let row = &model.tree.get(node_id(12)).expect("the row").data;
        let shown_row = model.shown(node_id(12), row, later).into_owned();
        let drawn = elements(
            &mut model,
            &resources,
            &mut gpu.renderer,
            at_one(),
            painting_at(later, &drawing),
        );
        let mut fresh = card(0.0, Vec::new());
        fresh
            .tree
            .apply(
                meridian_canvas::Edit::Node {
                    id: node_id(12),
                    node: shown_row,
                },
                &mut Vec::new(),
            )
            .expect("set");
        let expected = elements(
            &mut fresh,
            &resources,
            &mut gpu.renderer,
            at_one(),
            painting_at(later, &drawing),
        );
        assert!(shown(&mut gpu, drawn) == shown(&mut gpu, expected));
    }

    fn written(resources: &mut Resources) -> (u32, NodeData) {
        use skrifa::MetadataProvider;

        const SANS: &str = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../meridian-testing/fonts/InterVariable.ttf"
        );
        let bytes = std::fs::read(SANS).expect("the tests' font");
        let face = crate::face::Face::of(
            &meridian_text::FontData::new(meridian_text::Blob::from(bytes), 0),
            &[],
        )
        .expect("a face");
        let glyphs = "Keyboard"
            .chars()
            .zip(0..)
            .map(|(letter, at)| meridian_canvas::Glyph {
                id: face.font().charmap().map(letter).expect("a glyph").to_u32(),
                offset: At {
                    x: at as f32 * 9.0,
                    y: 0.0,
                },
            })
            .collect();
        resources.set_font(1, std::sync::Arc::new(face));
        let text = NodeData::Text(Text {
            origin: At { x: 40.0, y: 120.0 },
            font: meridian_canvas::FontId(1),
            size: 15.0,
            color: [0.0, 0.0, 0.0, 1.0],
            glyphs,
        });
        (60, text)
    }

    #[test]
    fn a_card_moved_by_part_of_a_pixel_is_drawn_where_it_is() {
        let mut gpu = Gpu::any().expect("a GPU");
        let drawing = (Glyphs::default(), Icons::default(), RefCell::default());
        let mut resources = Resources::default();
        let text = written(&mut resources);
        let now = Instant::now();
        let mut model = card(0.0, vec![text.clone()]);
        elements(
            &mut model,
            &resources,
            &mut gpu.renderer,
            at_one(),
            painting_at(now, &drawing),
        );
        let half = Spot {
            origin: Point::from((0.5, 0.5)),
            ..at_one()
        };
        let drawn = elements(
            &mut model,
            &resources,
            &mut gpu.renderer,
            half,
            painting_at(now, &drawing),
        );
        let expected = elements(
            &mut card(0.0, vec![text]),
            &resources,
            &mut gpu.renderer,
            half,
            painting_at(now, &drawing),
        );
        assert!(shown(&mut gpu, drawn) == shown(&mut gpu, expected));
    }

    #[test]
    fn a_scroll_view_at_rest_fades_as_it_did() {
        let mut gpu = Gpu::any().expect("a GPU");
        let drawing = (Glyphs::default(), Icons::default(), RefCell::default());
        let resources = Resources::default();
        let now = Instant::now();
        let mut model = scrolled(40.0);
        let mut frames = Vec::new();
        for _ in 0..3 {
            let drawn = elements(
                &mut model,
                &resources,
                &mut gpu.renderer,
                at_one(),
                painting_at(now, &drawing),
            );
            frames.push(shown(&mut gpu, drawn));
        }
        assert!(frames[0] == frames[1] && frames[1] == frames[2]);
    }

    #[test]
    fn glass_in_a_cut_group_is_cut_where_the_canvas_shows_stretched() {
        let mut gpu = Gpu::any().expect("a GPU");
        let drawing = (Glyphs::default(), Icons::default(), RefCell::default());
        let resources = Resources::default();
        let cut = meridian_canvas::Clip {
            rect: Rect {
                x: 20.0,
                y: 20.0,
                width: 200.0,
                height: 200.0,
            },
            radii: [0.0; 4],
            fade: At { x: 0.0, y: 0.0 },
        };
        let glass = meridian_canvas::Glass {
            rect: Rect {
                x: 40.0,
                y: 40.0,
                width: 100.0,
                height: 100.0,
            },
            radii: [0.0; 4],
            opacity: 1.0,
            contrast: meridian_canvas::Contrast::None,
            frost: 3,
            fade: 0.0,
        };
        let edits = vec![
            meridian_canvas::Edit::Node {
                id: node_id(2),
                node: NodeData::Group(Group {
                    clip: Some(cut),
                    ..Group::default()
                }),
            },
            meridian_canvas::Edit::Node {
                id: node_id(3),
                node: NodeData::Glass(glass),
            },
            meridian_canvas::Edit::Children {
                group: node_id(2),
                children: vec![node_id(3)],
            },
        ];
        let mut model = tree(edits, vec![node_id(2)]);
        let spot = Spot {
            origin: Point::from((500.0, 300.0)),
            scale: Scale::from(1.0),
            alpha: 1.0,
        };
        let painting = Painting {
            stretch: Scale::from(0.5),
            ..painting_at(Instant::now(), &drawing)
        };
        let drawn = elements(&mut model, &resources, &mut gpu.renderer, spot, painting);
        let pane = model.glass.first().expect("a pane");
        let mark = drawn
            .iter()
            .find(|element| element.id == pane.id)
            .expect("its mark");
        let rect = pane.placed.rect;
        let middle = Point::from((
            rect.loc.x + rect.size.w / 2.0,
            rect.loc.y + rect.size.h / 2.0,
        ));
        assert!(
            mark.clip.is_none_or(|clip| clip.to_f64().contains(middle)),
            "the pane at {rect:?} is cut to {:?}",
            mark.clip
        );
    }

    #[test]
    fn a_canvas_cut_to_a_fractional_window_shape_matches_one_picture_and_keeps_interior_direct() {
        let mut gpu = Gpu::any().expect("a GPU");
        let drawing = (Glyphs::default(), Icons::default(), RefCell::default());
        let resources = Resources::default();
        let now = Instant::now();
        let make_model = || {
            tree(
                vec![
                    meridian_canvas::Edit::Node {
                        id: node_id(2),
                        node: NodeData::Rectangle(Filled {
                            rect: Rect {
                                x: 0.0,
                                y: 0.0,
                                width: 300.0,
                                height: 200.0,
                            },
                            radii: [0.0; 4],
                            color: [0.2, 0.5, 0.9, 1.0],
                            bottom: None,
                            border: None,
                        }),
                    },
                    meridian_canvas::Edit::Node {
                        id: node_id(3),
                        node: NodeData::Rectangle(Filled {
                            rect: Rect {
                                x: 40.0,
                                y: 30.0,
                                width: 220.0,
                                height: 140.0,
                            },
                            radii: [8.0; 4],
                            color: [0.95, 0.3, 0.2, 1.0],
                            bottom: None,
                            border: None,
                        }),
                    },
                ],
                vec![node_id(2), node_id(3)],
            )
        };
        let spot = Spot {
            origin: Point::from((50.25, 40.5)),
            scale: Scale::from(1.75),
            alpha: 1.0,
        };
        let shape_rect = Rectangle::new((50.25, 40.5).into(), (525.0, 350.0).into());
        let radii = Radii::all(12.0 * 1.75);
        let painting = Painting {
            shape: Some((shape_rect, radii)),
            ..painting_at(now, &drawing)
        };
        let mut model = make_model();
        let drawn = elements(&mut model, &resources, &mut gpu.renderer, spot, painting);
        // Interior elements stay direct instead of flattening into one full-window picture.
        assert!(
            drawn.len() > 4,
            "expected four corners and direct interior elements, got {}",
            drawn.len()
        );
        let actual = shown(&mut gpu, drawn);

        // Compare against a single full-window offscreen layer cut to the edge-rounded shape.
        let mut ref_model = make_model();
        let unshaped = elements(
            &mut ref_model,
            &resources,
            &mut gpu.renderer,
            spot,
            painting_at(now, &drawing),
        );
        let loc = shape_rect.loc.to_i32_round();
        let end = (shape_rect.loc + shape_rect.size.to_point()).to_i32_round();
        let snapped = Rectangle::new(loc, (end - loc).to_size());
        let look = Look {
            clip: Some((snapped.to_f64(), radii)),
            blur: (0.0, 0.0),
            brightness: 1.0,
            saturation: 1.0,
            shadows: Vec::new(),
            fade: [0.0; 4],
            opacity: 1.0,
        };
        let surface = spot.physical(whole(&ref_model));
        let mut ref_layer = Layer::default();
        let ref_elems = ref_layer
            .elements(&mut gpu.renderer, unshaped, &look, (surface, false), "ref")
            .expect("ref layer");
        let expected = shown(&mut gpu, ref_elems);
        let max_diff = actual
            .iter()
            .zip(&expected)
            .map(|(&a, &b)| a.abs_diff(b))
            .max()
            .unwrap_or(0);
        assert!(
            max_diff <= 1,
            "fractional cut_to differs from single picture by {max_diff}"
        );
    }

    #[test]
    fn a_faded_group_with_disjoint_elements_or_single_text_skips_offscreen_picture() {
        let mut gpu = Gpu::any().expect("a GPU");
        let drawing = (Glyphs::default(), Icons::default(), RefCell::default());
        let mut resources = Resources::default();
        let (_, mut text_data) = written(&mut resources);
        // Extend glyphs past a single RUN chunk within the 300px canvas width
        // so the text emits multiple glyph-run elements.
        if let NodeData::Text(text) = &mut text_data {
            let base = text.glyphs.clone();
            text.glyphs.clear();
            for row in 0..8 {
                for (i, g) in base.iter().enumerate() {
                    text.glyphs.push(meridian_canvas::Glyph {
                        id: g.id,
                        offset: At {
                            x: i as f32 * 9.0,
                            y: row as f32 * 18.0,
                        },
                    });
                }
            }
        }
        let mut model = tree(
            vec![
                meridian_canvas::Edit::Node {
                    id: node_id(2),
                    node: NodeData::Group(Group {
                        opacity: 0.65,
                        ..Group::default()
                    }),
                },
                meridian_canvas::Edit::Node {
                    id: node_id(3),
                    node: NodeData::Rectangle(Filled {
                        rect: Rect {
                            x: 10.0,
                            y: 10.0,
                            width: 40.0,
                            height: 40.0,
                        },
                        radii: [0.0; 4],
                        color: [1.0, 0.0, 0.0, 1.0],
                        bottom: None,
                        border: None,
                    }),
                },
                meridian_canvas::Edit::Node {
                    id: node_id(4),
                    node: NodeData::Rectangle(Filled {
                        rect: Rect {
                            x: 80.0,
                            y: 10.0,
                            width: 40.0,
                            height: 40.0,
                        },
                        radii: [0.0; 4],
                        color: [0.0, 1.0, 0.0, 1.0],
                        bottom: None,
                        border: None,
                    }),
                },
                meridian_canvas::Edit::Children {
                    group: node_id(2),
                    children: vec![node_id(3), node_id(4)],
                },
                meridian_canvas::Edit::Node {
                    id: node_id(5),
                    node: NodeData::Group(Group {
                        opacity: 0.65,
                        ..Group::default()
                    }),
                },
                meridian_canvas::Edit::Node {
                    id: node_id(6),
                    node: text_data,
                },
                meridian_canvas::Edit::Children {
                    group: node_id(5),
                    children: vec![node_id(6)],
                },
            ],
            vec![node_id(2), node_id(5)],
        );
        let drawn = elements(
            &mut model,
            &resources,
            &mut gpu.renderer,
            at_one(),
            painting_at(Instant::now(), &drawing),
        );
        assert!(
            drawn.len() >= 4,
            "expected direct elements, got {}",
            drawn.len()
        );
        assert!(
            model.pictures.layers.until(PICTURES_KEPT_FOR).is_none(),
            "expected no offscreen group picture for disjoint elements or single faded text"
        );
    }

    #[test]
    fn nested_scaled_groups_bound_cumulative_scale_and_blur() {
        let scaled = Group {
            scale: At {
                x: meridian_canvas::limits::SCALE,
                y: meridian_canvas::limits::SCALE,
            },
            ..Group::default()
        };
        let blurred = Group {
            filter: Some(Filter {
                blur: 100.0,
                brightness: 1.0,
                saturation: 1.0,
            }),
            ..scaled.clone()
        };
        let placed = Placing {
            offset: (0.0, 0.0),
            scale: (1.0, 1.0),
        }
        .within(&scaled)
        .within(&scaled)
        .within(&blurred);
        let max_scale = f64::from(meridian_canvas::limits::SCALE);
        assert!(
            placed.scale.0 <= max_scale && placed.scale.1 <= max_scale,
            "cumulative scale {:?} exceeded {max_scale}",
            placed.scale
        );
        let drawing = (Glyphs::default(), Icons::default(), RefCell::default());
        let group_look = look(
            &blurred,
            placed,
            at_one(),
            painting_at(Instant::now(), &drawing),
            [0.0; 4],
        );
        let max_blur = f64::from(meridian_canvas::limits::BLUR);
        assert!(
            group_look.blur.0 <= max_blur && group_look.blur.1 <= max_blur,
            "blur {:?} exceeded {max_blur}",
            group_look.blur
        );
    }

    #[test]
    fn nested_scaled_groups_with_blur_draw_without_overflow() {
        let mut gpu = Gpu::any().expect("a GPU");
        let drawing = (Glyphs::default(), Icons::default(), RefCell::default());
        let scaled = Group {
            scale: At {
                x: meridian_canvas::limits::SCALE,
                y: meridian_canvas::limits::SCALE,
            },
            ..Group::default()
        };
        let blurred = Group {
            filter: Some(Filter {
                blur: 0.01,
                brightness: 1.0,
                saturation: 1.0,
            }),
            ..scaled.clone()
        };
        let rect = Filled {
            rect: Rect {
                x: 0.0,
                y: 0.0,
                width: 1.0,
                height: 1.0,
            },
            radii: [0.0; 4],
            color: [1.0, 0.0, 0.0, 1.0],
            bottom: None,
            border: None,
        };
        let mut edits: Vec<_> = (2..=5)
            .map(|id| meridian_canvas::Edit::Node {
                id: node_id(id),
                node: NodeData::Group(scaled.clone()),
            })
            .collect();
        edits.push(meridian_canvas::Edit::Node {
            id: node_id(6),
            node: NodeData::Group(blurred),
        });
        edits.push(meridian_canvas::Edit::Node {
            id: node_id(7),
            node: NodeData::Rectangle(rect),
        });
        edits.extend((2..=6).map(|id| meridian_canvas::Edit::Children {
            group: node_id(id),
            children: vec![node_id(id + 1)],
        }));
        let mut model = tree(edits, vec![node_id(2)]);
        let drawn = elements(
            &mut model,
            &Resources::default(),
            &mut gpu.renderer,
            at_one(),
            painting_at(Instant::now(), &drawing),
        );
        assert!(!drawn.is_empty());
    }

    #[test]
    fn a_turned_group_entering_a_clipped_parent_is_not_culled() {
        let mut gpu = Gpu::any().expect("a GPU");
        let drawing = (Glyphs::default(), Icons::default(), RefCell::default());
        let clipped = Group {
            clip: Some(meridian_canvas::Clip {
                rect: Rect {
                    x: 160.0,
                    y: 0.0,
                    width: 160.0,
                    height: 240.0,
                },
                radii: [0.0; 4],
                fade: At { x: 0.0, y: 0.0 },
            }),
            ..Group::default()
        };
        let turned = Group {
            translation: At { x: 160.0, y: 120.0 },
            pivot: At { x: 0.0, y: 0.0 },
            turn: 90.0,
            ..Group::default()
        };
        let rect = Filled {
            rect: Rect {
                x: -60.0,
                y: -100.0,
                width: 40.0,
                height: 40.0,
            },
            radii: [0.0; 4],
            color: [1.0, 0.0, 0.0, 1.0],
            bottom: None,
            border: None,
        };
        let mut model = tree(
            vec![
                meridian_canvas::Edit::Node {
                    id: node_id(2),
                    node: NodeData::Group(clipped),
                },
                meridian_canvas::Edit::Node {
                    id: node_id(3),
                    node: NodeData::Group(turned),
                },
                meridian_canvas::Edit::Node {
                    id: node_id(4),
                    node: NodeData::Rectangle(rect),
                },
                meridian_canvas::Edit::Children {
                    group: node_id(3),
                    children: vec![node_id(4)],
                },
                meridian_canvas::Edit::Children {
                    group: node_id(2),
                    children: vec![node_id(3)],
                },
            ],
            vec![node_id(2)],
        );
        let mut painting = painting_at(Instant::now(), &drawing);
        painting.area = Some(Rectangle::new((160, 0).into(), (160, 240).into()));
        let drawn = elements(
            &mut model,
            &Resources::default(),
            &mut gpu.renderer,
            at_one(),
            painting,
        );
        let pixels = shown(&mut gpu, drawn);
        let at = ((80 * DISPLAY.0 + 240) * 4) as usize;
        assert_eq!(
            &pixels[at..at + 4],
            &[255, 0, 0, 255],
            "rotated group inside clipped parent was culled"
        );
    }

    fn zero_scale_animated_model(now: Instant) -> Model {
        let ancestor = Group {
            scale: At { x: 0.0, y: 1.0 },
            ..Group::default()
        };
        let child = Group {
            scale: At { x: 0.5, y: 0.5 },
            ..Group::default()
        };
        let rect = Filled {
            rect: Rect {
                x: 0.0,
                y: 0.0,
                width: 80.0,
                height: 60.0,
            },
            radii: [8.0; 4],
            color: [1.0, 0.0, 0.0, 1.0],
            bottom: None,
            border: None,
        };
        let mut model = tree(
            vec![
                meridian_canvas::Edit::Node {
                    id: node_id(2),
                    node: NodeData::Group(ancestor),
                },
                meridian_canvas::Edit::Node {
                    id: node_id(3),
                    node: NodeData::Group(child),
                },
                meridian_canvas::Edit::Node {
                    id: node_id(4),
                    node: NodeData::Rectangle(rect),
                },
                meridian_canvas::Edit::Children {
                    group: node_id(3),
                    children: vec![node_id(4)],
                },
                meridian_canvas::Edit::Children {
                    group: node_id(2),
                    children: vec![node_id(3)],
                },
            ],
            vec![node_id(2)],
        );
        let mut bytes = Vec::new();
        meridian_canvas::Edit::Animate(meridian_canvas::Animation {
            node: node_id(3),
            channel: Channel::Scale,
            target: [1.0, 1.0, 0.0, 0.0],
            velocity: None,
            curve: meridian_canvas::Curve::Spring { response: 1.0 },
            cookie: 0,
        })
        .write(&mut bytes);
        model.apply(&bytes, now, model::Pace::default());
        model
    }

    #[test]
    fn zero_scale_ancestor_disables_resize_without_nan() {
        let mut gpu = Gpu::any().expect("a GPU");
        let drawing = (Glyphs::default(), Icons::default(), RefCell::default());
        let now = Instant::now();
        let mut model = zero_scale_animated_model(now);

        let later = now + std::time::Duration::from_millis(50);
        let content = &model.tree.get(node_id(3)).expect("child group").data;
        let NodeData::Group(animated) = model.shown(node_id(3), content, later).into_owned() else {
            panic!("expected child group");
        };

        let resources = Resources::default();
        let mut layers = Layers::default();
        let mut shapes = Shapes::default();
        let bounds = Rectangle::from_size(Size::from(DISPLAY));
        let building = Building {
            canvas: &model,
            resources: &resources,
            layers: &mut layers,
            shapes: &mut shapes,
            glass: Vec::new(),
            renderer: &mut gpu.renderer,
            spot: at_one(),
            painting: painting_at(later, &drawing),
            bounds,
            surface: bounds,
            spinning: false,
            cuts: Vec::new(),
            clips: Vec::new(),
            stuck: Vec::new(),
            reach: Reach::new(&model, later),
        };
        for ancestor_scale in [(0.0, 1.0), (1.0, 0.0)] {
            let placing = Placing {
                offset: (0.0, 0.0),
                scale: ancestor_scale,
            };
            assert!(
                building.resize(node_id(3), &animated, placing).is_none(),
                "zero-scale ancestor {ancestor_scale:?} must not produce a resize transform"
            );
        }
        drop(building);

        let drawn = elements(
            &mut model,
            &resources,
            &mut gpu.renderer,
            at_one(),
            painting_at(later, &drawing),
        );
        assert!(drawn.is_empty());
    }

    #[test]
    fn resize_between_rejects_non_positive_and_non_finite_scales() {
        let placing = |scale| Placing {
            offset: (0.0, 0.0),
            scale,
        };
        assert!(Resize::between(placing((0.0, 1.0)), placing((0.0, 1.0)), at_one()).is_none());
        assert!(Resize::between(placing((-1.0, 1.0)), placing((1.0, 1.0)), at_one()).is_none());
        assert!(Resize::between(placing((f64::NAN, 1.0)), placing((1.0, 1.0)), at_one()).is_none());
        assert!(
            Resize::between(placing((1.0, 1.0)), placing((f64::INFINITY, 1.0)), at_one()).is_none()
        );
        assert!(Resize::between(placing((1e-300, 1.0)), placing((1e20, 1.0)), at_one()).is_none());
        let collapsed =
            Resize::between(placing((1.0, 1.0)), placing((0.0, 0.5)), at_one()).expect("finite");
        assert!(collapsed.times.0.abs() < 1e-12 && (collapsed.times.1 - 0.5).abs() < 1e-12);
    }
}
