//! Text drawn from glyph outlines: each glyph rasterized once at the size
//! and the quarter pixel across it is drawn at, kept in pages of coverage
//! all text shares, and drawn [`RUN`] glyphs of a page to an element.
//! Color glyphs, as emoji are, are drawn once each into pages of color
//! beside them, and drawn from there as pictures.

use std::{cell::RefCell, sync::Arc};

use foldhash::HashMap;

use drm_fourcc::DrmFourcc;
use meridian_vulkan::{Renderer, Texture, VulkanError};
use skrifa::{
    GlyphId, MetadataProvider,
    instance::Size as Ppem,
    outline::{
        DrawSettings, Engine, HintingInstance, HintingOptions, OutlinePen, SmoothMode, Target,
    },
};

use super::{
    OutputElement,
    color_glyphs::{self, Painted},
    raster::{Outline, Rasterizer, Rule, Shape, extent},
    shelves::Shelves,
    strikes::{self, Strike},
};
use crate::{
    face::Face,
    geometry::{Physical, Point, Rectangle, Size, Transform},
    gpu::programs::glyphs,
    scene::{Draw, Element, Id, Input, Sampled},
};

/// The most glyphs an element draws, as `glyphs.frag` is built for.
pub const RUN: usize = 32;
/// A page's side, in pixels.
pub const PAGE: i32 = 1024;
/// The pages kept while the glyphs drawn fit in them; more are made only
/// for glyphs drawn in the same frame, and go once they are not.
const MAX_PAGES: usize = 4;
const SUBPIXELS: f64 = 4.0;
/// Clear pixels round each glyph in its page, so that none is sampled
/// from beside another.
const PADDING: i32 = 1;

/// A glyph as rasterized: of which face, at what size and stretch across,
/// in 64ths and 256ths, at which step across a pixel, and with what
/// synthetic slant and bolding; a color glyph painted in the color of its
/// text, in that color too.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Key {
    face: u64,
    glyph: u32,
    ppem: u32,
    stretch: u32,
    step: u8,
    skew: i16,
    embolden: bool,
    tint: [u32; 4],
}

/// What is known of a glyph: the pixels its coverage takes from the pixel
/// its pen is at, padding included, none when it covers nothing; where it
/// is in a page, once drawn; whether it is a color glyph, and one painted
/// in the color of its text, kept by that color.
#[derive(Debug, Clone, Copy)]
struct Entry {
    bounds: Option<Rectangle<i32, Physical>>,
    slot: Option<Slot>,
    used: u64,
    color: Option<Tinted>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tinted {
    No,
    Yes,
}

type Slot = (u64, Point<i32, Physical>);

type Outlined = (Rectangle<i32, Physical>, Vec<[f32; 4]>);

#[derive(Debug)]
struct Page {
    id: u64,
    texture: Texture,
    shelves: Shelves,
    color: bool,
    used: u64,
}

#[derive(Debug)]
struct Pending {
    page: u64,
    lines: Vec<[f32; 4]>,
    size: Size<i32, Physical>,
    at: Point<i32, Physical>,
}

/// A glyph placed: the page it is drawn from, where in it, and where it
/// goes, in output pixels, padding included; whether it is drawn in its
/// own colors.
#[derive(Debug, Clone)]
pub struct Placed {
    pub page: Texture,
    pub source: Point<i32, Physical>,
    pub place: Rectangle<i32, Physical>,
    pub color: bool,
}

/// A glyph too large for a page, and where it goes, in output pixels,
/// padding included: drawn from coverage of its own.
#[derive(Debug, Clone, Copy)]
pub struct Large {
    pub key: Key,
    pub place: Rectangle<i32, Physical>,
}

/// Glyphs of one face at one size, in output pixels: ems across and down;
/// and the color of their text, straight sRGB, for color glyphs that
/// take it.
#[derive(Debug, Clone, Copy)]
pub struct Run<'a> {
    pub face: &'a Arc<Face>,
    pub ppem: f64,
    pub stretch: f64,
    pub skew: f32,
    pub embolden: bool,
    pub foreground: [f32; 4],
}

#[derive(Debug, Default)]
pub struct Glyphs(RefCell<Atlas>);

#[derive(Default)]
struct Atlas {
    hinting: Hinting,
    generation: u64,
    changes: u64,
    entries: HashMap<Key, Entry>,
    pages: Vec<Page>,
    pages_made: u64,
    hinters: HashMap<(u64, u32), (Option<HintingInstance>, u64)>,
    pending: Vec<Pending>,
    painted: Vec<(Painted, Slot)>,
    struck: Vec<(Strike, Slot)>,
}

impl std::fmt::Debug for Atlas {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Atlas")
            .field("hinting", &self.hinting)
            .field("entries", &self.entries.len())
            .field("pages", &self.pages.len())
            .finish_non_exhaustive()
    }
}

