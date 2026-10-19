//! Text drawn from glyph outlines: each glyph rasterized once at the size
//! and the quarter pixel across it is drawn at, kept in pages of coverage
//! all text shares, and drawn [`RUN`] glyphs of a page to an element.

use std::{cell::RefCell, collections::HashMap, sync::Arc};

use meridian_kms::drm::buffer::DrmFourcc;
use meridian_vulkan::{Renderer, Texture, VulkanError};
use skrifa::{
    GlyphId, MetadataProvider,
    instance::Size as Ppem,
    outline::{
        DrawSettings, Engine, HintingInstance, HintingOptions, OutlinePen, SmoothMode, Target,
    },
};

use super::raster::{Outline, Rasterizer, Shape};
use crate::{
    fonts::Face,
    geometry::{Physical, Point, Rectangle, Size},
    settings::Hinting,
};

/// The most glyphs an element draws, as `glyphs.frag` is built for.
pub const RUN: usize = 32;
/// A page's side, in pixels.
pub const PAGE: i32 = 1024;
/// The pages kept while the glyphs drawn fit in them; more are made only
/// for glyphs drawn in the same frame, and go once they are not.
const MOST_PAGES: usize = 4;
const SUBPIXELS: f64 = 4.0;
/// Clear pixels round each glyph in its page, so that none is sampled
/// from beside another.
const PADDING: i32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    face: u64,
    glyph: u32,
    ppem: u32,
    stretch: u32,
    step: u8,
}

/// What is known of a glyph: the pixels its coverage takes from the pixel
/// its pen is at, padding included, none when it covers nothing; where it
/// is in a page, once drawn.
#[derive(Debug, Clone, Copy)]
struct Entry {
    bounds: Option<Rectangle<i32, Physical>>,
    slot: Option<Slot>,
    used: u64,
}

type Slot = (u64, Point<i32, Physical>);

type Outlined = (Rectangle<i32, Physical>, Vec<[f32; 4]>);

#[derive(Debug)]
struct Page {
    id: u64,
    texture: Texture,
    shelves: Vec<(i32, i32, i32)>,
    bottom: i32,
    used: u64,
}

impl Page {
    fn allocate(&mut self, size: Size<i32, Physical>) -> Option<Point<i32, Physical>> {
        let fits = |&(_, height, filled): &(i32, i32, i32)| {
            height >= size.h && height * 2 <= size.h * 3 && filled + size.w <= PAGE
        };
        if let Some(shelf) = self.shelves.iter_mut().find(|shelf| fits(shelf)) {
            let at = Point::from((shelf.2, shelf.0));
            shelf.2 += size.w;
            return Some(at);
        }
        // Rounded up so that glyphs of sizes near it share the shelf.
        let height = size
            .h
            .cast_unsigned()
            .next_multiple_of(4)
            .cast_signed()
            .min(PAGE);
        if self.bottom + height > PAGE || size.w > PAGE {
            return None;
        }
        self.shelves.push((self.bottom, height, size.w));
        let at = Point::from((0, self.bottom));
        self.bottom += height;
        Some(at)
    }
}

#[derive(Debug)]
struct Pending {
    page: u64,
    lines: Vec<[f32; 4]>,
    size: Size<i32, Physical>,
    at: Point<i32, Physical>,
}

/// A glyph placed: the page it is drawn from, where in it, and where it
/// goes, in output pixels, padding included.
#[derive(Debug, Clone)]
pub struct Placed {
    pub page: Texture,
    pub source: Point<i32, Physical>,
    pub place: Rectangle<i32, Physical>,
}

/// Glyphs of one face at one size, in output pixels: ems across and down.
#[derive(Debug, Clone, Copy)]
pub struct Run<'a> {
    pub face: &'a Arc<Face>,
    pub ppem: f64,
    pub stretch: f64,
}

#[derive(Debug, Default)]
pub struct Glyphs(RefCell<Atlas>);

