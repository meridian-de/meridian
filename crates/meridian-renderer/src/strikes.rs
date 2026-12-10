//! Color glyphs kept as pictures, as some emoji fonts keep them: a strike
//! of CBDT or sbix nearest the size drawn at, scaled to it on the GPU.

use drm_fourcc::DrmFourcc;
use meridian_vulkan::{Renderer, Texture, VulkanError};
use skrifa::{
    GlyphId, MetadataProvider,
    bitmap::{BitmapData, BitmapStrikes, Origin},
    instance::{LocationRef, Size as Ppem},
};

use super::color_glyphs::{Drawing, LARGEST, PADDING, drawn_into};
use crate::{
    face::Face,
    geometry::{Physical, Point, Rectangle, Transform},
    gpu::{
        self,
        programs::{halved, premultiply},
    },
    scene::{self, Draw, Element, Id, Sampled},
};

/// A glyph's picture from a strike, and where it is shown.
#[derive(Debug, Clone)]
pub struct Strike {
    /// The pixels it takes from the one its pen is at, padding included.
    pub bounds: Rectangle<i32, Physical>,
    shown: Rectangle<i32, Physical>,
    pixels: Vec<u8>,
    size: (u32, u32),
    fourcc: DrmFourcc,
    premultiplied: bool,
}

/// The picture of glyph `glyph` of `face` from its strike nearest the size
/// of `drawing`, placed as its metrics say; none when the face keeps no
/// colored picture of it.
pub fn strike(face: &Face, glyph: u32, drawing: Drawing) -> Option<Strike> {
    let font = face.font();
    let strikes = BitmapStrikes::new(&font);
    if strikes.is_empty() {
        return None;
    }
    let found = strikes.glyph_for_size(Ppem::new(drawing.ppem), GlyphId::new(glyph))?;
    let (width, height) = (found.width, found.height);
    if width == 0 || height == 0 || width > LARGEST as u32 || height > LARGEST as u32 {
        return None;
    }
    let (pixels, size, fourcc, premultiplied) = match found.data {
        BitmapData::Png(png) => {
            let (pixels, size) = decoded(png)?;
            (pixels, size, DrmFourcc::Abgr8888, false)
        }
        // Premultiplied, in the byte order of ARGB8888.
        BitmapData::Bgra(bytes) => {
            let pixels = bytes.get(..(width * height * 4) as usize)?.to_vec();
            (pixels, (width, height), DrmFourcc::Argb8888, true)
        }
        // A mask is drawn from the outline beside it.
        BitmapData::Mask(_) => return None,
    };
    let units_per_em = font
        .metrics(Ppem::unscaled(), LocationRef::default())
        .units_per_em;
    let unit = drawing.ppem / f32::from(units_per_em.max(1));
    let across = drawing.ppem * drawing.stretch / found.ppem_x.max(1.0);
    let down = drawing.ppem / found.ppem_y.max(1.0);
    let left =
        drawing.shift + found.bearing_x * unit * drawing.stretch + found.inner_bearing_x * across;
    let rise = found.bearing_y * unit + found.inner_bearing_y * down;
    let (shown_width, shown_height) = (width as f32 * across, height as f32 * down);
    let top = match found.placement_origin {
        Origin::TopLeft => -rise,
        Origin::BottomLeft => -rise - shown_height,
    };
    let shown_size = (
        (shown_width.round() as i32).clamp(1, LARGEST),
        (shown_height.round() as i32).clamp(1, LARGEST),
    );
    let bounds = Rectangle::new(
        (left.round() as i32 - PADDING, top.round() as i32 - PADDING).into(),
        (shown_size.0 + 2 * PADDING, shown_size.1 + 2 * PADDING).into(),
    );
    Some(Strike {
        bounds,
        shown: Rectangle::new((PADDING, PADDING).into(), shown_size.into()),
        pixels,
        size,
        fourcc,
        premultiplied,
    })
}