impl Glyphs {
    /// Starts an output's frame, glyphs fitted to the grid as `hinting`
    /// says: what the last but one frame did not draw from may go.
    pub fn prepare(&self, hinting: Hinting) {
        let atlas = &mut *self.0.borrow_mut();
        if atlas.hinting != hinting {
            atlas.hinting = hinting;
            atlas.changes += 1;
            atlas.entries.clear();
            atlas.hinters.clear();
            atlas.pages.clear();
            atlas.pending.clear();
            atlas.painted.clear();
            atlas.struck.clear();
        }
        atlas.generation += 1;
        let kept = atlas.generation - 1;
        while atlas.pages.len() > MAX_PAGES {
            let Some(oldest) = atlas
                .pages
                .iter()
                .enumerate()
                .filter(|(_, page)| page.used < kept)
                .min_by_key(|(_, page)| page.used)
                .map(|(at, _)| at)
            else {
                break;
            };
            atlas.drop_page(oldest);
        }
        atlas
            .entries
            .retain(|_, entry| entry.slot.is_some() || entry.used >= kept);
        atlas.hinters.retain(|_, (_, used)| *used >= kept);
    }

    /// How glyphs are fitted to the grid this frame.
    pub fn hinting(&self) -> Hinting {
        self.0.borrow().hinting
    }

    pub(crate) fn changes(&self) -> u64 {
        self.0.borrow().changes
    }

    /// Places glyphs of `run` with their pens at `pens`, in output pixels,
    /// those that show within `bounds`: the glyphs not drawn before are
    /// rasterized by the next [`Glyphs::flush`]; those too large for a
    /// page are given apart.
    ///
    /// # Errors
    /// When a page cannot be made.
    pub fn place(
        &self,
        renderer: &mut Renderer,
        run: Run<'_>,
        pens: impl IntoIterator<Item = (u32, Point<f64, Physical>)>,
        bounds: Rectangle<i32, Physical>,
    ) -> Result<(Vec<Placed>, Vec<Large>), VulkanError> {
        let atlas = &mut *self.0.borrow_mut();
        let ppem = (run.ppem * 64.0).round();
        let stretch = (run.stretch * 256.0).round();
        let mut placed = Vec::new();
        let mut large = Vec::new();
        if ppem < 1.0
            || stretch < 1.0
            || ppem > f64::from(u32::MAX)
            || stretch > f64::from(u32::MAX)
        {
            return Ok((placed, large));
        }
        let snap_x = atlas.hinting == Hinting::Full;
        let skew = if run.skew.is_finite() {
            (run.skew.clamp(-85.0, 85.0) * 100.0).round() as i16
        } else {
            0
        };
        for (glyph, pen) in pens {
            let (pixel_x, step) = if snap_x {
                (pen.x.round() as i32, 0)
            } else {
                let steps = ((pen.x - pen.x.floor()) * SUBPIXELS).round();
                (
                    (pen.x.floor() + (steps / SUBPIXELS).floor()) as i32,
                    (steps % SUBPIXELS) as u8,
                )
            };
            let pixel = Point::<i32, Physical>::from((pixel_x, pen.y.round() as i32));
            let key = Key {
                face: run.face.id,
                glyph,
                ppem: ppem as u32,
                stretch: stretch as u32,
                step,
                skew,
                embolden: run.embolden,
                tint: [0; 4],
            };
            let generation = atlas.generation;
            let (key, entry, mut made) = atlas.entry(run, key);
            let Some(extent) = entry.bounds else {
                continue;
            };
            let place = Rectangle::new(
                (pixel.x + extent.loc.x, pixel.y + extent.loc.y).into(),
                extent.size,
            );
            if !place.overlaps(bounds) {
                continue;
            }
            let color = entry.color.is_some();
            if !color && (extent.size.w > PAGE || extent.size.h > PAGE) {
                large.push(Large { key, place });
                continue;
            }
            let (page, source) = if let Some(slot) = entry.slot {
                slot
            } else {
                let Some(made) = made.take().or_else(|| atlas.made(run, key)) else {
                    continue;
                };
                let Some(slot) = atlas.allocate(renderer, extent.size, color)? else {
                    continue;
                };
                match made {
                    Made::Outline((_, lines)) => atlas.pending.push(Pending {
                        page: slot.0,
                        lines,
                        size: extent.size,
                        at: slot.1,
                    }),
                    Made::Painted(painted) => atlas.painted.push((painted, slot)),
                    Made::Strike(strike) => atlas.struck.push((strike, slot)),
                }
                if let Some(entry) = atlas.entries.get_mut(&key) {
                    entry.slot = Some(slot);
                }
                slot
            };
            let Some(page) = atlas.pages.iter_mut().find(|kept| kept.id == page) else {
                continue;
            };
            page.used = generation;
            placed.push(Placed {
                page: page.texture.clone(),
                source,
                place,
                color,
            });
        }
        Ok((placed, large))
    }

    /// A large glyph's outline, in its pixels.
    pub fn outline(&self, face: &Face, large: &Large) -> Vec<[f32; 4]> {
        self.0
            .borrow_mut()
            .outline(face, large.key)
            .map(|(_, lines)| lines)
            .unwrap_or_default()
    }