#[derive(Default)]
struct Atlas {
    hinting: Hinting,
    generation: u64,
    entries: HashMap<Key, Entry>,
    pages: Vec<Page>,
    pages_made: u64,
    hinters: HashMap<(u64, u32), (Option<HintingInstance>, u64)>,
    pending: Vec<Pending>,
    rasterizer: Rasterizer,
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
            atlas.entries.clear();
            atlas.hinters.clear();
            atlas.pages.clear();
            atlas.pending.clear();
        }
        atlas.generation += 1;
        let kept = atlas.generation - 1;
        while atlas.pages.len() > MOST_PAGES {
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

    /// Places glyphs of `run` with their pens at `pens`, in output pixels,
    /// those that show within `bounds`: the glyphs not drawn before are
    /// rasterized by the next [`Glyphs::flush`].
    ///
    /// # Errors
    /// When a page cannot be made.
    pub fn place(
        &self,
        renderer: &mut Renderer,
        run: Run<'_>,
        pens: impl IntoIterator<Item = (u32, Point<f64, Physical>)>,
        bounds: Rectangle<i32, Physical>,
    ) -> Result<Vec<Placed>, VulkanError> {
        let atlas = &mut *self.0.borrow_mut();
        let ppem = (run.ppem * 64.0).round();
        let stretch = (run.stretch * 256.0).round();
        if ppem < 1.0
            || stretch < 1.0
            || ppem > f64::from(u32::MAX)
            || stretch > f64::from(u32::MAX)
        {
            return Ok(Vec::new());
        }
        let mut placed = Vec::new();
        for (glyph, pen) in pens {
            let steps = ((pen.x - pen.x.floor()) * SUBPIXELS).round();
            let pixel = Point::<i32, Physical>::from((
                (pen.x.floor() + (steps / SUBPIXELS).floor()) as i32,
                pen.y.round() as i32,
            ));
            let key = Key {
                face: run.face.id,
                glyph,
                ppem: ppem as u32,
                stretch: stretch as u32,
                step: (steps % SUBPIXELS) as u8,
            };
            let generation = atlas.generation;
            let mut outlined = None;
            let entry = if let Some(entry) = atlas.entries.get_mut(&key) {
                entry.used = generation;
                *entry
            } else {
                let outline = atlas.outline(run.face, key);
                let entry = Entry {
                    bounds: outline.as_ref().map(|(bounds, _)| *bounds),
                    slot: None,
                    used: generation,
                };
                atlas.entries.insert(key, entry);
                outlined = outline.map(|(_, lines)| lines);
                entry
            };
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
            let (page, source) = if let Some(slot) = entry.slot {
                slot
            } else {
                let Some(lines) =
                    outlined.or_else(|| atlas.outline(run.face, key).map(|(_, lines)| lines))
                else {
                    continue;
                };
                let Some(slot) = atlas.allocate(renderer, extent.size)? else {
                    continue;
                };
                atlas.pending.push(Pending {
                    page: slot.0,
                    lines,
                    size: extent.size,
                    at: slot.1,
                });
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
            });
        }
        Ok(placed)
    }

    /// Rasterizes the glyphs placed since the last time into their pages.
    ///
    /// # Errors
    /// When the GPU refuses a draw: the page it was for goes, its glyphs
    /// rasterized again into another as they are next drawn.
    pub fn flush(&self, renderer: &mut Renderer) -> Result<(), VulkanError> {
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
                    };
                    (shape, glyph.at)
                })
                .collect();
            let page = atlas.pages[at].texture.clone();
            if let Err(error) = atlas.rasterizer.rasterize(renderer, &page, &shapes) {
                atlas.drop_page(at);
                failed.get_or_insert(error);
            }
        }
        failed.map_or(Ok(()), Err)
    }
}

impl Atlas {
    /// A glyph's outline in its pixels, padding included, and the pixels it
    /// takes from the one its pen is at; none when it covers nothing or
    /// the face has no such glyph.
    fn outline(&mut self, face: &Face, key: Key) -> Option<Outlined> {
        let ppem = key.ppem as f32 / 64.0;
        let font = face.font();
        let outlines = font.outline_glyphs();
        let glyph = outlines.get(GlyphId::new(key.glyph))?;
        let mut pen = Pen {
            outline: Outline::default(),
            stretch: key.stretch as f32 / 256.0,
            shift: f32::from(key.step) / SUBPIXELS as f32,
        };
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
        let (left, top, right, bottom) = lines.iter().fold(
            (f32::MAX, f32::MAX, f32::MIN, f32::MIN),
            |(left, top, right, bottom), &[x0, y0, x1, y1]| {
                (
                    left.min(x0).min(x1),
                    top.min(y0).min(y1),
                    right.max(x0).max(x1),
                    bottom.max(y0).max(y1),
                )
            },
        );
        if lines.is_empty() || !(left.is_finite() && right.is_finite()) {
            return None;
        }
        let (left, top) = (left.floor(), top.floor());
        let (right, bottom) = (right.ceil(), bottom.ceil());
        let width = right - left;
        let height = bottom - top;
        let padding = PADDING as f32;
        for line in &mut lines {
            line[0] += padding - left;
            line[2] += padding - left;
            line[1] += padding - top;
            line[3] += padding - top;
        }
        let bounds = Rectangle::new(
            (left as i32 - PADDING, top as i32 - PADDING).into(),
            (width as i32 + 2 * PADDING, height as i32 + 2 * PADDING).into(),
        );
        Some((bounds, lines))
    }

