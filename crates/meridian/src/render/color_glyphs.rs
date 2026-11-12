//! Color glyphs, as emoji are: a glyph's paint from its font's COLR table
//! worked out in its pixels, as fills of brushes cut to clips and layers
//! merged down by composite modes, for the GPU to draw.

use skrifa::{
    GlyphId, MetadataProvider,
    color::{Brush as FontBrush, ColorPainter, ColorStop, CompositeMode, Extend, Transform},
    instance::{LocationRef, Size as Ppem},
    outline::{DrawSettings, OutlinePen},
    raw::{TableProvider, types::BoundingBox},
};

use drm_fourcc::DrmFourcc;
use meridian_vulkan::{Renderer, Texture, VulkanError};

use super::{
    raster::{Outline, Rasterizer, Rule, Shape, extent},
    shelves::Shelves,
};
use crate::{
    geometry::{Physical, Point, Rectangle, Size, Transform as Turned},
    render::face::Face,
    renderer::{
        self,
        programs::{colr_fill, colr_merge},
    },
    scene::{self, Draw, Drawn, Element, Id, Input, Sampled},
};

/// The most clips one fill or merge is cut to in one draw; more are taken
/// in layers of their own.
pub const MOST_CLIPS: usize = 4;
/// The most stops a brush's color line has, as the fill shader holds.
pub const MOST_STOPS: usize = 32;
/// The largest a color glyph is a side, in pixels.
pub(super) const LARGEST: i32 = 8192;
/// Clear pixels round each glyph, so that none is sampled from beside
/// another.
pub(super) const PADDING: i32 = 1;
const FOREGROUND: u16 = 0xffff;

/// Points from where they are described to where they are drawn: across
/// is `xx x + xy y + dx`, down `yx x + yy y + dy`.
pub type Affine = Transform;

/// What a brush paints, in the space it is described in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Solid,
    Linear {
        from: [f32; 2],
        to: [f32; 2],
    },
    /// Between two circles, the color line running from the first to the
    /// second.
    Radial {
        from: [f32; 2],
        from_radius: f32,
        to: [f32; 2],
        to_radius: f32,
    },
    /// Round a center, clockwise in degrees, as skrifa gives it.
    Sweep {
        center: [f32; 2],
        start: f32,
        end: f32,
    },
}

/// A color line, or one color, over the space a brush is described in.
#[derive(Debug, Clone, PartialEq)]
pub struct Brush {
    pub kind: Kind,
    /// Offsets from 0 to 1, each with its color premultiplied; one stop
    /// for a solid brush.
    pub stops: Vec<(f32, [f32; 4])>,
    pub extend: Extend,
    /// From the glyph's pixels to the brush's space.
    pub inverse: Affine,
}

/// A clip: an outline in the glyph's pixels, from its top left, the
/// pixels it reaches, and which of them it covers.
#[derive(Debug, Clone, PartialEq)]
pub struct Clip {
    pub lines: Vec<[f32; 4]>,
    pub extent: Rectangle<i32, Physical>,
    pub rule: Rule,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    /// What the clips all cover, painted with the brush over what is there.
    Fill { clips: Vec<usize>, brush: Brush },
    /// What is in it, drawn on its own, merged down over what is there by
    /// the mode, as far as the clips cover; `opacity` of it, merged over
    /// what is there.
    Layer {
        mode: CompositeMode,
        clips: Vec<usize>,
        items: Vec<Item>,
        opacity: f32,
    },
}

/// A color glyph worked out in its pixels.
#[derive(Debug, Clone, PartialEq)]
pub struct Painted {
    /// The pixels it takes from the one its pen is at, padding included.
    pub bounds: Rectangle<i32, Physical>,
    pub clips: Vec<Clip>,
    pub items: Vec<Item>,
    /// Whether it is painted in the color of its text, anywhere.
    pub foreground: bool,
}

/// How a color glyph is drawn: at `ppem` pixels to the em, stretched
/// across by `stretch` and moved `shift` of a pixel right; in `foreground`
/// where it takes the color of its text, straight sRGB.
#[derive(Debug, Clone, Copy)]
pub struct Drawing {
    pub ppem: f32,
    pub stretch: f32,
    pub shift: f32,
    pub foreground: [f32; 4],
}

/// Whether `face` has a color glyph `glyph`.
pub fn colored(face: &Face, glyph: u32) -> bool {
    face.font()
        .color_glyphs()
        .get(GlyphId::new(glyph))
        .is_some()
}

/// The color glyph `glyph` of `face` worked out for `drawing`; none when
/// the face has no such glyph, it paints nothing, or its paint cannot be
/// followed.
pub fn paint(face: &Face, glyph: u32, drawing: Drawing) -> Option<Painted> {
    let font = face.font();
    let color_glyph = font.color_glyphs().get(GlyphId::new(glyph))?;
    let upem = font.head().ok()?.units_per_em();
    let scale = drawing.ppem / f32::from(upem);
    let palettes = font.color_palettes();
    let palette = palettes.get(0);
    let mut painter = Painter {
        face,
        location: face.location().into(),
        palette: palette.as_ref().map_or(&[], |palette| palette.colors()),
        foreground: drawing.foreground,
        transforms: vec![Transform {
            xx: scale * drawing.stretch,
            yx: 0.0,
            xy: 0.0,
            yy: -scale,
            dx: drawing.shift,
            dy: 0.0,
        }],
        clips: Vec::new(),
        clip_stack: Vec::new(),
        layers: vec![Frame {
            mode: CompositeMode::SrcOver,
            base: 0,
            items: Vec::new(),
        }],
        failed: false,
        foreground_used: false,
    };
    color_glyph.paint(face.location(), &mut painter).ok()?;
    if painter.failed || painter.layers.len() != 1 {
        return None;
    }
    let items = painter.layers.pop()?.items;
    let clips = painter.clips;
    let reach = items
        .iter()
        .filter_map(|item| reach(item, &clips))
        .reduce(Rectangle::merge)?;
    let bounds = Rectangle::new(
        (reach.loc.x - PADDING, reach.loc.y - PADDING).into(),
        (reach.size.w + 2 * PADDING, reach.size.h + 2 * PADDING).into(),
    );
    if bounds.size.w > LARGEST || bounds.size.h > LARGEST {
        return None;
    }
    let (x, y) = (bounds.loc.x as f32, bounds.loc.y as f32);
    let clips = clips
        .into_iter()
        .map(|clip| Clip {
            rule: clip.rule,
            lines: clip
                .lines
                .into_iter()
                .map(|[x0, y0, x1, y1]| [x0 - x, y0 - y, x1 - x, y1 - y])
                .collect(),
            extent: Rectangle::new(
                (
                    clip.extent.loc.x - bounds.loc.x,
                    clip.extent.loc.y - bounds.loc.y,
                )
                    .into(),
                clip.extent.size,
            ),
        })
        .collect();
    let moved = Transform {
        dx: x,
        dy: y,
        ..Transform::IDENTITY
    };
    let mut items = items;
    for item in &mut items {
        place(item, moved);
    }
    Some(Painted {
        bounds,
        clips,
        items,
        foreground: painter.foreground_used,
    })
}