    /// Rasterizes the glyphs placed since the last time into their pages.
    ///
    /// # Errors
    /// When the GPU refuses a draw: the page it was for goes, its glyphs
    /// rasterized again into another as they are next drawn.
    pub fn flush(
        &self,
        renderer: &mut Renderer,
        rasterizer: &mut Rasterizer,
    ) -> Result<(), VulkanError> {
        let atlas = &mut *self.0.borrow_mut();
        let mut pending = std::mem::take(&mut atlas.pending);
        pending.sort_by_key(|glyph| glyph.page);
        let mut failed = None;
        for glyphs in pending.chunk_by(|one, other| one.page == other.page) {
            let Some(at) = atlas
                .pages
                .iter()
                .position(|page| page.id == glyphs[0].page)
            else {
                continue;
            };
            let shapes: Vec<_> = glyphs
                .iter()
                .map(|glyph| {
                    let shape = Shape {
                        lines: &glyph.lines,
                        size: glyph.size,
                        rule: Rule::NonZero,
                    };
                    (shape, glyph.at)
                })
                .collect();
            let page = atlas.pages[at].texture.clone();
            if let Err(error) = rasterizer.rasterize(renderer, &page, &shapes) {
                atlas.drop_page(at);
                failed.get_or_insert(error);
            }
        }
        let painted = std::mem::take(&mut atlas.painted);
        let jobs: Vec<_> = painted
            .iter()
            .filter_map(|(painted, (page, at))| {
                let page = atlas.pages.iter().find(|kept| kept.id == *page)?;
                Some(color_glyphs::Job {
                    painted,
                    target: &page.texture,
                    at: *at,
                })
            })
            .collect();
        if let Err(error) = color_glyphs::draw(renderer, rasterizer, &jobs) {
            atlas.drop_pages(painted.iter().map(|(_, (page, _))| *page));
            failed.get_or_insert(error);
        }
        let struck = std::mem::take(&mut atlas.struck);
        let jobs: Vec<_> = struck
            .iter()
            .filter_map(|(strike, (page, at))| {
                let page = atlas.pages.iter().find(|kept| kept.id == *page)?;
                Some(strikes::Job {
                    strike,
                    target: &page.texture,
                    at: *at,
                })
            })
            .collect();
        if let Err(error) = strikes::draw(renderer, &jobs) {
            atlas.drop_pages(struck.iter().map(|(_, (page, _))| *page));
            failed.get_or_insert(error);
        }
        failed.map_or(Ok(()), Err)
    }
}

enum Made {
    Outline(Outlined),
    Painted(Painted),
    Strike(Strike),
}

