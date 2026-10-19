//! Shapes rasterized on the GPU: an outline flattened into lines on the
//! CPU and cut into bands of rows, how much of each pixel it winds round
//! summed line by line on the GPU, then made coverage.
//! Glyphs, icons and paths all go through it.

use meridian_kms::drm::buffer::DrmFourcc;
use meridian_vulkan::{Renderer, Texture, VulkanError};

use super::rounded::unit_space;
use crate::{
    geometry::{Physical, Point, Rectangle, Size, Transform},
    renderer::{
        self,
        programs::{covered, raster_16, raster_64, raster_256},
    },
    scene::{self, Draw, Drawn, Element, Id, Input, Sampled},
};

const TOLERANCE: f32 = 0.05;
const MOST_STEPS: f32 = 1024.0;
const BAND: i32 = 16;
/// The most lines one draw takes, as the largest raster shader holds.
const MOST_LINES: usize = 256;

/// An outline in pixels, flattened into lines as it is drawn. Lines that
/// run straight across add nothing to a pixel's winding and are left out.
#[derive(Debug, Clone, Default)]
pub struct Outline {
    lines: Vec<[f32; 4]>,
    start: (f32, f32),
    at: (f32, f32),
}

impl Outline {
    pub fn move_to(&mut self, x: f32, y: f32) {
        self.close();
        self.start = (x, y);
        self.at = (x, y);
    }

    #[expect(
        clippy::float_cmp,
        reason = "only a line exactly straight across adds nothing to a winding"
    )]
    pub fn line_to(&mut self, x: f32, y: f32) {
        let (from_x, from_y) = self.at;
        if from_y != y {
            self.lines.push([from_x, from_y, x, y]);
        }
        self.at = (x, y);
    }

    pub fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let (x0, y0) = self.at;
        // A quadratic strays from its chord by a quarter of its second
        // difference times the square of the share of it a line takes.
        let bend = (x0 - 2.0 * x1 + x).hypot(y0 - 2.0 * y1 + y);
        let steps = (bend / (4.0 * TOLERANCE))
            .sqrt()
            .ceil()
            .clamp(1.0, MOST_STEPS);
        for step in 1..=steps as u32 {
            let t = step as f32 / steps;
            let u = 1.0 - t;
            self.line_to(
                u * u * x0 + 2.0 * u * t * x1 + t * t * x,
                u * u * y0 + 2.0 * u * t * y1 + t * t * y,
            );
        }
    }

    pub fn cubic_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let (x0, y0) = self.at;
        // Wang's formula: steps enough for the largest second difference.
        let bend = (x0 - 2.0 * x1 + x2)
            .hypot(y0 - 2.0 * y1 + y2)
            .max((x1 - 2.0 * x2 + x).hypot(y1 - 2.0 * y2 + y));
        let steps = (0.75 * bend / TOLERANCE)
            .sqrt()
            .ceil()
            .clamp(1.0, MOST_STEPS);
        for step in 1..=steps as u32 {
            let t = step as f32 / steps;
            let u = 1.0 - t;
            let (first, second, third, last) =
                (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
            self.line_to(
                first * x0 + second * x1 + third * x2 + last * x,
                first * y0 + second * y1 + third * y2 + last * y,
            );
        }
    }

    /// Back to where the contour started.
    pub fn close(&mut self) {
        let (x, y) = self.start;
        self.line_to(x, y);
    }

    /// The lines, the outline closed.
    pub fn lines(mut self) -> Vec<[f32; 4]> {
        self.close();
        self.lines
    }
}

/// A shape to rasterize: its lines, in the pixels of a mask `size` large.
#[derive(Debug, Clone, Copy)]
pub struct Shape<'a> {
    pub lines: &'a [[f32; 4]],
    pub size: Size<i32, Physical>,
}

/// What shapes are summed in before they become coverage: half floats, a
/// pixel's winding added line by line.
#[derive(Debug, Default)]
pub struct Rasterizer {
    scratch: Option<Texture>,
}