fn reach(item: &Item, clips: &[Clip]) -> Option<Rectangle<i32, Physical>> {
    let (cut, inner) = match item {
        Item::Fill { clips, .. } => (clips, None),
        Item::Layer {
            clips: cut, items, ..
        } => (
            cut,
            Some(
                items
                    .iter()
                    .filter_map(|item| reach(item, clips))
                    .reduce(Rectangle::merge),
            ),
        ),
    };
    let clipped = cut
        .iter()
        .map(|&at| Some(clips[at].extent))
        .reduce(|one, other| one?.intersection(other?));
    match (clipped, inner) {
        (Some(clipped), Some(inner)) => clipped?.intersection(inner?),
        (Some(clipped), None) => clipped,
        (None, Some(inner)) => inner,
        (None, None) => None,
    }
}

fn place(item: &mut Item, moved: Transform) {
    match item {
        Item::Fill { brush, .. } => brush.inverse *= moved,
        Item::Layer { items, .. } => {
            for item in items {
                place(item, moved);
            }
        }
    }
}

struct Frame {
    mode: CompositeMode,
    base: usize,
    items: Vec<Item>,
}

struct Painter<'a> {
    face: &'a Face,
    location: LocationRef<'a>,
    palette: &'a [skrifa::color::Color],
    foreground: [f32; 4],
    transforms: Vec<Transform>,
    clips: Vec<Clip>,
    clip_stack: Vec<usize>,
    layers: Vec<Frame>,
    failed: bool,
    foreground_used: bool,
}

impl Painter<'_> {
    fn transform(&self) -> Transform {
        *self.transforms.last().unwrap_or(&Transform::IDENTITY)
    }

    fn layer(&mut self) -> &mut Frame {
        self.layers
            .last_mut()
            .unwrap_or_else(|| unreachable!("the glyph's own layer is never popped"))
    }

    fn base(&self) -> usize {
        self.layers
            .last()
            .map_or(0, |frame| frame.base)
            .min(self.clip_stack.len())
    }

    fn clips(&self) -> &[usize] {
        &self.clip_stack[self.base()..]
    }

    fn clip(&mut self, outline: Outline) {
        let lines = outline.lines();
        let extent = extent(&lines).unwrap_or_default();
        self.clips.push(Clip {
            lines,
            extent,
            rule: Rule::NonZero,
        });
        self.clip_stack.push(self.clips.len() - 1);
    }

    fn color(&mut self, palette_index: u16, alpha: f32) -> [f32; 4] {
        let [red, green, blue, own] = if palette_index == FOREGROUND {
            self.foreground_used = true;
            self.foreground
        } else if let Some(color) = self.palette.get(usize::from(palette_index)) {
            [color.red, color.green, color.blue, color.alpha]
                .map(|channel| f32::from(channel) / 255.0)
        } else {
            self.failed = true;
            [0.0; 4]
        };
        let alpha = own * alpha.clamp(0.0, 1.0);
        [red * alpha, green * alpha, blue * alpha, alpha]
    }

    fn stops(&mut self, stops: &[ColorStop]) -> Vec<(f32, [f32; 4])> {
        if stops.len() > MOST_STOPS {
            self.failed = true;
        }
        stops
            .iter()
            .take(MOST_STOPS)
            .map(|stop| (stop.offset, self.color(stop.palette_index, stop.alpha)))
            .collect()
    }
}