impl Atlas {
    fn entry(&mut self, run: Run<'_>, key: Key) -> (Key, Entry, Option<Made>) {
        let generation = self.generation;
        let tinted = Key {
            tint: run.foreground.map(f32::to_bits),
            ..key
        };
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.used = generation;
            let entry = *entry;
            if entry.color != Some(Tinted::Yes) {
                return (key, entry, None);
            }
            if let Some(entry) = self.entries.get_mut(&tinted) {
                entry.used = generation;
                return (tinted, *entry, None);
            }
        }
        let made = self.made(run, key);
        let (bounds, color) = match &made {
            Some(Made::Outline((bounds, _))) => (Some(*bounds), None),
            Some(Made::Strike(strike)) => (Some(strike.bounds), Some(Tinted::No)),
            Some(Made::Painted(painted)) => (
                Some(painted.bounds),
                Some(if painted.foreground {
                    Tinted::Yes
                } else {
                    Tinted::No
                }),
            ),
            None => (None, None),
        };
        let entry = Entry {
            bounds,
            slot: None,
            used: generation,
            color,
        };
        self.entries.insert(key, entry);
        if color == Some(Tinted::Yes) {
            self.entries.insert(tinted, entry);
            return (tinted, entry, made);
        }
        (key, entry, made)
    }

    /// What the glyph `key` of `run` is drawn from: its paint where it is
    /// a color glyph, its picture where the face keeps one, its outline
    /// otherwise; none for a glyph that draws nothing.
    fn made(&mut self, run: Run<'_>, key: Key) -> Option<Made> {
        let drawing = color_glyphs::Drawing {
            ppem: key.ppem as f32 / 64.0,
            stretch: key.stretch as f32 / 256.0,
            shift: f32::from(key.step) / SUBPIXELS as f32,
            foreground: run.foreground,
        };
        if color_glyphs::colored(run.face, key.glyph)
            && let Some(painted) = color_glyphs::paint(run.face, key.glyph, drawing)
        {
            return Some(Made::Painted(painted));
        }
        if let Some(strike) = strikes::strike(run.face, key.glyph, drawing) {
            return Some(Made::Strike(strike));
        }
        self.outline(run.face, key).map(Made::Outline)
    }

    /// A glyph's outline in its pixels, padding included, and the pixels it
    /// takes from the one its pen is at; none when it covers nothing or
    /// the face has no such glyph.
    fn outline(&mut self, face: &Face, key: Key) -> Option<Outlined> {
        let ppem = key.ppem as f32 / 64.0;
        let font = face.font();
        let outlines = font.outline_glyphs();
        let glyph = outlines.get(GlyphId::new(key.glyph))?;
        let stretch = key.stretch as f32 / 256.0;
        let shift = f32::from(key.step) / SUBPIXELS as f32;
        let shear = (f32::from(key.skew) / 100.0).to_radians().tan();
        let options = match self.hinting {
            Hinting::None => None,
            Hinting::Slight => Some(HintingOptions {
                engine: Engine::Auto(None),
                target: Target::Smooth {
                    mode: SmoothMode::Light,
                    symmetric_rendering: true,
                    preserve_linear_metrics: true,
                },
            }),
            Hinting::Full => Some(HintingOptions {
                engine: Engine::AutoFallback,
                target: Target::Smooth {
                    mode: SmoothMode::Normal,
                    symmetric_rendering: true,
                    preserve_linear_metrics: true,
                },
            }),
        };
        let generation = self.generation;
        let hinter = options.and_then(|options| {
            let (hinter, used) = self.hinters.entry((face.id, key.ppem)).or_insert_with(|| {
                let made =
                    HintingInstance::new(&outlines, Ppem::new(ppem), face.location(), options);
                (made.ok(), generation)
            });
            *used = generation;
            hinter.as_ref()
        });
        let settings = match hinter {
            Some(hinter) => DrawSettings::hinted(hinter, false),
            None => DrawSettings::unhinted(Ppem::new(ppem), face.location()),
        };
        let mut lines = if key.embolden {
            let mut pen = ContourPen::new(stretch);
            glyph.draw(settings, &mut pen).ok()?;
            embolden_contours(&pen.finish(), ppem, stretch, shear, shift)
        } else {
            let mut pen = crate::raster::Pen::new(|x, y| ((x + y * shear) * stretch + shift, -y));
            glyph.draw(settings, &mut pen).ok()?;
            pen.outline.lines()
        };
        let reach = extent(&lines)?;
        let (x, y) = (
            (reach.loc.x - PADDING) as f32,
            (reach.loc.y - PADDING) as f32,
        );
        for line in &mut lines {
            line[0] -= x;
            line[2] -= x;
            line[1] -= y;
            line[3] -= y;
        }
        let bounds = Rectangle::new(
            (reach.loc.x - PADDING, reach.loc.y - PADDING).into(),
            (reach.size.w + 2 * PADDING, reach.size.h + 2 * PADDING).into(),
        );
        Some((bounds, lines))
    }

    fn allocate(
        &mut self,
        renderer: &mut Renderer,
        size: Size<i32, Physical>,
        color: bool,
    ) -> Result<Option<Slot>, VulkanError> {
        let large = size.w > PAGE || size.h > PAGE;
        if large && !color {
            return Ok(None);
        }
        if let Some(found) = self
            .pages
            .iter_mut()
            .filter(|page| page.color == color)
            .find_map(|page| Some((page.id, page.shelves.allocate(size)?)))
        {
            return Ok(Some(found));
        }
        let stale = self
            .pages
            .iter()
            .enumerate()
            .filter(|(_, page)| page.used < self.generation)
            .min_by_key(|(_, page)| page.used)
            .map(|(at, _)| at);
        if self.pages.len() >= MAX_PAGES
            && let Some(stale) = stale
        {
            self.drop_page(stale);
        }
        // A page drawn from may still be in a frame not yet shown, so one
        // let go is replaced, never drawn over. A color glyph larger than
        // a page has one of its own.
        let page_size = if large { size } else { (PAGE, PAGE).into() };
        let format = if color {
            DrmFourcc::Abgr8888
        } else {
            DrmFourcc::R8
        };
        let texture =
            crate::gpu::texture_of(renderer, "glyph page", format, (page_size.w, page_size.h))?;
        self.pages_made += 1;
        let mut page = Page {
            id: self.pages_made,
            texture,
            shelves: Shelves::new(page_size),
            color,
            used: self.generation,
        };
        let found = page.shelves.allocate(size).map(|at| (page.id, at));
        self.pages.push(page);
        Ok(found)
    }

    fn drop_page(&mut self, at: usize) {
        let id = self.pages.remove(at).id;
        self.changes += 1;
        for entry in self.entries.values_mut() {
            if entry.slot.is_some_and(|(page, _)| page == id) {
                entry.slot = None;
            }
        }
    }

    fn drop_pages(&mut self, ids: impl IntoIterator<Item = u64>) {
        for id in ids {
            if let Some(at) = self.pages.iter().position(|page| page.id == id) {
                self.drop_page(at);
            }
        }
    }
}

const FLATTEN_TOLERANCE: f32 = 0.05;
const FLATTEN_MAX_STEPS: f32 = 1024.0;

struct ContourPen {
    contours: Vec<Vec<(f32, f32)>>,
    current: Vec<(f32, f32)>,
    at: (f32, f32),
    stretch: f32,
}

impl ContourPen {
    fn new(stretch: f32) -> Self {
        Self {
            contours: Vec::new(),
            current: Vec::new(),
            at: (0.0, 0.0),
            stretch,
        }
    }

    fn push(&mut self, x: f32, y: f32) {
        if self
            .current
            .last()
            .is_none_or(|&(px, py)| (x - px).hypot(y - py) >= 1e-4)
        {
            self.current.push((x, y));
        }
        self.at = (x, y);
    }

    fn flush_contour(&mut self) {
        if let (Some(&first), Some(&last)) = (self.current.first(), self.current.last())
            && self.current.len() > 1
            && (first.0 - last.0).hypot(first.1 - last.1) < 1e-4
        {
            self.current.pop();
        }
        if self.current.len() >= 3 {
            self.contours.push(std::mem::take(&mut self.current));
        } else {
            self.current.clear();
        }
    }

    fn finish(mut self) -> Vec<Vec<(f32, f32)>> {
        self.flush_contour();
        self.contours
    }
}