fn decoded(png: &[u8]) -> Option<(Vec<u8>, (u32, u32))> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(png));
    decoder.set_transformations(
        png::Transformations::EXPAND | png::Transformations::STRIP_16 | png::Transformations::ALPHA,
    );
    let mut reader = decoder.read_info().ok()?;
    let largest = LARGEST as u32;
    let header = reader.info();
    if header.width > largest || header.height > largest {
        return None;
    }
    let mut pixels = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut pixels).ok()?;
    pixels.truncate(info.buffer_size());
    let pixels = match info.color_type {
        png::ColorType::Rgba => pixels,
        png::ColorType::GrayscaleAlpha => pixels
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|pixel| [pixel[0], pixel[0], pixel[0], pixel[1]])
            .collect(),
        _ => return None,
    };
    Some((pixels, (info.width, info.height)))
}

impl Strike {
    fn picture(&self, renderer: &mut Renderer) -> Result<Texture, VulkanError> {
        let (width, height) = self.size;
        let uploaded = renderer.import_memory(
            &self.pixels,
            self.fourcc as u32,
            self.size,
            width as usize * 4,
            false,
        )?;
        let mut picture = if self.premultiplied {
            uploaded
        } else {
            let texture = gpu::texture(
                renderer,
                "glyph strike",
                (width.cast_signed(), height.cast_signed()),
            )?;
            scene::pass(
                renderer,
                &premultiply::SHADER,
                &premultiply::Params {},
                Some(&uploaded),
                &texture,
            )?;
            texture
        };
        let (mut width, mut height) = self.size;
        let shown = (
            self.shown.size.w.cast_unsigned(),
            self.shown.size.h.cast_unsigned(),
        );
        while width >= 2 * shown.0 && height >= 2 * shown.1 {
            (width, height) = (width.div_ceil(2), height.div_ceil(2));
            let half = gpu::texture(
                renderer,
                "glyph strike",
                (width.cast_signed(), height.cast_signed()),
            )?;
            scene::pass(renderer, &halved::SHADER, &(), Some(&picture), &half)?;
            picture = half;
        }
        Ok(picture)
    }
}

/// A strike to draw into `target` with the top left of its bounds at `at`.
pub struct Job<'a> {
    pub strike: &'a Strike,
    pub target: &'a Texture,
    pub at: Point<i32, Physical>,
}

struct Target<'a> {
    texture: &'a Texture,
    places: Vec<Rectangle<i32, Physical>>,
    elements: Vec<Element<Texture>>,
}

