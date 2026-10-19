//! A canvas' tree drawn as elements: each node placed by the groups above
//! it, at the output's own scale, with its animations where they are.

mod layer;

use std::{cell::RefCell, collections::HashSet, time::Instant};

use meridian_canvas::{
    Contrast as CanvasContrast, Filter, Glass, Group, Image, NodeData, NodeId, Rect,
    Rectangle as Filled, Shadow, Text, limits,
};
use meridian_vulkan::{Renderer, Texture};

pub use self::layer::Layers;
use self::layer::{Cast, Look};
use super::{
    OutputElement,
    glass::Placed,
    rounded::{Radii, RoundedRect, shaped, unit_space},
    target::Target,
    text::{Glyphs, PAGE, Placed as PlacedGlyph, RUN, Run},
};
use crate::{
    canvas::{Canvas, image_of},
    geometry::{Buffer, Logical, Physical, Point, Rectangle, Scale},
    glass::Contrast,
    renderer::programs::{box_shadow, glyphs},
    scene::{Draw, Element, Id, Input, Sampled},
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
}

#[derive(Debug, Clone, Copy)]
struct Placing {
    offset: (f64, f64),
    scale: (f64, f64),
}

impl Placing {
    fn within(&self, group: &Group) -> Self {
        Self {
            offset: (
                self.offset.0 + f64::from(group.translation.x) * self.scale.0,
                self.offset.1 + f64::from(group.translation.y) * self.scale.1,
            ),
            scale: (
                self.scale.0 * f64::from(group.scale.x),
                self.scale.1 * f64::from(group.scale.y),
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

/// A pane of glass of a canvas, as it was last drawn: its element, which
/// draws nothing, marks where among an output's elements the blur of what
/// is behind the canvas goes, under all the canvas draws.
#[derive(Debug, Clone, Copy)]
pub struct GlassPane {
    pub id: Id,
    pub placed: Placed,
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
    canvas: &mut Canvas,
    renderer: &mut Renderer,
    spot: Spot,
    painting: Painting<'_>,
) -> Vec<OutputElement> {
    let Some(root) = canvas.tree.root() else {
        return Vec::new();
    };
    let (width, height) = canvas.tree.size();
    let surface = spot.physical(Rectangle::from_size(
        (f64::from(width), f64::from(height)).into(),
    ));
    let Some(bounds) = painting
        .area
        .map_or(Some(surface), |area| area.intersection(surface))
    else {
        return Vec::new();
    };
    let mut layers = std::mem::take(&mut canvas.layers);
    let mut building = Building {
        canvas,
        layers: &mut layers,
        layered: HashSet::new(),
        glass: Vec::new(),
        renderer,
        spot,
        painting,
        bounds,
    };
    let whole = Placing {
        offset: (0.0, 0.0),
        scale: (1.0, 1.0),
    };
    let mut drawn = Vec::new();
    building.node(root, whole, 1, &mut drawn);
    building.rasterize();
    let layered = std::mem::take(&mut building.layered);
    let glass = std::mem::take(&mut building.glass);
    layers.keep(&layered);
    canvas.layers = layers;
    if !glass.is_empty() {
        // As a surface's glass does, the blur of what is behind the canvas
        // goes under all it draws, its panes in the order they come.
        let (panes, over): (Vec<_>, Vec<_>) = drawn
            .into_iter()
            .partition(|element| glass.iter().any(|pane| pane.id == element.id));
        drawn = std::iter::once(marker(canvas.floor, surface.loc))
            .chain(panes)
            .chain(over)
            .collect();
    }
    canvas.glass = glass;
    drawn.reverse();
    for element in &mut drawn {
        *element = element.clone().clipped(surface);
        if spot.alpha < 1.0 {
            element.alpha *= spot.alpha;
            element.opaque.clear();
        }
    }
    drawn
}

struct Building<'a, 'b> {
    canvas: &'a Canvas,
    layers: &'a mut Layers,
    layered: HashSet<NodeId>,
    glass: Vec<GlassPane>,
    renderer: &'a mut Renderer,
    spot: Spot,
    painting: Painting<'b>,
    bounds: Rectangle<i32, Physical>,
}

impl Building<'_, '_> {
    fn node(&mut self, id: NodeId, placing: Placing, depth: usize, drawn: &mut Vec<OutputElement>) {
        let canvas = self.canvas;
        let Ok(node) = canvas.tree.get(id) else {
            return;
        };
        let ids = node.attached.ids;
        let (spot, painting) = (self.spot, self.painting);
        match self.canvas.shown(id, &node.data, painting.now) {
            NodeData::Group(group) => self.group(id, &group, placing, depth, drawn),
            NodeData::Rectangle(filled) => rectangle(drawn, ids, &filled, placing, spot, painting),
            NodeData::Image(image) => {
                drawn.extend(picture(self.canvas, ids[0], &image, placing, spot));
            }
            NodeData::Shadow(shadow) => {
                drawn.extend(cast(ids[0], &shadow, placing, spot, painting));
            }
            NodeData::Glass(glass) => {
                if let Some(pane) = pane(ids[0], &glass, placing, spot) {
                    drawn.push(marker(pane.id, pane.placed.rect.loc.to_i32_round()));
                    self.glass.push(pane);
                }
            }
            NodeData::Text(text) => self.text(&node.attached.runs, &text, placing, drawn),
            NodeData::Icon(_) | NodeData::Path(_) => {}
        }
    }

    fn text(
        &mut self,
        runs: &RefCell<Vec<Id>>,
        text: &Text,
        placing: Placing,
        drawn: &mut Vec<OutputElement>,
    ) {
        let Some(face) = self
            .canvas
            .resources
            .get()
            .borrow()
            .font(text.font)
            .cloned()
        else {
            return;
        };
        if text.color[3] <= 0.0 {
            return;
        }
        let (spot, painting) = (self.spot, self.painting);
        let across = placing.scale.0 * spot.scale.x;
        let down = placing.scale.1 * spot.scale.y;
        let run = Run {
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
        let placed = match painting.glyphs.place(self.renderer, run, pens, self.bounds) {
            Ok(placed) => placed,
            Err(error) => {
                tracing::warn!("cannot place a canvas text's glyphs: {error}");
                return;
            }
        };
        let color = premultiplied(text.color, painting);
        let mut runs = runs.borrow_mut();
        let pieces = placed
            .chunk_by(|one, other| one.page.same(&other.page))
            .flat_map(|page| page.chunks(RUN));
        for (at, piece) in pieces.enumerate() {
            if runs.len() <= at {
                runs.push(Id::new());
            }
            drawn.push(glyph_run(runs[at], piece, color));
        }
    }

    fn rasterize(&mut self) {
        if let Err(error) = self.painting.glyphs.flush(self.renderer) {
            tracing::warn!("cannot rasterize a canvas text's glyphs: {error}");
        }
    }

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
        let placed = placing.within(group);
        let mut inner = Vec::new();
        for &child in node.children() {
            self.node(child, placed, depth + 1, &mut inner);
        }
        if let Some(clip) = group.clip {
            let cut = self.spot.physical(placed.rect(clip.rect));
            for element in &mut inner {
                *element = element.clone().clipped(cut);
            }
        }
        let look = look(group, placed, self.spot, self.painting);
        if look.plain() && !(group.opacity < 1.0 && inner.len() > 1) {
            if group.opacity < 1.0 {
                for element in &mut inner {
                    element.alpha *= group.opacity;
                    element.opaque.clear();
                }
            }
            drawn.extend(inner);
            return;
        }
        // Glass shows what is behind the surface, which a picture of the
        // group cannot hold: its panes go under the picture, faded and cut
        // square with it.
        let (mut panes, mut inner): (Vec<_>, Vec<_>) = inner
            .into_iter()
            .partition(|element| self.glass.iter().any(|pane| pane.id == element.id));
        for pane in &mut panes {
            pane.alpha *= group.opacity;
        }
        drawn.append(&mut panes);
        inner.reverse();
        self.rasterize();
        self.layered.insert(id);
        let layer = self.layers.of(id);
        match layer.elements(self.renderer, inner, &look, self.bounds) {
            Ok(mut elements) => {
                elements.reverse();
                drawn.extend(elements);
            }
            Err(error) => tracing::warn!("cannot draw a canvas group on its own: {error}"),
        }
    }
}

fn marker(id: Id, at: Point<i32, Physical>) -> OutputElement {
    Element::new(id, Rectangle::new(at, (0, 0).into()), Draw::Solid([0.0; 4]))
}

fn glyph_run(id: Id, glyphs: &[PlacedGlyph], color: [f32; 4]) -> OutputElement {
    let geometry = glyphs
        .iter()
        .map(|glyph| glyph.place)
        .reduce(Rectangle::merge)
        .unwrap_or_default();
    let mut places = [[0.0; 4]; RUN];
    let mut sources = [[0.0; 4]; RUN];
    for ((place, source), glyph) in places.iter_mut().zip(&mut sources).zip(glyphs) {
        let from = glyph.place.loc - geometry.loc;
        *place = [
            from.x as f32,
            from.y as f32,
            glyph.place.size.w as f32,
            glyph.place.size.h as f32,
        ];
        *source = [glyph.source.x as f32, glyph.source.y as f32, 0.0, 0.0];
    }
    let params = glyphs::Params {
        color,
        area: [geometry.size.w as f32, geometry.size.h as f32],
        page: [PAGE as f32; 2],
        count: glyphs.len() as f32,
        places,
        sources,
    };
    let sampled = Sampled {
        image: glyphs[0].page.clone(),
        src: Rectangle::from_size((f64::from(PAGE), f64::from(PAGE)).into()),
        transform: crate::geometry::Transform::Normal,
        content: None,
    };
    Element::new(
        id,
        geometry,
        Draw::effect(&glyphs::SHADER, &params, Input::Texture(sampled)),
    )
}

fn pane(id: Id, glass: &Glass, placing: Placing, spot: Spot) -> Option<GlassPane> {
    let rect = spot.exact(placing.rect(glass.rect));
    if rect.size.w <= 0.0 || rect.size.h <= 0.0 || glass.opacity <= 0.0 {
        return None;
    }
    let radii = placing.radii(glass.radii).scaled(spot.scale.x);
    Some(GlassPane {
        id,
        placed: Placed {
            rect,
            radii: [
                radii.top_left,
                radii.top_right,
                radii.bottom_right,
                radii.bottom_left,
            ],
            opacity: glass.opacity,
        },
        contrast: match glass.contrast {
            CanvasContrast::None => Contrast::None,
            CanvasContrast::Dark => Contrast::Dark,
            CanvasContrast::Light => Contrast::Light,
        },
        frost: u32::from(glass.frost),
    })
}

fn look(group: &Group, placed: Placing, spot: Spot, painting: Painting<'_>) -> Look {
    let pixels = (placed.scale.0 * spot.scale.x, placed.scale.1 * spot.scale.y);
    let filter = group.filter.unwrap_or(Filter {
        blur: 0.0,
        brightness: 1.0,
        saturation: 1.0,
    });
    Look {
        clip: group
            .clip
            .filter(|clip| clip.radii.iter().any(|&radius| radius > 0.0))
            .map(|clip| {
                (
                    spot.exact(placed.rect(clip.rect)),
                    placed.radii(clip.radii).scaled(spot.scale.x),
                )
            }),
        blur: (
            f64::from(filter.blur) * pixels.0,
            f64::from(filter.blur) * pixels.1,
        ),
        brightness: filter.brightness,
        saturation: filter.saturation,
        shadows: group
            .shadows
            .iter()
            .filter(|shadow| shadow.color[3] > 0.0)
            .map(|shadow| Cast {
                offset: (
                    f64::from(shadow.offset.x) * pixels.0,
                    f64::from(shadow.offset.y) * pixels.1,
                ),
                // A drop shadow's blur is twice its deviation, as CSS's.
                deviation: (
                    f64::from(shadow.blur) / 2.0 * pixels.0,
                    f64::from(shadow.blur) / 2.0 * pixels.1,
                ),
                color: premultiplied(shadow.color, painting),
            })
            .collect(),
        opacity: group.opacity,
    }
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
        let mut element = RoundedRect::new(fill_id, logical, color, radii, 1.0).element(spot.scale);
        let square = filled.radii.iter().all(|&radius| radius <= 0.0);
        if square && color[3] >= 1.0 {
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
            RoundedRect::new(border_id, logical, color, radii, 1.0)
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
        };
        let painting = Painting {
            now: Instant::now(),
            target: &Target::SDR,
            area: None,
            glyphs: &Glyphs::default(),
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

    #[test]
    fn a_glyph_is_drawn_from_where_it_is_in_its_page() {
        use crate::render::raster::{Outline, Rasterizer, Shape};

        let mut gpu = Gpu::any().expect("a GPU");
        let page = renderer::texture_of(
            &mut gpu.renderer,
            meridian_kms::drm::buffer::DrmFourcc::R8,
            (PAGE, PAGE),
        )
        .expect("a page");
        // Nothing at the page's top left, all covered at (40, 40).
        let mut square = Outline::default();
        square.move_to(0.0, 0.0);
        square.line_to(10.0, 0.0);
        square.line_to(10.0, 10.0);
        square.line_to(0.0, 10.0);
        let lines = square.lines();
        let shape = |lines| Shape {
            lines,
            size: Size::from((10, 10)),
        };
        Rasterizer::default()
            .rasterize(
                &mut gpu.renderer,
                &page,
                &[
                    (shape(&[]), Point::from((0, 0))),
                    (shape(&lines), Point::from((40, 40))),
                ],
            )
            .expect("rasterized");
        let glyph = PlacedGlyph {
            page,
            source: Point::from((40, 40)),
            place: Rectangle::new((20, 30).into(), (10, 10).into()),
        };
        let element = glyph_run(scene::Id::new(), &[glyph], [0.0, 0.0, 1.0, 1.0]);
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
            Rectangle::new((20, 30).into(), (10, 10).into()),
        )
        .expect("read back");
        assert!(
            image
                .pixels
                .chunks_exact(4)
                .all(|pixel| pixel == [0, 0, 255, 255]),
            "{:?}",
            &image.pixels[..8]
        );
    }
}