impl OutlinePen for ContourPen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.flush_contour();
        self.push(x * self.stretch, -y);
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.push(x * self.stretch, -y);
    }

    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        let (x0, y0) = self.at;
        let (x1, y1) = (cx0 * self.stretch, -cy0);
        let (x2, y2) = (x * self.stretch, -y);
        let bend = (x0 - 2.0 * x1 + x2).hypot(y0 - 2.0 * y1 + y2);
        let steps = (bend / (4.0 * FLATTEN_TOLERANCE))
            .sqrt()
            .ceil()
            .clamp(1.0, FLATTEN_MAX_STEPS);
        for step in 1..=steps as u32 {
            let t = step as f32 / steps;
            let u = 1.0 - t;
            self.push(
                u * u * x0 + 2.0 * u * t * x1 + t * t * x2,
                u * u * y0 + 2.0 * u * t * y1 + t * t * y2,
            );
        }
    }

    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        let (x0, y0) = self.at;
        let (x1, y1) = (cx0 * self.stretch, -cy0);
        let (x2, y2) = (cx1 * self.stretch, -cy1);
        let (x3, y3) = (x * self.stretch, -y);
        let bend = (x0 - 2.0 * x1 + x2)
            .hypot(y0 - 2.0 * y1 + y2)
            .max((x1 - 2.0 * x2 + x3).hypot(y1 - 2.0 * y2 + y3));
        let steps = (0.75 * bend / FLATTEN_TOLERANCE)
            .sqrt()
            .ceil()
            .clamp(1.0, FLATTEN_MAX_STEPS);
        for step in 1..=steps as u32 {
            let t = step as f32 / steps;
            let u = 1.0 - t;
            let (first, second, third, last) =
                (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
            self.push(
                first * x0 + second * x1 + third * x2 + last * x3,
                first * y0 + second * y1 + third * y2 + last * y3,
            );
        }
    }

    fn close(&mut self) {
        self.flush_contour();
    }
}

fn contour_signed_area(contour: &[(f32, f32)]) -> f32 {
    let count = contour.len();
    (0..count)
        .map(|i| {
            let (x0, y0) = contour[i];
            let (x1, y1) = contour[(i + 1) % count];
            x0 * y1 - x1 * y0
        })
        .sum()
}

fn edge_normal(from: (f32, f32), to: (f32, f32), orientation: f32) -> (f32, f32) {
    let dx = to.0 - from.0;
    let dy = to.1 - from.1;
    let len = dx.hypot(dy);
    if len < 1e-6 {
        (0.0, 0.0)
    } else {
        (orientation * dy / len, -orientation * dx / len)
    }
}

fn embolden_contours(
    contours: &[Vec<(f32, f32)>],
    ppem: f32,
    stretch: f32,
    shear: f32,
    shift: f32,
) -> Vec<[f32; 4]> {
    let total_area: f32 = contours.iter().map(|c| contour_signed_area(c)).sum();
    let orientation = if total_area >= 0.0 { 1.0_f32 } else { -1.0_f32 };
    let radius = (ppem / 48.0).max(0.25);
    let rx = radius * stretch;
    let ry = radius;
    let mut outline = Outline::default();
    let project = |(x, y): (f32, f32)| (x - y * shear * stretch + shift, y);

    for contour in contours {
        let count = contour.len();
        if count < 3 {
            continue;
        }
        let mut started = false;
        for i in 0..count {
            let prev = contour[(i + count - 1) % count];
            let curr = contour[i];
            let next = contour[(i + 1) % count];
            let n_in = edge_normal(prev, curr, orientation);
            let n_out = edge_normal(curr, next, orientation);
            let denom = 1.0 + n_in.0 * n_out.0 + n_in.1 * n_out.1;
            let mut emit = |pt: (f32, f32)| {
                let (px, py) = project(pt);
                if started {
                    outline.line_to(px, py);
                } else {
                    outline.move_to(px, py);
                    started = true;
                }
            };
            if denom > 0.5 {
                let scale = 1.0 / denom;
                emit((
                    curr.0 + (n_in.0 + n_out.0) * scale * rx + rx,
                    curr.1 + (n_in.1 + n_out.1) * scale * ry,
                ));
            } else {
                emit((curr.0 + n_in.0 * rx + rx, curr.1 + n_in.1 * ry));
                emit((curr.0 + n_out.0 * rx + rx, curr.1 + n_out.1 * ry));
            }
        }
        if started {
            outline.close();
        }
    }
    outline.lines()
}

/// Glyphs placed, drawn [`RUN`] of a page to an element in `color`,
/// premultiplied, and color glyphs each as a picture of its own at full
/// opacity (still multiplied by any group or surface fade), added to
/// `elements`: the `n`th added is the one `pieces` keeps `n`th. How many were
/// added.
pub fn drawn(
    placed: &[Placed],
    color: [f32; 4],
    pieces: &mut Vec<Id>,
    elements: &mut Vec<OutputElement>,
) -> usize {
    let first = elements.len();
    let covered: Vec<&Placed> = placed.iter().filter(|glyph| !glyph.color).collect();
    elements.extend(
        covered
            .chunk_by(|one, other| one.page.same(&other.page))
            .flat_map(|page| page.chunks(RUN))
            .enumerate()
            .map(|(at, glyphs)| glyph_run(piece(pieces, at), glyphs, color)),
    );
    if color[3] > 0.0 {
        for glyph in placed.iter().filter(|glyph| glyph.color) {
            let id = piece(pieces, elements.len() - first);
            let sampled = Sampled {
                image: glyph.page.clone(),
                src: Rectangle::new(
                    (f64::from(glyph.source.x), f64::from(glyph.source.y)).into(),
                    (f64::from(glyph.place.size.w), f64::from(glyph.place.size.h)).into(),
                ),
                transform: Transform::Normal,
                content: None,
            };
            elements.push(Element::new(id, glyph.place, Draw::Texture(sampled)));
        }
    }
    elements.len() - first
}