impl ColorPainter for Painter<'_> {
    fn push_transform(&mut self, transform: Transform) {
        let outer = self.transform();
        self.transforms.push(outer * transform);
    }

    fn pop_transform(&mut self) {
        if self.transforms.len() > 1 {
            self.transforms.pop();
        }
    }

    fn push_clip_glyph(&mut self, glyph_id: GlyphId) {
        let mut pen = Pen {
            outline: Outline::default(),
            transform: self.transform(),
        };
        let drawn = self
            .face
            .font()
            .outline_glyphs()
            .get(glyph_id)
            .map(|glyph| {
                glyph.draw(
                    DrawSettings::unhinted(Ppem::unscaled(), self.location),
                    &mut pen,
                )
            });
        if !matches!(drawn, Some(Ok(_))) {
            self.failed = true;
        }
        self.clip(pen.outline);
    }

    fn push_clip_box(&mut self, clip_box: BoundingBox<f32>) {
        let mut pen = Pen {
            outline: Outline::default(),
            transform: self.transform(),
        };
        pen.move_to(clip_box.x_min, clip_box.y_min);
        pen.line_to(clip_box.x_max, clip_box.y_min);
        pen.line_to(clip_box.x_max, clip_box.y_max);
        pen.line_to(clip_box.x_min, clip_box.y_max);
        pen.close();
        self.clip(pen.outline);
    }

    fn pop_clip(&mut self) {
        self.clip_stack.pop();
    }

    fn fill(&mut self, brush: FontBrush<'_>) {
        let transform = self.transform();
        let Some(inverse) = inverted(transform) else {
            // A paint squashed flat covers nothing.
            return;
        };
        let (kind, stops, extend) = match brush {
            FontBrush::Solid {
                palette_index,
                alpha,
            } => (
                Kind::Solid,
                vec![(0.0, self.color(palette_index, alpha))],
                Extend::Pad,
            ),
            FontBrush::LinearGradient {
                p0,
                p1,
                color_stops,
                extend,
            } => (
                Kind::Linear {
                    from: [p0.x, p0.y],
                    to: [p1.x, p1.y],
                },
                self.stops(color_stops),
                extend,
            ),
            FontBrush::RadialGradient {
                c0,
                r0,
                c1,
                r1,
                color_stops,
                extend,
            } => (
                Kind::Radial {
                    from: [c0.x, c0.y],
                    from_radius: r0,
                    to: [c1.x, c1.y],
                    to_radius: r1,
                },
                self.stops(color_stops),
                extend,
            ),
            FontBrush::SweepGradient {
                c0,
                start_angle,
                end_angle,
                color_stops,
                extend,
            } => (
                Kind::Sweep {
                    center: [c0.x, c0.y],
                    start: start_angle,
                    end: end_angle,
                },
                self.stops(color_stops),
                extend,
            ),
        };
        if stops.is_empty() {
            return;
        }
        let brush = Brush {
            kind,
            stops,
            extend,
            inverse,
        };
        let item = cut(self.clips(), |clips| Item::Fill { clips, brush });
        self.layer().items.push(item);
    }

    fn push_layer(&mut self, composite_mode: CompositeMode) {
        let base = self.clip_stack.len();
        self.layers.push(Frame {
            mode: composite_mode,
            base,
            items: Vec::new(),
        });
    }

    fn pop_layer(&mut self) {
        if self.layers.len() < 2 {
            self.failed = true;
            return;
        }
        let Some(frame) = self.layers.pop() else {
            return;
        };
        // Those in force where it began, which its own are all off by now.
        let clips = self
            .clip_stack
            .get(self.base()..frame.base)
            .unwrap_or_default();
        let item = cut(clips, |clips| Item::Layer {
            mode: frame.mode,
            clips,
            items: frame.items,
            opacity: 1.0,
        });
        self.layer().items.push(item);
    }
}

fn cut(clips: &[usize], item: impl FnOnce(Vec<usize>) -> Item) -> Item {
    let split = clips.len().saturating_sub(MOST_CLIPS);
    let mut made = item(clips[split..].to_vec());
    let mut outer = &clips[..split];
    while !outer.is_empty() {
        let at = outer.len().saturating_sub(MOST_CLIPS);
        made = Item::Layer {
            mode: CompositeMode::SrcOver,
            clips: outer[at..].to_vec(),
            items: vec![made],
            opacity: 1.0,
        };
        outer = &outer[..at];
    }
    made
}

/// The inverse of `transform`; none for one that squashes the plane flat.
pub fn inverted(transform: Transform) -> Option<Transform> {
    let determinant = transform.xx * transform.yy - transform.xy * transform.yx;
    if determinant.abs() < f32::EPSILON * 16.0 {
        return None;
    }
    let (xx, yx, xy, yy) = (
        transform.yy / determinant,
        -transform.yx / determinant,
        -transform.xy / determinant,
        transform.xx / determinant,
    );
    Some(Transform {
        xx,
        yx,
        xy,
        yy,
        dx: -(xx * transform.dx + xy * transform.dy),
        dy: -(yx * transform.dx + yy * transform.dy),
    })
}

struct Pen {
    outline: Outline,
    transform: Transform,
}

impl Pen {
    fn at(&self, x: f32, y: f32) -> (f32, f32) {
        self.transform.transform(x, y)
    }
}

impl OutlinePen for Pen {
    fn move_to(&mut self, x: f32, y: f32) {
        let (x, y) = self.at(x, y);
        self.outline.move_to(x, y);
    }

    fn line_to(&mut self, x: f32, y: f32) {
        let (x, y) = self.at(x, y);
        self.outline.line_to(x, y);
    }

    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        let (cx0, cy0) = self.at(cx0, cy0);
        let (x, y) = self.at(x, y);
        self.outline.quad_to(cx0, cy0, x, y);
    }

    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        let (cx0, cy0) = self.at(cx0, cy0);
        let (cx1, cy1) = self.at(cx1, cy1);
        let (x, y) = self.at(x, y);
        self.outline.cubic_to(cx0, cy0, cx1, cy1, x, y);
    }

    fn close(&mut self) {
        self.outline.close();
    }
}

const SIDE: i32 = 2048;

/// A color glyph to draw: worked out, and where its pixels go in which
/// texture.
pub struct Job<'a> {
    pub painted: &'a Painted,
    pub target: &'a Texture,
    pub at: Point<i32, Physical>,
}