    fn allocate(
        &mut self,
        renderer: &mut Renderer,
        size: Size<i32, Physical>,
    ) -> Result<Option<Slot>, VulkanError> {
        if size.w > PAGE || size.h > PAGE {
            return Ok(None);
        }
        if let Some(found) = self
            .pages
            .iter_mut()
            .find_map(|page| Some((page.id, page.allocate(size)?)))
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
        if self.pages.len() >= MOST_PAGES
            && let Some(stale) = stale
        {
            self.drop_page(stale);
        }
        // A page drawn from may still be in a frame not yet shown, so one
        // let go is replaced, never drawn over.
        let texture = crate::renderer::texture_of(renderer, DrmFourcc::R8, (PAGE, PAGE))?;
        self.pages_made += 1;
        let mut page = Page {
            id: self.pages_made,
            texture,
            shelves: Vec::new(),
            bottom: 0,
            used: self.generation,
        };
        let found = page.allocate(size).map(|at| (page.id, at));
        self.pages.push(page);
        Ok(found)
    }

    fn drop_page(&mut self, at: usize) {
        let id = self.pages.remove(at).id;
        for entry in self.entries.values_mut() {
            if entry.slot.is_some_and(|(page, _)| page == id) {
                entry.slot = None;
            }
        }
    }
}

struct Pen {
    outline: Outline,
    stretch: f32,
    shift: f32,
}

impl Pen {
    fn at(&self, x: f32, y: f32) -> (f32, f32) {
        (x * self.stretch + self.shift, -y)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::gpu::Gpu;

    fn page() -> Page {
        let mut gpu = Gpu::any().expect("a GPU");
        Page {
            id: 1,
            texture: crate::renderer::texture_of(&mut gpu.renderer, DrmFourcc::R8, (PAGE, PAGE))
                .expect("a texture"),
            shelves: Vec::new(),
            bottom: 0,
            used: 0,
        }
    }

    #[test]
    fn glyphs_near_a_shelf_height_share_it_and_others_start_their_own() {
        let mut page = page();
        assert_eq!(page.allocate((10, 14).into()), Some((0, 0).into()));
        assert_eq!(page.allocate((10, 16).into()), Some((10, 0).into()));
        // Too short for the shelf: it would waste more than a third.
        assert_eq!(page.allocate((10, 8).into()), Some((0, 16).into()));
        assert_eq!(page.allocate((10, 30).into()), Some((0, 24).into()));
        assert_eq!(page.allocate((PAGE, 10).into()), Some((0, 56).into()));
        assert_eq!(page.allocate((10, PAGE).into()), None);
    }

    #[test]
    fn pages_past_the_most_kept_go_once_frames_no_longer_draw_from_them() {
        let mut gpu = Gpu::any().expect("a GPU");
        let glyphs = Glyphs::default();
        glyphs.prepare(Hinting::Slight);
        let whole = Size::from((PAGE, PAGE));
        let mut atlas = glyphs.0.borrow_mut();
        let first = (0..=MOST_PAGES)
            .map(|_| atlas.allocate(&mut gpu.renderer, whole).expect("room"))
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
            },
            Entry {
                bounds: Some(Rectangle::from_size(whole)),
                slot: Some(first),
                used: generation,
            },
        );
        assert_eq!(
            atlas.pages.len(),
            MOST_PAGES + 1,
            "every page drawn from kept"
        );
        drop(atlas);

        // The next frame may still show what the last drew.
        glyphs.prepare(Hinting::Slight);
        assert_eq!(glyphs.0.borrow().pages.len(), MOST_PAGES + 1);
        glyphs.prepare(Hinting::Slight);
        let mut atlas = glyphs.0.borrow_mut();
        assert_eq!(atlas.pages.len(), MOST_PAGES);
        assert!(atlas.pages.iter().all(|page| page.id != first.0));
        assert!(atlas.entries.values().all(|entry| entry.slot.is_none()));

        // Full, and none drawn from this frame: the oldest is made again.
        let ids: Vec<u64> = atlas.pages.iter().map(|page| page.id).collect();
        let (made, _) = atlas
            .allocate(&mut gpu.renderer, whole)
            .expect("room")
            .expect("a page");
        assert_eq!(atlas.pages.len(), MOST_PAGES);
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
            .allocate(&mut gpu.renderer, (8, 8).into())
            .expect("room");
        glyphs.prepare(Hinting::Slight);
        assert_eq!(glyphs.0.borrow().pages.len(), 1);
        glyphs.prepare(Hinting::None);
        assert!(glyphs.0.borrow().pages.is_empty());
    }
}