/// The element a text keeps for its `at`th piece.
pub fn piece(pieces: &mut Vec<Id>, at: usize) -> Id {
    while pieces.len() <= at {
        pieces.push(Id::new());
    }
    pieces[at]
}

fn glyph_run(id: Id, glyphs: &[&Placed], color: [f32; 4]) -> OutputElement {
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
        transform: Transform::Normal,
        content: None,
    };
    Element::new(
        id,
        geometry,
        Draw::effect(&glyphs::SHADER, &params, Input::Texture(sampled)),
    )
}

/// How far glyph outlines are fitted to the pixel grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Hinting {
    /// Drawn as the font shapes them.
    None,
    /// Fitted up and down only, keeping their shapes and widths.
    #[default]
    Slight,
    /// Fitted both ways, as the font's own instructions say where it has
    /// them.
    Full,
}

impl Hinting {
    pub fn parse(value: &str) -> Self {
        match value {
            "none" => Self::None,
            "medium" | "full" => Self::Full,
            _ => Self::Slight,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        gpu::{self, testing::Gpu},
        raster::Outline,
        scene,
    };

    #[test]
    fn pages_past_the_most_kept_go_once_frames_no_longer_draw_from_them() {
        let mut gpu = Gpu::any().expect("a GPU");
        let glyphs = Glyphs::default();
        glyphs.prepare(Hinting::Slight);
        let whole = Size::from((PAGE, PAGE));
        let mut atlas = glyphs.0.borrow_mut();
        let first = (0..=MAX_PAGES)
            .map(|_| {
                atlas
                    .allocate(&mut gpu.renderer, whole, false)
                    .expect("room")
            })
            .collect::<Vec<_>>()[0]
            .expect("a page");
        let generation = atlas.generation;
        atlas.entries.insert(
            Key {
                face: 1,
                glyph: 1,
                ppem: 64,
                stretch: 256,
                step: 0,
                skew: 0,
                embolden: false,
                tint: [0; 4],
            },
            Entry {
                bounds: Some(Rectangle::from_size(whole)),
                slot: Some(first),
                used: generation,
                color: None,
            },
        );
        assert_eq!(
            atlas.pages.len(),
            MAX_PAGES + 1,
            "every page drawn from kept"
        );
        drop(atlas);

        // The next frame may still show what the last drew.
        glyphs.prepare(Hinting::Slight);
        assert_eq!(glyphs.0.borrow().pages.len(), MAX_PAGES + 1);
        glyphs.prepare(Hinting::Slight);
        let mut atlas = glyphs.0.borrow_mut();
        assert_eq!(atlas.pages.len(), MAX_PAGES);
        assert!(atlas.pages.iter().all(|page| page.id != first.0));
        assert!(atlas.entries.values().all(|entry| entry.slot.is_none()));

        // Full, and none drawn from this frame: the oldest is made again.
        let ids: Vec<u64> = atlas.pages.iter().map(|page| page.id).collect();
        let (made, _) = atlas
            .allocate(&mut gpu.renderer, whole, false)
            .expect("room")
            .expect("a page");
        assert_eq!(atlas.pages.len(), MAX_PAGES);
        assert!(!ids.contains(&made));
        assert!(!atlas.pages.iter().any(|page| page.id == ids[0]));
    }

    #[test]
    fn another_hinting_starts_over() {
        let mut gpu = Gpu::any().expect("a GPU");
        let glyphs = Glyphs::default();
        glyphs.prepare(Hinting::Slight);
        glyphs
            .0
            .borrow_mut()
            .allocate(&mut gpu.renderer, (8, 8).into(), false)
            .expect("room");
        glyphs.prepare(Hinting::Slight);
        assert_eq!(glyphs.0.borrow().pages.len(), 1);
        glyphs.prepare(Hinting::None);
        assert!(glyphs.0.borrow().pages.is_empty());
    }

    #[test]
    fn a_glyph_kept_as_a_picture_is_drawn_into_a_page_of_colour() {
        use super::strikes::tests::{FONTS, face, square};

        let mut gpu = Gpu::any().expect("a GPU");
        let glyphs = Glyphs::default();
        glyphs.prepare(Hinting::Slight);
        let face = Arc::new(face(FONTS[0]));
        let run = Run {
            face: &face,
            ppem: 32.0,
            stretch: 1.0,
            skew: 0.0,
            embolden: false,
            foreground: [0.0, 0.0, 0.0, 1.0],
        };
        let (placed, large) = glyphs
            .place(
                &mut gpu.renderer,
                run,
                [(square(&face), Point::from((10.0, 40.0)))],
                Rectangle::from_size((100, 100).into()),
            )
            .expect("placed");
        glyphs
            .flush(&mut gpu.renderer, &mut Rasterizer::default())
            .expect("drawn");
        assert!(large.is_empty());
        let [glyph] = placed.as_slice() else {
            panic!("one glyph placed: {placed:?}");
        };
        assert!(glyph.color);
        assert_eq!(glyph.place, Rectangle::new((9, 13).into(), (34, 34).into()));
        let image = crate::gpu::testing::read(
            &mut gpu.renderer,
            &glyph.page,
            Rectangle::new(glyph.source, glyph.place.size),
        )
        .expect("read back");
        let pixel = |x: i32, y: i32| {
            let at = ((y * glyph.place.size.w + x) * 4) as usize;
            &image.pixels[at..at + 4]
        };
        assert_eq!(pixel(4, 16), [255, 0, 0, 255]);
        assert_eq!(pixel(30, 16), [0, 0, 255, 255]);
    }

    #[test]
    fn a_glyph_is_drawn_from_where_it_is_in_its_page() {
        let mut gpu = Gpu::any().expect("a GPU");
        let page = gpu::texture_of(&mut gpu.renderer, "test", DrmFourcc::R8, (PAGE, PAGE))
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
            rule: Rule::NonZero,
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
        let glyph = Placed {
            page,
            source: Point::from((40, 40)),
            place: Rectangle::new((20, 30).into(), (10, 10).into()),
            color: false,
        };
        let mut elements = Vec::new();
        drawn(
            &[glyph],
            [0.0, 0.0, 1.0, 1.0],
            &mut Vec::new(),
            &mut elements,
        );
        let texture = gpu::texture(&mut gpu.renderer, "test", (64, 64)).expect("a texture");
        scene::draw_into(
            &mut gpu.renderer,
            &texture,
            elements,
            Size::from((64, 64)),
            Transform::Normal,
            [0.0; 4],
        )
        .expect("drawn");
        let image = crate::gpu::testing::read(
            &mut gpu.renderer,
            &texture,
            Rectangle::new((20, 30).into(), (10, 10).into()),
        )
        .expect("read back");
        assert!(
            image
                .pixels
                .as_chunks::<4>()
                .0
                .iter()
                .all(|&pixel| pixel == [0, 0, 255, 255]),
            "{:?}",
            &image.pixels[..8]
        );
    }

    #[test]
    fn color_glyph_keeps_full_alpha_when_text_color_is_dimmed() {
        let mut gpu = Gpu::any().expect("a GPU");
        let page = gpu::texture(&mut gpu.renderer, "test", (16, 16)).expect("a page");
        let glyph = Placed {
            page,
            source: Point::from((0, 0)),
            place: Rectangle::new((0, 0).into(), (16, 16).into()),
            color: true,
        };
        let mut elements = Vec::new();
        drawn(
            std::slice::from_ref(&glyph),
            [0.0, 0.0, 0.0, 0.62],
            &mut Vec::new(),
            &mut elements,
        );
        assert_eq!(elements.len(), 1);
        assert!((elements[0].alpha - 1.0).abs() < f32::EPSILON);

        let mut hidden = Vec::new();
        drawn(&[glyph], [0.0, 0.0, 0.0, 0.0], &mut Vec::new(), &mut hidden);
        assert!(hidden.is_empty());
    }

    fn test_face() -> Arc<Face> {
        const SANS: &str = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../meridian-testing/fonts/InterVariable.ttf"
        );
        let font_data = if std::path::Path::new(SANS).is_file() {
            let bytes = std::fs::read(SANS).expect("the tests' font");
            meridian_text::FontData::new(meridian_text::Blob::from(bytes), 0)
        } else {
            assert!(
                !std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../Cargo.toml"))
                    .is_file(),
                "missing workspace test font at {SANS}"
            );
            let mut typesetter = meridian_text::Typesetter::default();
            typesetter
                .set("H", &meridian_text::Font::BODY, None)
                .runs
                .into_iter()
                .next()
                .expect("a fallback system sans run")
                .font
        };
        Arc::new(Face::of(&font_data, &[]).expect("a face"))
    }