impl Rasterizer {
    /// Rasterizes each shape into `target`, a texture of coverage, at the
    /// top left given with it; the rest of the target is left as it is.
    ///
    /// # Errors
    /// When the GPU refuses a texture or a draw.
    pub fn rasterize(
        &mut self,
        renderer: &mut Renderer,
        target: &Texture,
        shapes: &[(Shape<'_>, Point<i32, Physical>)],
    ) -> Result<(), VulkanError> {
        let rects: Vec<Rectangle<i32, Physical>> = shapes
            .iter()
            .map(|(shape, at)| Rectangle::new(*at, shape.size))
            .filter(|rect| !rect.is_empty())
            .collect();
        let Some(region) = rects.iter().copied().reduce(Rectangle::merge) else {
            return Ok(());
        };
        let scratch = self.scratch(renderer, region.size)?;
        let in_scratch = |rect: Rectangle<i32, Physical>| {
            Rectangle::new(rect.loc - region.loc.to_size().to_point(), rect.size)
        };
        let summed: Vec<OutputElement> = shapes
            .iter()
            .filter(|(shape, _)| !shape.size.is_empty())
            .flat_map(|(shape, at)| bands(shape, in_scratch(Rectangle::new(*at, shape.size)).loc))
            .collect();
        let cleared: Vec<_> = rects.iter().copied().map(in_scratch).collect();
        let (width, height) = scratch.size();
        let scratch_size = Size::from((width.cast_signed(), height.cast_signed()));
        let drawn = Drawn {
            damage: cleared.clone(),
            draws: summed
                .iter()
                .map(|element| (element, vec![element.geometry]))
                .collect(),
            clear: cleared,
        };
        let mut frame = renderer.frame(&scratch, scratch.size())?;
        scene::draw(
            &mut frame,
            &drawn,
            scratch_size,
            Transform::Normal,
            [0.0; 4],
        )?;
        frame.finish()?;

        let resolved: Vec<OutputElement> = shapes
            .iter()
            .filter(|(shape, _)| !shape.size.is_empty())
            .map(|(shape, at)| {
                let rect = Rectangle::new(*at, shape.size);
                let from = in_scratch(rect);
                let sampled = Sampled {
                    image: scratch.clone(),
                    src: Rectangle::new(
                        (f64::from(from.loc.x), f64::from(from.loc.y)).into(),
                        (f64::from(from.size.w), f64::from(from.size.h)).into(),
                    ),
                    transform: Transform::Normal,
                    content: None,
                };
                let draw = Draw::effect(&covered::SHADER, &(), Input::Texture(sampled));
                let mut element = Element::new(Id::new(), rect, draw);
                // Coverage takes the place of what was there.
                element.opaque = vec![rect];
                element
            })
            .collect();
        let (width, height) = target.size();
        let target_size = Size::from((width.cast_signed(), height.cast_signed()));
        let drawn = Drawn {
            damage: rects,
            draws: resolved
                .iter()
                .map(|element| (element, vec![element.geometry]))
                .collect(),
            clear: Vec::new(),
        };
        let mut frame = renderer.frame(target, target.size())?;
        scene::draw(&mut frame, &drawn, target_size, Transform::Normal, [0.0; 4])?;
        frame.finish()?;
        Ok(())
    }

    fn scratch(
        &mut self,
        renderer: &mut Renderer,
        size: Size<i32, Physical>,
    ) -> Result<Texture, VulkanError> {
        if let Some(scratch) = &self.scratch {
            let (width, height) = scratch.size();
            if width.cast_signed() >= size.w && height.cast_signed() >= size.h {
                return Ok(scratch.clone());
            }
        }
        let scratch = renderer::texture_of(renderer, DrmFourcc::Abgr16161616f, (size.w, size.h))?;
        self.scratch = Some(scratch.clone());
        Ok(scratch)
    }
}

type OutputElement = Element<Texture>;

fn bands(shape: &Shape<'_>, at: Point<i32, Physical>) -> Vec<OutputElement> {
    let mut drawn = Vec::new();
    let (width, height) = (shape.size.w, shape.size.h);
    for top in (0..height).step_by(BAND as usize) {
        let bottom = (top + BAND).min(height);
        let crossing: Vec<[f32; 4]> = shape
            .lines
            .iter()
            .filter(|line| {
                line[1].min(line[3]) < bottom as f32 && line[1].max(line[3]) > top as f32
            })
            .copied()
            .collect();
        let Some(least) = crossing
            .iter()
            .map(|line| line[0].min(line[2]))
            .reduce(f32::min)
        else {
            continue;
        };
        let left = (least.floor() as i32).clamp(0, width);
        if left >= width {
            continue;
        }
        let quad = Rectangle::new(
            (at.x + left, at.y + top).into(),
            (width - left, bottom - top).into(),
        );
        let origin = [left as f32, top as f32];
        let size = [quad.size.w as f32, quad.size.h as f32];
        for chunk in crossing.chunks(MOST_LINES) {
            let draw = summing(chunk, origin, size);
            drawn.push(Element::new(Id::new(), quad, draw));
        }
    }
    drawn
}

fn summing(lines: &[[f32; 4]], origin: [f32; 2], size: [f32; 2]) -> Draw<Texture> {
    fn held<const N: usize>(lines: &[[f32; 4]]) -> [[f32; 4]; N] {
        let mut held = [[0.0; 4]; N];
        held[..lines.len()].copy_from_slice(lines);
        held
    }
    let count = lines.len() as f32;
    match lines.len() {
        0..=16 => Draw::effect(
            &raster_16::SHADER,
            &raster_16::Params {
                origin,
                size,
                count,
                lines: held(lines),
            },
            unit_space(),
        ),
        17..=64 => Draw::effect(
            &raster_64::SHADER,
            &raster_64::Params {
                origin,
                size,
                count,
                lines: held(lines),
            },
            unit_space(),
        ),
        _ => Draw::effect(
            &raster_256::SHADER,
            &raster_256::Params {
                origin,
                size,
                count,
                lines: held(lines),
            },
            unit_space(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::gpu::Gpu;

    fn rasterized(outline: Outline, size: (i32, i32)) -> Vec<u8> {
        let mut gpu = Gpu::any().expect("a GPU");
        let target =
            renderer::texture_of(&mut gpu.renderer, DrmFourcc::R8, (size.0 + 10, size.1 + 10))
                .expect("a texture");
        let lines = outline.lines();
        let shape = Shape {
            lines: &lines,
            size: Size::from(size),
        };
        Rasterizer::default()
            .rasterize(&mut gpu.renderer, &target, &[(shape, Point::from((3, 5)))])
            .expect("rasterized");
        let image = renderer::read(
            &mut gpu.renderer,
            &target,
            Rectangle::new((3, 5).into(), size.into()),
        )
        .expect("read back");
        image.pixels.chunks_exact(4).map(|pixel| pixel[0]).collect()
    }

    fn rectangle(outline: &mut Outline, x: f32, y: f32, width: f32, height: f32) {
        outline.move_to(x, y);
        outline.line_to(x + width, y);
        outline.line_to(x + width, y + height);
        outline.line_to(x, y + height);
        outline.close();
    }

    #[test]
    fn a_rectangle_covers_its_pixels_and_shares_those_at_its_edges() {
        let mut outline = Outline::default();
        rectangle(&mut outline, 2.0, 3.5, 10.25, 4.0);
        let covered = rasterized(outline, (20, 10));
        let at = |x: usize, y: usize| covered[y * 20 + x];
        assert_eq!(at(5, 5), 255);
        assert_eq!(at(1, 5), 0);
        assert_eq!(at(5, 1), 0);
        // Half of row 3, and a quarter of column 12.
        assert!(at(5, 3).abs_diff(128) <= 1, "{}", at(5, 3));
        assert!(at(12, 5).abs_diff(64) <= 1, "{}", at(12, 5));
        assert_eq!(at(13, 5), 0);
    }

    #[test]
    fn a_circle_covers_as_much_as_its_area() {
        let mut outline = Outline::default();
        // Four cubics, the usual approximation of a circle of radius 30
        // about (40, 40).
        let (c, r, k) = (40.0, 30.0, 0.552_284_8 * 30.0);
        outline.move_to(c + r, c);
        outline.cubic_to(c + r, c + k, c + k, c + r, c, c + r);
        outline.cubic_to(c - k, c + r, c - r, c + k, c - r, c);
        outline.cubic_to(c - r, c - k, c - k, c - r, c, c - r);
        outline.cubic_to(c + k, c - r, c + r, c - k, c + r, c);
        let covered = rasterized(outline, (80, 80));
        let area: f64 = covered.iter().map(|&value| f64::from(value) / 255.0).sum();
        let expected = std::f64::consts::PI * 900.0;
        assert!(
            (area - expected).abs() < expected * 0.002,
            "{area} against {expected}"
        );
    }

    #[test]
    fn overlapping_contours_cover_as_one() {
        let mut outline = Outline::default();
        rectangle(&mut outline, 0.0, 0.0, 20.0, 20.0);
        rectangle(&mut outline, 10.0, 10.0, 20.0, 20.0);
        let covered = rasterized(outline, (40, 40));
        let at = |x: usize, y: usize| covered[y * 40 + x];
        assert_eq!(
            [at(5, 5), at(15, 15), at(25, 25), at(5, 25)],
            [255, 255, 255, 0]
        );
    }

    #[test]
    fn a_shape_with_more_lines_than_a_draw_takes_is_summed_over_several() {
        const TEETH: i32 = 600;
        let mut outline = Outline::default();
        // A comb of 600 thin teeth across one band, each half a pixel wide.
        outline.move_to(0.0, 0.0);
        for tooth in 0..TEETH {
            let x = tooth as f32;
            outline.line_to(x, 8.0);
            outline.line_to(x + 0.5, 8.0);
            outline.line_to(x + 0.5, 0.0);
            outline.line_to(x + 1.0, 0.0);
        }
        outline.line_to(TEETH as f32, 0.0);
        let covered = rasterized(outline, (600, 10));
        let at = |x: usize, y: usize| covered[y * 600 + x];
        for x in [3, 299, 597] {
            assert!(at(x, 4).abs_diff(128) <= 1, "{x}: {}", at(x, 4));
        }
        assert_eq!(at(300, 9), 0);
    }
}