/// Draws `jobs` into their textures, as many together as fit in scratch
/// textures at once: the clips of fills rasterized first, then the layers
/// deepest first, each level in one texture, then the glyphs themselves.
///
/// # Errors
/// When the GPU refuses a texture or a draw.
pub fn draw(
    renderer: &mut Renderer,
    rasterizer: &mut Rasterizer,
    jobs: &[Job<'_>],
) -> Result<(), VulkanError> {
    let mut batch = Batch::new(SIDE);
    for job in jobs {
        let mut planned = batch.clone();
        if planned.glyph(job).is_ok() {
            batch = planned;
            continue;
        }
        batch.draw(renderer, rasterizer)?;
        batch = Batch::new(SIDE.max(job.painted.bounds.size.w));
        if batch.glyph(job).is_err() {
            tracing::warn!(
                "a colour glyph {:?} large is too much to draw",
                job.painted.bounds.size
            );
            batch = Batch::new(SIDE);
        }
    }
    batch.draw(renderer, rasterizer)
}

#[derive(Debug, Clone)]
enum Paints {
    Fill(Box<colr_fill::Params>),
    Merge(colr_merge::Params),
}

#[derive(Debug, Clone)]
struct Op {
    geometry: Rectangle<i32, Physical>,
    paints: Paints,
    alpha: f32,
}

#[derive(Debug, Clone)]
struct Pending {
    lines: Vec<[f32; 4]>,
    size: Size<i32, Physical>,
    at: Point<i32, Physical>,
    rule: Rule,
}

#[derive(Debug, Clone)]
struct Level {
    shelves: Shelves,
    places: Vec<Rectangle<i32, Physical>>,
    ops: Vec<Op>,
    clips: Vec<Pending>,
}

impl Level {
    fn new(width: i32) -> Self {
        Self {
            shelves: Shelves::new((width, LARGEST).into()),
            places: Vec::new(),
            ops: Vec::new(),
            clips: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Place {
    level: usize,
    at: Point<i32, Physical>,
}

#[derive(Debug, Clone, Copy)]
struct Rasterized {
    at: Point<i32, Physical>,
    region: Rectangle<i32, Physical>,
}

#[derive(Clone)]
struct Target<'a> {
    texture: &'a Texture,
    places: Vec<Rectangle<i32, Physical>>,
    ops: Vec<Op>,
}

#[derive(Clone)]
struct Batch<'a> {
    width: i32,
    clip_shelves: Shelves,
    clips: Vec<Pending>,
    levels: Vec<Level>,
    glyphs: Vec<Target<'a>>,
}

struct Full;

impl<'a> Batch<'a> {
    fn new(width: i32) -> Self {
        Self {
            width,
            clip_shelves: Shelves::new((width, LARGEST).into()),
            clips: Vec::new(),
            levels: Vec::new(),
            glyphs: Vec::new(),
        }
    }

    fn glyph(&mut self, job: &Job<'a>) -> Result<(), Full> {
        let painted = job.painted;
        let size = painted.bounds.size;
        if size.w > self.width {
            return Err(Full);
        }
        self.glyphs.push(Target {
            texture: job.target,
            places: vec![Rectangle::new(job.at, size)],
            ops: Vec::new(),
        });
        let mut fill_clips = vec![None; painted.clips.len()];
        let place = Place {
            level: 0,
            at: job.at,
        };
        self.items(painted, &painted.items, place, &mut fill_clips)
    }

    fn items(
        &mut self,
        painted: &Painted,
        items: &[Item],
        place: Place,
        fill_clips: &mut [Option<Rasterized>],
    ) -> Result<(), Full> {
        let moded = items.iter().rposition(
            |item| matches!(item, Item::Layer { mode, .. } if *mode != CompositeMode::SrcOver),
        );
        let rest = if let Some(at) = moded {
            let Item::Layer {
                mode,
                clips,
                items: inner,
                opacity,
            } = &items[at]
            else {
                unreachable!("found as a layer");
            };
            let below = items.get(..at).filter(|below| !below.is_empty());
            let layer = (*mode, clips.as_slice(), inner.as_slice(), *opacity);
            self.layer(painted, layer, below, place, fill_clips)?;
            at + 1
        } else {
            0
        };
        for item in &items[rest..] {
            match item {
                Item::Fill { clips, brush } => {
                    self.fill(painted, clips, brush, place, fill_clips)?;
                }
                // A layer merged down over what is there whole, with nothing
                // to cut it, is drawn over it as well in place.
                Item::Layer {
                    clips,
                    items,
                    opacity,
                    ..
                } if clips.is_empty() && *opacity >= 1.0 => {
                    self.items(painted, items, place, fill_clips)?;
                }
                Item::Layer {
                    mode,
                    clips,
                    items,
                    opacity,
                } => {
                    let layer = (*mode, clips.as_slice(), items.as_slice(), *opacity);
                    self.layer(painted, layer, None, place, fill_clips)?;
                }
            }
        }
        Ok(())
    }

    fn layer(
        &mut self,
        painted: &Painted,
        (mode, clips, items, opacity): (CompositeMode, &[usize], &[Item], f32),
        below: Option<&[Item]>,
        place: Place,
        fill_clips: &mut [Option<Rasterized>],
    ) -> Result<(), Full> {
        if opacity < 1.0 && mode != CompositeMode::SrcOver {
            // Faded on its own first: the merge's alpha would fade what is
            // under it as well.
            let faded = [Item::Layer {
                mode: CompositeMode::SrcOver,
                clips: Vec::new(),
                items: items.to_vec(),
                opacity,
            }];
            return self.layer(
                painted,
                (mode, clips, &faded, 1.0),
                below,
                place,
                fill_clips,
            );
        }
        let level = place.level + 1;
        let source = self.room(level, painted.bounds.size)?;
        self.items(painted, items, Place { level, at: source }, fill_clips)?;
        let backdrop = match below {
            Some(below) => {
                let at = self.room(level, painted.bounds.size)?;
                self.items(painted, below, Place { level, at }, fill_clips)?;
                Some(at)
            }
            None => None,
        };
        let whole = Rectangle::from_size(painted.bounds.size);
        let mut covered = Some(whole);
        let mut params = colr_merge::Params {
            source: [source.x as f32, source.y as f32],
            backdrop: backdrop.map_or([0.0; 4], |at| [at.x as f32, at.y as f32, 1.0, 0.0]),
            mode: f32::from(mode_number(mode)),
            clip_count: clips.len() as f32,
            ..colr_merge::Params::default()
        };
        for (slot, &clip) in clips.iter().enumerate() {
            let Some(region) = region(&painted.clips[clip], whole) else {
                // Merged down nowhere: what is under it stays as it is.
                covered = None;
                break;
            };
            let at = self.levels[level - 1]
                .shelves
                .allocate(region.size)
                .ok_or(Full)?;
            self.levels[level - 1].clips.push(Pending {
                lines: moved(&painted.clips[clip].lines, region.loc),
                size: region.size,
                at,
                rule: painted.clips[clip].rule,
            });
            params.clip_places[slot] = [
                at.x as f32,
                at.y as f32,
                region.loc.x as f32,
                region.loc.y as f32,
            ];
            params.clip_sizes[slot] = [region.size.w as f32, region.size.h as f32, 0.0, 0.0];
            covered = covered.and_then(|covered| covered.intersection(region));
        }
        // With what is under it drawn apart, the merge takes its place
        // everywhere; without, it is drawn over it where it covers.
        let area = if backdrop.is_some() {
            Some(whole)
        } else {
            covered
        };
        if backdrop.is_some() && covered.is_none() {
            params.clip_count = 0.0;
            params.source = params.backdrop[..2].try_into().unwrap_or_default();
            params.mode = f32::from(mode_number(CompositeMode::Dest));
        }
        let Some(area) = area else {
            return Ok(());
        };
        params.area = [area.size.w as f32, area.size.h as f32];
        params.origin = [area.loc.x as f32, area.loc.y as f32];
        self.op(place, area, Paints::Merge(params), opacity);
        Ok(())
    }

    fn fill(
        &mut self,
        painted: &Painted,
        clips: &[usize],
        brush: &Brush,
        place: Place,
        fill_clips: &mut [Option<Rasterized>],
    ) -> Result<(), Full> {
        let whole = Rectangle::from_size(painted.bounds.size);
        let mut area = whole;
        let mut params = colr_fill::Params {
            clip_count: clips.len() as f32,
            ..colr_fill::Params::default()
        };
        for (slot, &clip) in clips.iter().enumerate() {
            let Rasterized { at, region } = if let Some(rasterized) = fill_clips[clip] {
                rasterized
            } else {
                let Some(region) = region(&painted.clips[clip], whole) else {
                    return Ok(());
                };
                let at = self.clip_shelves.allocate(region.size).ok_or(Full)?;
                self.clips.push(Pending {
                    lines: moved(&painted.clips[clip].lines, region.loc),
                    size: region.size,
                    at,
                    rule: painted.clips[clip].rule,
                });
                let rasterized = Rasterized { at, region };
                fill_clips[clip] = Some(rasterized);
                rasterized
            };
            params.clip_places[slot] = [
                at.x as f32,
                at.y as f32,
                region.loc.x as f32,
                region.loc.y as f32,
            ];
            params.clip_sizes[slot] = [region.size.w as f32, region.size.h as f32, 0.0, 0.0];
            let Some(cut) = area.intersection(region) else {
                return Ok(());
            };
            area = cut;
        }
        params.area = [area.size.w as f32, area.size.h as f32];
        params.origin = [area.loc.x as f32, area.loc.y as f32];
        let inverse = brush.inverse;
        params.across = [inverse.xx, inverse.xy, inverse.dx, 0.0];
        params.down = [inverse.yx, inverse.yy, inverse.dy, 0.0];
        params.extend = match brush.extend {
            Extend::Repeat => 1.0,
            Extend::Reflect => 2.0,
            _ => 0.0,
        };
        (params.kind, params.geometry, params.radii) = match brush.kind {
            Kind::Solid => (0.0, [0.0; 4], [0.0; 2]),
            Kind::Linear { from, to } => (1.0, [from[0], from[1], to[0], to[1]], [0.0; 2]),
            Kind::Radial {
                from,
                from_radius,
                to,
                to_radius,
            } => (
                2.0,
                [from[0], from[1], to[0], to[1]],
                [from_radius, to_radius],
            ),
            Kind::Sweep { center, start, end } => {
                (3.0, [center[0], center[1], start, end], [0.0; 2])
            }
        };
        params.stop_count = brush.stops.len() as f32;
        for (at, (offset, color)) in brush.stops.iter().enumerate().take(MOST_STOPS) {
            params.offsets[at / 4][at % 4] = *offset;
            params.colors[at] = *color;
        }
        self.op(place, area, Paints::Fill(Box::new(params)), 1.0);
        Ok(())
    }

    fn room(
        &mut self,
        level: usize,
        size: Size<i32, Physical>,
    ) -> Result<Point<i32, Physical>, Full> {
        while self.levels.len() < level {
            self.levels.push(Level::new(self.width));
        }
        let level = &mut self.levels[level - 1];
        let at = level.shelves.allocate(size).ok_or(Full)?;
        level.places.push(Rectangle::new(at, size));
        Ok(at)
    }

    fn op(&mut self, place: Place, area: Rectangle<i32, Physical>, paints: Paints, alpha: f32) {
        let geometry = Rectangle::new(
            (place.at.x + area.loc.x, place.at.y + area.loc.y).into(),
            area.size,
        );
        let op = Op {
            geometry,
            paints,
            alpha,
        };
        if place.level == 0 {
            if let Some(glyph) = self.glyphs.last_mut() {
                glyph.ops.push(op);
            }
        } else {
            self.levels[place.level - 1].ops.push(op);
        }
    }

    fn draw(self, renderer: &mut Renderer, rasterizer: &mut Rasterizer) -> Result<(), VulkanError> {
        if self.glyphs.is_empty() {
            return Ok(());
        }
        let clip_texture = renderer::picture_of(
            renderer,
            "colour glyph clips",
            DrmFourcc::R8,
            (self.width, self.clip_shelves.bottom()),
        )?;
        rasterize(renderer, rasterizer, &clip_texture, &self.clips)?;
        let mut below: Option<Texture> = None;
        for level in self.levels.iter().rev() {
            let texture = renderer::picture_of(
                renderer,
                "colour glyph layer",
                DrmFourcc::Abgr8888,
                (self.width, level.shelves.bottom()),
            )?;
            let elements = elements(&level.ops, &clip_texture, below.as_ref());
            drawn_into(renderer, &texture, &level.places, &elements)?;
            rasterize(renderer, rasterizer, &texture, &level.clips)?;
            below = Some(texture);
        }
        let mut targets: Vec<Target<'_>> = Vec::new();
        for glyph in self.glyphs {
            if let Some(kept) = targets
                .iter_mut()
                .find(|kept| kept.texture.same(glyph.texture))
            {
                kept.places.extend(glyph.places);
                kept.ops.extend(glyph.ops);
            } else {
                targets.push(glyph);
            }
        }
        for target in targets {
            let elements = elements(&target.ops, &clip_texture, below.as_ref());
            drawn_into(renderer, target.texture, &target.places, &elements)?;
        }
        Ok(())
    }
}

fn mode_number(mode: CompositeMode) -> u8 {
    match mode {
        CompositeMode::Clear => 0,
        CompositeMode::Src => 1,
        CompositeMode::Dest => 2,
        CompositeMode::DestOver => 4,
        CompositeMode::SrcIn => 5,
        CompositeMode::DestIn => 6,
        CompositeMode::SrcOut => 7,
        CompositeMode::DestOut => 8,
        CompositeMode::SrcAtop => 9,
        CompositeMode::DestAtop => 10,
        CompositeMode::Xor => 11,
        CompositeMode::Plus => 12,
        CompositeMode::Screen => 13,
        CompositeMode::Overlay => 14,
        CompositeMode::Darken => 15,
        CompositeMode::Lighten => 16,
        CompositeMode::ColorDodge => 17,
        CompositeMode::ColorBurn => 18,
        CompositeMode::HardLight => 19,
        CompositeMode::SoftLight => 20,
        CompositeMode::Difference => 21,
        CompositeMode::Exclusion => 22,
        CompositeMode::Multiply => 23,
        CompositeMode::HslHue => 24,
        CompositeMode::HslSaturation => 25,
        CompositeMode::HslColor => 26,
        CompositeMode::HslLuminosity => 27,
        _ => 3,
    }
}

fn region(clip: &Clip, whole: Rectangle<i32, Physical>) -> Option<Rectangle<i32, Physical>> {
    clip.extent
        .intersection(whole)
        .filter(|region| !region.is_empty())
}

fn moved(lines: &[[f32; 4]], origin: Point<i32, Physical>) -> Vec<[f32; 4]> {
    let (x, y) = (origin.x as f32, origin.y as f32);
    lines
        .iter()
        .map(|[x0, y0, x1, y1]| [x0 - x, y0 - y, x1 - x, y1 - y])
        .collect()
}

fn rasterize(
    renderer: &mut Renderer,
    rasterizer: &mut Rasterizer,
    target: &Texture,
    clips: &[Pending],
) -> Result<(), VulkanError> {
    let shapes: Vec<_> = clips
        .iter()
        .map(|clip| {
            let shape = Shape {
                lines: &clip.lines,
                size: clip.size,
                rule: clip.rule,
            };
            (shape, clip.at)
        })
        .collect();
    rasterizer.rasterize(renderer, target, &shapes)
}

fn elements(ops: &[Op], clips: &Texture, below: Option<&Texture>) -> Vec<Element<Texture>> {
    let whole = |texture: &Texture| {
        let (width, height) = texture.size();
        Sampled {
            image: texture.clone(),
            src: Rectangle::from_size((f64::from(width), f64::from(height)).into()),
            transform: Turned::Normal,
            content: None,
        }
    };
    ops.iter()
        .filter_map(|op| {
            let draw = match &op.paints {
                Paints::Fill(params) => {
                    let mut params = **params;
                    let (width, height) = clips.size();
                    params.clipped = [width as f32, height as f32];
                    Draw::effect(&colr_fill::SHADER, &params, Input::Texture(whole(clips)))
                }
                Paints::Merge(params) => {
                    let below = below?;
                    let mut params = *params;
                    let (width, height) = below.size();
                    params.size = [width as f32, height as f32];
                    Draw::effect(&colr_merge::SHADER, &params, Input::Texture(whole(below)))
                }
            };
            let mut element = Element::new(Id::new(), op.geometry, draw);
            element.alpha = op.alpha;
            Some(element)
        })
        .collect()
}

pub(super) fn drawn_into(
    renderer: &mut Renderer,
    target: &Texture,
    places: &[Rectangle<i32, Physical>],
    elements: &[Element<Texture>],
) -> Result<(), VulkanError> {
    let (width, height) = target.size();
    let size = Size::from((width.cast_signed(), height.cast_signed()));
    let drawn = Drawn {
        damage: places.to_vec(),
        draws: elements
            .iter()
            .map(|element| (element, vec![element.geometry]))
            .collect(),
        clear: places.to_vec(),
        held: elements
            .iter()
            .filter_map(|element| element.held.clone())
            .collect(),
    };
    let mut frame = renderer.frame(target, target.size())?;
    scene::draw(&mut frame, &drawn, size, Turned::Normal, [0.0; 4])?;
    frame.finish()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use meridian_text::{Blob, FontData};
    use skrifa::MetadataProvider;

    use super::*;

    const EMOJI: &str = "/usr/share/fonts/google-noto-color-emoji-fonts/Noto-COLRv1.ttf";

    fn emoji() -> Face {
        let bytes = std::fs::read(EMOJI).expect("Noto Color Emoji installed");
        Face::of(&FontData::new(Blob::from(bytes), 0), &[]).expect("a face")
    }

    fn glyph(face: &Face, character: char) -> u32 {
        face.font()
            .charmap()
            .map(character)
            .expect("in the font")
            .to_u32()
    }

    const AT_64: Drawing = Drawing {
        ppem: 64.0,
        stretch: 1.0,
        shift: 0.0,
        foreground: [0.0, 0.0, 0.0, 1.0],
    };

    #[test]
    fn a_face_is_painted_in_its_pixels() {
        let face = emoji();
        let grinning = glyph(&face, '😀');
        assert!(colored(&face, grinning));
        let painted = paint(&face, grinning, AT_64).expect("painted");
        // Noto draws its faces about an em across, sitting near the
        // baseline.
        let size = painted.bounds.size;
        assert!(
            (60..=84).contains(&size.w) && (60..=84).contains(&size.h),
            "{size:?}"
        );
        assert!(painted.bounds.loc.y < -40 && painted.bounds.loc.y + size.h > 0);
        assert!(!painted.foreground);
        let mut radial = false;
        let mut stack = painted.items.iter().collect::<Vec<_>>();
        while let Some(item) = stack.pop() {
            match item {
                Item::Fill { clips, brush } => {
                    radial |= matches!(brush.kind, Kind::Radial { .. });
                    for &clip in clips {
                        let extent = painted.clips[clip].extent;
                        assert!(extent.loc.x >= 0 && extent.loc.y >= 0, "{extent:?}");
                    }
                }
                Item::Layer { items, .. } => stack.extend(items),
            }
        }
        assert!(radial, "a face shaded round");
    }

    #[test]
    fn every_colour_glyph_of_noto_is_worked_out() {
        let face = emoji();
        let font = face.font();
        let count = font.maxp().expect("maxp").num_glyphs();
        let mut painted = 0;
        let mut composites = 0;
        for glyph in 0..u32::from(count) {
            if !colored(&face, glyph) {
                continue;
            }
            let worked = paint(
                &face,
                glyph,
                Drawing {
                    ppem: 16.0,
                    ..AT_64
                },
            );
            let worked = worked.unwrap_or_else(|| panic!("glyph {glyph} worked out"));
            painted += 1;
            let mut stack = worked.items.iter().collect::<Vec<_>>();
            while let Some(item) = stack.pop() {
                if let Item::Layer { mode, items, .. } = item {
                    composites += usize::from(*mode != CompositeMode::SrcOver);
                    stack.extend(items);
                }
            }
        }
        assert!(painted > 3000, "{painted}");
        assert!(composites > 0);
    }

    fn gpu() -> crate::renderer::testing::Gpu {
        crate::renderer::testing::Gpu::any().expect("a GPU")
    }

    fn rectangle(x0: f32, y0: f32, x1: f32, y1: f32) -> Clip {
        let mut outline = Outline::default();
        outline.move_to(x0, y0);
        outline.line_to(x1, y0);
        outline.line_to(x1, y1);
        outline.line_to(x0, y1);
        let lines = outline.lines();
        let extent = extent(&lines).expect("lines");
        Clip {
            lines,
            extent,
            rule: Rule::NonZero,
        }
    }

    fn solid(color: [f32; 4]) -> Brush {
        Brush {
            kind: Kind::Solid,
            stops: vec![(0.0, color)],
            extend: Extend::Pad,
            inverse: Transform::IDENTITY,
        }
    }

    fn fill(clips: Vec<usize>, brush: Brush) -> Item {
        Item::Fill { clips, brush }
    }

    fn drawn(clips: Vec<Clip>, items: Vec<Item>) -> Vec<[u8; 4]> {
        let painted = Painted {
            bounds: Rectangle::from_size((16, 16).into()),
            clips,
            items,
            foreground: false,
        };
        let mut gpu = gpu();
        let target = renderer::texture(&mut gpu.renderer, "test", (16, 16)).expect("a texture");
        draw(
            &mut gpu.renderer,
            &mut Rasterizer::default(),
            &[Job {
                painted: &painted,
                target: &target,
                at: Point::from((0, 0)),
            }],
        )
        .expect("drawn");
        let image = renderer::read(
            &mut gpu.renderer,
            &target,
            Rectangle::from_size((16, 16).into()),
        )
        .expect("read back");
        image
            .pixels
            .chunks_exact(4)
            .map(|pixel| [pixel[0], pixel[1], pixel[2], pixel[3]])
            .collect()
    }

    fn at(pixels: &[[u8; 4]], x: usize, y: usize) -> [u8; 4] {
        pixels[y * 16 + x]
    }

    fn near(got: [u8; 4], wanted: [f32; 4]) -> bool {
        got.iter()
            .zip(wanted)
            .all(|(got, wanted)| (f32::from(*got) - wanted * 255.0).abs() <= 2.0)
    }

    #[test]
    fn a_fill_paints_what_its_clips_all_cover() {
        let pixels = drawn(
            vec![
                rectangle(2.0, 2.0, 10.0, 10.0),
                rectangle(6.0, 0.0, 16.0, 16.0),
            ],
            vec![fill(vec![0, 1], solid([0.0, 0.0, 1.0, 1.0]))],
        );
        assert_eq!(at(&pixels, 7, 5), [0, 0, 255, 255]);
        assert_eq!(at(&pixels, 3, 5), [0; 4], "outside the second");
        assert_eq!(at(&pixels, 12, 5), [0; 4], "outside the first");
        let half = rectangle(0.0, 0.0, 4.5, 16.0);
        let pixels = drawn(vec![half], vec![fill(vec![0], solid([1.0, 0.0, 0.0, 1.0]))]);
        assert!(
            near(at(&pixels, 4, 8), [0.5, 0.0, 0.0, 0.5]),
            "{:?}",
            at(&pixels, 4, 8)
        );
    }

    #[test]
    fn gradients_run_along_their_colour_lines() {
        let whole = || vec![rectangle(0.0, 0.0, 16.0, 16.0)];
        let line = |kind, extend| Brush {
            kind,
            stops: vec![(0.0, [1.0, 0.0, 0.0, 1.0]), (1.0, [0.0, 0.0, 1.0, 1.0])],
            extend,
            inverse: Transform::IDENTITY,
        };
        let linear = Kind::Linear {
            from: [0.0, 0.0],
            to: [16.0, 0.0],
        };
        let pixels = drawn(whole(), vec![fill(vec![0], line(linear, Extend::Pad))]);
        // Pixel 7's center is at 7.5: 7.5/16 of the way.
        let t = 7.5 / 16.0;
        assert!(
            near(at(&pixels, 7, 3), [1.0 - t, 0.0, t, 1.0]),
            "{:?}",
            at(&pixels, 7, 3)
        );
        let half = Kind::Linear {
            from: [0.0, 0.0],
            to: [8.0, 0.0],
        };
        let pixels = drawn(whole(), vec![fill(vec![0], line(half, Extend::Reflect))]);
        // At 11.5, reflected back to 4.5 of 8.
        let t = 4.5 / 8.0;
        assert!(
            near(at(&pixels, 11, 3), [1.0 - t, 0.0, t, 1.0]),
            "{:?}",
            at(&pixels, 11, 3)
        );
        let radial = Kind::Radial {
            from: [8.0, 8.0],
            from_radius: 0.0,
            to: [8.0, 8.0],
            to_radius: 8.0,
        };
        let pixels = drawn(whole(), vec![fill(vec![0], line(radial, Extend::Pad))]);
        let t = (0.5_f32 * 0.5 + 4.5 * 4.5).sqrt() / 8.0;
        assert!(
            near(at(&pixels, 12, 7), [1.0 - t, 0.0, t, 1.0]),
            "{:?}",
            at(&pixels, 12, 7)
        );
        // Clockwise from the right, up being up: straight down the grid is
        // a quarter turn on.
        let sweep = Kind::Sweep {
            center: [8.0, 8.0],
            start: 0.0,
            end: 360.0,
        };
        let mut brush = line(sweep, Extend::Pad);
        // The glyph's pixels run down where the font's grid runs up.
        brush.inverse = Transform {
            yy: -1.0,
            dy: 16.0,
            ..Transform::IDENTITY
        };
        let pixels = drawn(whole(), vec![fill(vec![0], brush)]);
        let below = at(&pixels, 8, 14);
        let t = (90.0 - (0.5_f32 / 6.5).atan().to_degrees()) / 360.0;
        assert!(near(below, [1.0 - t, 0.0, t, 1.0]), "{below:?} for {t}");
    }

    #[test]
    fn layers_merge_down_as_their_modes_say() {
        let whole = || {
            vec![
                rectangle(0.0, 0.0, 16.0, 16.0),
                rectangle(0.0, 0.0, 8.0, 16.0),
            ]
        };
        let merged = |mode, backdrop: [f32; 4], source: [f32; 4]| {
            let items = vec![Item::Layer {
                mode: CompositeMode::SrcOver,
                clips: Vec::new(),
                items: vec![
                    fill(vec![0], solid(backdrop)),
                    Item::Layer {
                        mode,
                        clips: vec![1],
                        items: vec![fill(vec![0], solid(source))],
                        opacity: 1.0,
                    },
                ],
                opacity: 1.0,
            }];
            drawn(whole(), items)
        };
        let red = [1.0, 0.0, 0.0, 1.0];
        let half_blue = [0.0, 0.0, 0.5, 0.5];
        // In: the source where the backdrop is; past the clip, the backdrop.
        let pixels = merged(CompositeMode::SrcIn, [0.0, 0.0, 0.0, 0.5], red);
        assert!(
            near(at(&pixels, 3, 3), [0.5, 0.0, 0.0, 0.5]),
            "{:?}",
            at(&pixels, 3, 3)
        );
        assert!(near(at(&pixels, 12, 3), [0.0, 0.0, 0.0, 0.5]));
        let pixels = merged(
            CompositeMode::Multiply,
            [0.5, 1.0, 0.25, 1.0],
            [0.5, 0.5, 1.0, 1.0],
        );
        assert!(
            near(at(&pixels, 3, 3), [0.25, 0.5, 0.25, 1.0]),
            "{:?}",
            at(&pixels, 3, 3)
        );
        // Soft light of 0.75 over 0.25: 0.25 + 0.5 (D(0.25) - 0.25), D(0.25)
        // being 0.5.
        let pixels = merged(
            CompositeMode::SoftLight,
            [0.25, 0.25, 0.25, 1.0],
            [0.75, 0.75, 0.75, 1.0],
        );
        assert!(
            near(at(&pixels, 3, 3), [0.375, 0.375, 0.375, 1.0]),
            "{:?}",
            at(&pixels, 3, 3)
        );
        let pixels = merged(CompositeMode::Xor, red, half_blue);
        assert!(
            near(at(&pixels, 3, 3), [0.5, 0.0, 0.0, 0.5]),
            "{:?}",
            at(&pixels, 3, 3)
        );
        let pixels = merged(
            CompositeMode::Screen,
            [0.5, 0.0, 1.0, 1.0],
            [0.5, 0.5, 0.0, 1.0],
        );
        assert!(
            near(at(&pixels, 3, 3), [0.75, 0.5, 1.0, 1.0]),
            "{:?}",
            at(&pixels, 3, 3)
        );
    }

    #[test]
    fn a_face_is_drawn_in_its_colours() {
        let face = emoji();
        let painted = paint(&face, glyph(&face, '😀'), AT_64).expect("painted");
        let size = painted.bounds.size;
        let mut gpu = gpu();
        let target =
            renderer::texture(&mut gpu.renderer, "test", (size.w, size.h)).expect("a texture");
        draw(
            &mut gpu.renderer,
            &mut Rasterizer::default(),
            &[Job {
                painted: &painted,
                target: &target,
                at: Point::from((0, 0)),
            }],
        )
        .expect("drawn");
        let image = renderer::read(&mut gpu.renderer, &target, Rectangle::from_size(size))
            .expect("read back");
        if let Some(out) = std::env::var_os("MERIDIAN_COLOR_GLYPH_PNG") {
            let file = std::fs::File::create(out).expect("a file");
            let mut encoder = png::Encoder::new(file, image.width, image.height);
            encoder.set_color(png::ColorType::Rgba);
            encoder
                .write_header()
                .and_then(|mut writer| writer.write_image_data(&image.pixels))
                .expect("written");
        }
        let pixel = |x: i32, y: i32| {
            let at = ((y * size.w + x) * 4) as usize;
            &image.pixels[at..at + 4]
        };
        assert_eq!(pixel(0, 0), [0; 4], "a corner is clear");
        // Its forehead is yellow and opaque.
        let forehead = pixel(size.w / 2, size.h / 5);
        assert_eq!(forehead[3], 255, "{forehead:?}");
        assert!(
            forehead[0] > 200 && forehead[1] > 140 && forehead[2] < 100,
            "{forehead:?}"
        );
    }

    #[test]
    fn an_affine_undone_gives_back_its_points() {
        let transform = Transform {
            xx: 2.0,
            yx: 0.5,
            xy: -1.0,
            yy: 3.0,
            dx: 7.0,
            dy: -4.0,
        };
        let inverse = inverted(transform).expect("invertible");
        let (x, y) = transform.transform(3.0, 5.0);
        let (back_x, back_y) = inverse.transform(x, y);
        assert!((back_x - 3.0).abs() < 1e-4 && (back_y - 5.0).abs() < 1e-4);
        assert!(
            inverted(Transform {
                yy: 0.0,
                xy: 0.0,
                ..transform
            })
            .is_none()
        );
    }
}