    #[test]
    fn full_hinting_snaps_horizontal_pen_to_whole_pixels() {
        let mut gpu = Gpu::any().expect("a GPU");
        let face = test_face();
        let glyph_id = face.font().charmap().map('H').expect("glyph H").to_u32();
        let run = Run {
            face: &face,
            ppem: 16.0,
            stretch: 1.0,
            skew: 0.0,
            embolden: false,
            foreground: [1.0; 4],
        };
        let bounds = Rectangle::from_size((200, 100).into());

        let full = Glyphs::default();
        full.prepare(Hinting::Full);
        let (placed_full, _) = full
            .place(
                &mut gpu.renderer,
                run,
                [
                    (glyph_id, Point::from((10.0, 30.0))),
                    (glyph_id, Point::from((10.25, 30.0))),
                    (glyph_id, Point::from((10.75, 30.0))),
                ],
                bounds,
            )
            .expect("placed under full hinting");
        assert_eq!(placed_full.len(), 3);
        let entries_full = full.0.borrow();
        assert_eq!(
            entries_full.entries.len(),
            1,
            "full hinting must collapse fractional x offsets to step 0"
        );
        assert!(
            entries_full.entries.keys().all(|key| key.step == 0),
            "full hinting must use step 0 only"
        );
        assert_eq!(placed_full[0].place.loc.x, placed_full[1].place.loc.x);
        assert_eq!(placed_full[2].place.loc.x, placed_full[0].place.loc.x + 1);

        let slight = Glyphs::default();
        slight.prepare(Hinting::Slight);
        slight
            .place(
                &mut gpu.renderer,
                run,
                [
                    (glyph_id, Point::from((10.0, 30.0))),
                    (glyph_id, Point::from((10.25, 30.0))),
                    (glyph_id, Point::from((10.75, 30.0))),
                ],
                bounds,
            )
            .expect("placed under slight hinting");
        assert_eq!(
            slight.0.borrow().entries.len(),
            3,
            "slight hinting must preserve distinct subpixel steps"
        );
    }