/// Draws `jobs` into their targets, the rest of each kept.
///
/// # Errors
/// When the GPU refuses a texture or a draw.
pub fn draw(renderer: &mut Renderer, jobs: &[Job<'_>]) -> Result<(), VulkanError> {
    let mut targets: Vec<Target<'_>> = Vec::new();
    for job in jobs {
        let picture = job.strike.picture(renderer)?;
        let (width, height) = picture.size();
        let shown = job.strike.shown;
        let geometry = Rectangle::new(
            (job.at.x + shown.loc.x, job.at.y + shown.loc.y).into(),
            shown.size,
        );
        let sampled = Sampled {
            image: picture,
            src: Rectangle::from_size((f64::from(width), f64::from(height)).into()),
            transform: Transform::Normal,
            content: None,
        };
        let element = Element::new(Id::new(), geometry, Draw::Texture(sampled));
        let place = Rectangle::new(job.at, job.strike.bounds.size);
        if let Some(target) = targets
            .iter_mut()
            .find(|target| target.texture.same(job.target))
        {
            target.places.push(place);
            target.elements.push(element);
        } else {
            targets.push(Target {
                texture: job.target,
                places: vec![place],
                elements: vec![element],
            });
        }
    }
    for target in targets {
        drawn_into(renderer, target.texture, &target.places, &target.elements)?;
    }
    Ok(())
}

#[cfg(test)]
pub(super) mod tests {
    use meridian_text::{Blob, FontData};

    use super::*;
    use crate::gpu::testing::Gpu;

    /// Fonts showing U+1F7E5 as a strike of 64 pixels at ppem 64, its left
    /// half red and its right half blue, from 52 pixels above the baseline
    /// to 12 below: one keeps it in CBDT, the other in sbix.
    pub const FONTS: [&str; 2] = ["strike-cbdt.ttf", "strike-sbix.ttf"];

    pub fn face(name: &str) -> Face {
        let path = format!("{}/tests/fonts/{name}", env!("CARGO_MANIFEST_DIR"));
        let bytes = std::fs::read(path).expect("the font");
        Face::of(&FontData::new(Blob::from(bytes), 0), &[]).expect("a face")
    }

    pub fn square(face: &Face) -> u32 {
        face.font()
            .charmap()
            .map('\u{1F7E5}')
            .expect("in the font")
            .to_u32()
    }

    fn at(ppem: f32) -> Drawing {
        Drawing {
            ppem,
            stretch: 1.0,
            shift: 0.0,
            foreground: [0.0, 0.0, 0.0, 1.0],
        }
    }

    #[test]
    fn a_strike_is_placed_and_scaled_as_its_metrics_say() {
        for name in FONTS {
            let face = face(name);
            let strike = strike(&face, square(&face), at(32.0)).expect(name);
            assert_eq!(
                strike.bounds,
                Rectangle::new((-1, -27).into(), (34, 34).into()),
                "{name}"
            );
            assert_eq!(
                strike.shown,
                Rectangle::new((1, 1).into(), (32, 32).into()),
                "{name}"
            );
            assert_eq!(strike.size, (64, 64), "{name}");
        }
    }

    #[test]
    fn a_picture_is_halved_while_it_stays_as_large_as_it_is_shown() {
        let mut gpu = Gpu::any().expect("a GPU");
        let face = face(FONTS[0]);
        for (ppem, size) in [(16.0, (16, 16)), (20.0, (32, 32)), (40.0, (64, 64))] {
            let strike = strike(&face, square(&face), at(ppem)).expect("a strike");
            let picture = strike.picture(&mut gpu.renderer).expect("a picture");
            assert_eq!(picture.size(), size, "at {ppem}");
        }
    }

    #[test]
    fn a_png_larger_than_a_strike_is_refused_before_it_is_decoded() {
        let mut png = Vec::new();
        let mut encoder = png::Encoder::new(&mut png, 1 << 20, 1 << 20);
        encoder.set_color(png::ColorType::Rgba);
        let mut writer = encoder.write_header().expect("a header");
        writer
            .write_chunk(png::chunk::IDAT, &[0; 16])
            .expect("the start of its pixels");
        drop(writer);
        assert!(decoded(&png).is_none());
    }

    #[test]
    fn a_glyph_without_a_strike_has_none() {
        let face = face(FONTS[0]);
        assert!(strike(&face, 0, at(32.0)).is_none());
    }

    #[test]
    fn a_strike_is_drawn_smaller_in_its_colours() {
        let mut gpu = Gpu::any().expect("a GPU");
        for name in FONTS {
            let face = face(name);
            let strike = strike(&face, square(&face), at(16.0)).expect(name);
            let size = strike.bounds.size;
            let target =
                gpu::texture(&mut gpu.renderer, "test", (size.w, size.h)).expect("a texture");
            draw(
                &mut gpu.renderer,
                &[Job {
                    strike: &strike,
                    target: &target,
                    at: Point::from((0, 0)),
                }],
            )
            .expect("drawn");
            let image =
                crate::gpu::testing::read(&mut gpu.renderer, &target, Rectangle::from_size(size))
                    .expect("read back");
            let pixel = |x: i32, y: i32| {
                let at = ((y * size.w + x) * 4) as usize;
                &image.pixels[at..at + 4]
            };
            assert_eq!(pixel(0, 0), [0; 4], "{name}: the padding is clear");
            assert_eq!(pixel(2, 8), [255, 0, 0, 255], "{name}: the left is red");
            assert_eq!(pixel(15, 8), [0, 0, 255, 255], "{name}: the right is blue");
        }
    }
}
