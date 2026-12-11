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
    outline::{DrawSettings, Engine, HintingInstance, HintingOptions, SmoothMode, Target},
};

use super::{
    OutputElement,
    color_glyphs::{self, Painted},
    raster::{Rasterizer, Rule, Shape, extent},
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
/// in 64ths and 256ths, and at which step across a pixel; a color glyph
/// painted in the color of its text, in that color too.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Key {
    face: u64,
    glyph: u32,
    ppem: u32,
    stretch: u32,
    step: u8,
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
        let mut pen = crate::raster::Pen::new(|x, y| (x * stretch + shift, -y));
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
        let drawn = match hinter {
            Some(hinter) => glyph.draw(DrawSettings::hinted(hinter, false), &mut pen),
            None => glyph.draw(
                DrawSettings::unhinted(Ppem::new(ppem), face.location()),
                &mut pen,
            ),
        };
        drawn.ok()?;
        let mut lines = pen.outline.lines();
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
}