    fn rasterized_glyph(
        gpu: &mut Gpu,
        face: &Arc<Face>,
        glyph_id: u32,
        ppem: f64,
        skew: f32,
        embolden: bool,
    ) -> (Placed, Vec<u8>) {
        let glyphs = Glyphs::default();
        glyphs.prepare(Hinting::Slight);
        let run = Run {
            face,
            ppem,
            stretch: 1.0,
            skew,
            embolden,
            foreground: [1.0; 4],
        };
        let (placed, _) = glyphs
            .place(
                &mut gpu.renderer,
                run,
                [(glyph_id, Point::from((40.0, 80.0)))],
                Rectangle::from_size((200, 200).into()),
            )
            .expect("placed glyph");
        glyphs
            .flush(&mut gpu.renderer, &mut Rasterizer::default())
            .expect("rasterized glyph");
        let placed = placed.into_iter().next().expect("one placed glyph");
        let image = crate::gpu::testing::read(
            &mut gpu.renderer,
            &placed.page,
            Rectangle::new(placed.source, placed.place.size),
        )
        .expect("read back");
        let pixels = image
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .map(|px| px[0])
            .collect();
        (placed, pixels)
    }

    fn row_centroid(pixels: &[u8], width: usize, row: usize) -> Option<f64> {
        let start = row * width;
        let (sum_wx, sum_w) = pixels[start..start + width].iter().enumerate().fold(
            (0.0_f64, 0.0_f64),
            |(wx, w), (x, &cov)| {
                let cov = f64::from(cov);
                (wx + cov * x as f64, w + cov)
            },
        );
        (sum_w > 0.0).then_some(sum_wx / sum_w)
    }

    #[test]
    fn synthetic_oblique_slants_manrope_and_embolden_thickens_glyph() {
        let mut gpu = Gpu::any().expect("a GPU");
        let manrope_path = std::path::Path::new("/usr/share/meridian/fonts/Manrope[wght].ttf");
        let face = if manrope_path.is_file() {
            let bytes = std::fs::read(manrope_path).expect("Manrope font");
            let font_data = meridian_text::FontData::new(meridian_text::Blob::from(bytes), 0);
            Arc::new(Face::of(&font_data, &[]).expect("Manrope face"))
        } else {
            test_face()
        };
        let stem_glyph = face.font().charmap().map('I').expect("glyph I").to_u32();

        let (upright_placed, upright_px) =
            rasterized_glyph(&mut gpu, &face, stem_glyph, 48.0, 0.0, false);
        let (slanted_placed, slanted_px) =
            rasterized_glyph(&mut gpu, &face, stem_glyph, 48.0, 14.0, false);

        let upright_w = upright_placed.place.size.w as usize;
        let upright_h = upright_placed.place.size.h as usize;
        let slanted_w = slanted_placed.place.size.w as usize;
        let slanted_h = slanted_placed.place.size.h as usize;

        let upright_top = row_centroid(&upright_px, upright_w, 3).expect("upright top");
        let upright_bot = row_centroid(&upright_px, upright_w, upright_h - 4).expect("upright bot");
        let slanted_top = row_centroid(&slanted_px, slanted_w, 3).expect("slanted top");
        let slanted_bot = row_centroid(&slanted_px, slanted_w, slanted_h - 4).expect("slanted bot");

        assert!(
            (upright_top - upright_bot).abs() < 1.0,
            "upright stem should be vertical: top={upright_top} bot={upright_bot}"
        );
        assert!(
            slanted_top - slanted_bot > 4.0,
            "14-degree synthetic oblique must lean top right of bottom: top={slanted_top} bot={slanted_bot}"
        );

        let bold_glyph = face.font().charmap().map('H').expect("glyph H").to_u32();
        let (reg_placed, reg_px) = rasterized_glyph(&mut gpu, &face, bold_glyph, 48.0, 0.0, false);
        let (bold_placed, bold_px) = rasterized_glyph(&mut gpu, &face, bold_glyph, 48.0, 0.0, true);

        let reg_cov: u64 = reg_px.iter().map(|&v| u64::from(v)).sum();
        let bold_cov: u64 = bold_px.iter().map(|&v| u64::from(v)).sum();
        assert!(
            bold_placed.place.size.w > reg_placed.place.size.w,
            "emboldened glyph must be wider: bold={} vs reg={}",
            bold_placed.place.size.w,
            reg_placed.place.size.w
        );
        assert!(
            bold_cov > reg_cov + reg_cov / 10,
            "emboldened glyph must carry substantially more coverage: bold={bold_cov} vs reg={reg_cov}"
        );
    }
}
