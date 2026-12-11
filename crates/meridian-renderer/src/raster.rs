//! Shapes rasterized on the GPU: an outline flattened into lines on the
//! CPU and cut into bands of rows, how much of each pixel it winds round
//! summed line by line on the GPU, then made coverage by its fill rule.
//! Glyphs, icons and paths all go through it.

use drm_fourcc::DrmFourcc;
use meridian_vulkan::{Renderer, Texture, VulkanError};
use skrifa::outline::OutlinePen;

use super::rounded::unit_space;
use crate::{
    geometry::{Physical, Point, Rectangle, Size, Transform},
    gpu::{
        self,
        programs::{covered, covered_even_odd, raster_16, raster_64, raster_256},
    },
    scene::{self, Draw, Drawn, Element, Id, Input, Sampled},
};

const TOLERANCE: f32 = 0.05;
const MAX_STEPS: f32 = 1024.0;
const BAND: i32 = 16;
/// The most lines one draw takes, as the largest raster shader holds.
const MAX_LINES: usize = 256;
/// The largest a scratch is a side.
const TILE: i32 = 1024;

/// Which pixels an outline covers: those it winds round at all, or those
/// it winds round an odd number of times.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Rule {
    NonZero,
    EvenOdd,
}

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
            .clamp(1.0, MAX_STEPS);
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
            .clamp(1.0, MAX_STEPS);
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

pub(crate) struct Pen<F> {
    pub(crate) outline: Outline,
    map: F,
}

impl<F: Fn(f32, f32) -> (f32, f32)> Pen<F> {
    pub(crate) fn new(map: F) -> Self {
        Self {
            outline: Outline::default(),
            map,
        }
    }
}

impl<F: Fn(f32, f32) -> (f32, f32)> OutlinePen for Pen<F> {
    fn move_to(&mut self, x: f32, y: f32) {
        let (x, y) = (self.map)(x, y);
        self.outline.move_to(x, y);
    }

    fn line_to(&mut self, x: f32, y: f32) {
        let (x, y) = (self.map)(x, y);
        self.outline.line_to(x, y);
    }

    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        let (cx0, cy0) = (self.map)(cx0, cy0);
        let (x, y) = (self.map)(x, y);
        self.outline.quad_to(cx0, cy0, x, y);
    }

    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        let (cx0, cy0) = (self.map)(cx0, cy0);
        let (cx1, cy1) = (self.map)(cx1, cy1);
        let (x, y) = (self.map)(x, y);
        self.outline.cubic_to(cx0, cy0, cx1, cy1, x, y);
    }

    fn close(&mut self) {
        self.outline.close();
    }
}

/// A shape to rasterize: its lines, in the pixels of a mask `size` large,
/// and its rule.
#[derive(Debug, Clone, Copy)]
pub struct Shape<'a> {
    pub lines: &'a [[f32; 4]],
    pub size: Size<i32, Physical>,
    pub rule: Rule,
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
    /// Shapes are summed a tile at most at a time, so the scratch stays
    /// small however large they are.
    ///
    /// # Errors
    /// When the GPU refuses a texture or a draw.
    pub fn rasterize(
        &mut self,
        renderer: &mut Renderer,
        target: &Texture,
        shapes: &[(Shape<'_>, Point<i32, Physical>)],
    ) -> Result<(), VulkanError> {
        let tiles: Vec<_> = shapes
            .iter()
            .filter(|(shape, _)| shape.size.w > TILE || shape.size.h > TILE)
            .flat_map(|(shape, at)| tiled(shape, *at))
            .collect();
        let pieces = shapes
            .iter()
            .filter(|(shape, _)| shape.size.w <= TILE && shape.size.h <= TILE)
            .copied()
            .chain(tiles.iter().map(|tile| {
                let shape = Shape {
                    lines: &tile.lines,
                    size: tile.size,
                    rule: tile.rule,
                };
                (shape, tile.at)
            }));
        let mut batch = Vec::new();
        let mut region: Option<Rectangle<i32, Physical>> = None;
        for (shape, at) in pieces {
            let rect = Rectangle::new(at, shape.size);
            let merged = region.map_or(rect, |region| region.merge(rect));
            if merged.size.w > TILE || merged.size.h > TILE {
                self.summed(renderer, target, &batch)?;
                batch.clear();
                region = Some(rect);
            } else {
                region = Some(merged);
            }
            batch.push((shape, at));
        }
        self.summed(renderer, target, &batch)
    }

    fn summed(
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
        let (width, height) = scratch.size();
        let scratch_size = Size::from((width.cast_signed(), height.cast_signed()));
        // Clear the whole batch extent plus a 1-px guard border so bilinear
        // sampling on shape edges never reads NaN or stale winding sums from gaps.
        let clear = Rectangle::from_size(
            (
                region.size.w.saturating_add(1).min(scratch_size.w),
                region.size.h.saturating_add(1).min(scratch_size.h),
            )
                .into(),
        );
        let drawn = Drawn {
            damage: vec![clear],
            draws: summed
                .iter()
                .map(|element| (element, vec![element.geometry]))
                .collect(),
            clear: vec![clear],
            held: Vec::new(),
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
                let shader = match shape.rule {
                    Rule::NonZero => &covered::SHADER,
                    Rule::EvenOdd => &covered_even_odd::SHADER,
                };
                let draw = Draw::effect(shader, &(), Input::Texture(sampled));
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
            held: Vec::new(),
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
        let scratch = gpu::texture_of(
            renderer,
            "raster scratch",
            DrmFourcc::Abgr16161616f,
            (size.w, size.h),
        )?;
        self.scratch = Some(scratch.clone());
        Ok(scratch)
    }
}

type OutputElement = Element<Texture>;

/// The whole pixels `lines` reach into; none for no lines.
pub fn extent(lines: &[[f32; 4]]) -> Option<Rectangle<i32, Physical>> {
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
    let start = Point::from((left.floor() as i32, top.floor() as i32));
    let end = Point::from((right.ceil() as i32, bottom.ceil() as i32));
    Some(Rectangle::from_extremities(start, end))
}

struct Tile {
    lines: Vec<[f32; 4]>,
    size: Size<i32, Physical>,
    rule: Rule,
    at: Point<i32, Physical>,
}

fn tiled(shape: &Shape<'_>, at: Point<i32, Physical>) -> Vec<Tile> {
    let mut tiles = Vec::new();
    for top in (0..shape.size.h).step_by(TILE as usize) {
        for left in (0..shape.size.w).step_by(TILE as usize) {
            let size = Size::from((TILE.min(shape.size.w - left), TILE.min(shape.size.h - top)));
            let (x, y) = (left as f32, top as f32);
            let lines = shape
                .lines
                .iter()
                .filter(|line| {
                    line[1].min(line[3]) < y + size.h as f32
                        && line[1].max(line[3]) > y
                        && line[0].min(line[2]) < x + size.w as f32
                })
                .map(|line| [line[0] - x, line[1] - y, line[2] - x, line[3] - y])
                .collect();
            tiles.push(Tile {
                lines,
                size,
                rule: shape.rule,
                at: (at.x + left, at.y + top).into(),
            });
        }
    }
    tiles
}

fn bands(shape: &Shape<'_>, at: Point<i32, Physical>) -> Vec<OutputElement> {
    let mut drawn = Vec::new();
    let (width, height) = (shape.size.w, shape.size.h);
    for top in (0..height).step_by(BAND as usize) {
        let bottom = (top + BAND).min(height);
        let crossing: Vec<[f32; 4]> = shape
            .lines
            .iter()
            // One wholly right of the mask adds nothing to it.
            .filter(|line| {
                line[1].min(line[3]) < bottom as f32
                    && line[1].max(line[3]) > top as f32
                    && line[0].min(line[2]) < width as f32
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
        for chunk in crossing.chunks(MAX_LINES) {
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
    use crate::gpu::testing::Gpu;

    fn rasterized(outline: Outline, size: (i32, i32), rule: Rule) -> Vec<u8> {
        let mut gpu = Gpu::any().expect("a GPU");
        let target = gpu::texture_of(
            &mut gpu.renderer,
            "test",
            DrmFourcc::R8,
            (size.0 + 10, size.1 + 10),
        )
        .expect("a texture");
        let lines = outline.lines();
        let shape = Shape {
            lines: &lines,
            size: Size::from(size),
            rule,
        };
        Rasterizer::default()
            .rasterize(&mut gpu.renderer, &target, &[(shape, Point::from((3, 5)))])
            .expect("rasterized");
        let image = crate::gpu::testing::read(
            &mut gpu.renderer,
            &target,
            Rectangle::new((3, 5).into(), size.into()),
        )
        .expect("read back");
        image
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .map(|pixel| pixel[0])
            .collect()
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
        let covered = rasterized(outline, (20, 10), Rule::NonZero);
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
    fn a_shape_larger_than_a_tile_is_rasterized_a_tile_at_a_time() {
        let mut outline = Outline::default();
        let (c, r) = (1150.0, 1100.0);
        let k = 0.552_284_8 * r;
        outline.move_to(c + r, c);
        outline.cubic_to(c + r, c + k, c + k, c + r, c, c + r);
        outline.cubic_to(c - k, c + r, c - r, c + k, c - r, c);
        outline.cubic_to(c - r, c - k, c - k, c - r, c, c - r);
        outline.cubic_to(c + k, c - r, c + r, c - k, c + r, c);
        let covered = rasterized(outline, (2300, 2300), Rule::NonZero);
        let at = |x: usize, y: usize| covered[y * 2300 + x];
        // Either side of where tiles meet, across and down.
        assert_eq!(
            [
                at(1023, 1150),
                at(1024, 1150),
                at(1150, 1023),
                at(1150, 1024)
            ],
            [255; 4]
        );
        assert_eq!([at(2100, 1023), at(2100, 1024)], [255; 2]);
        let area: f64 = covered.iter().map(|&value| f64::from(value) / 255.0).sum();
        let expected = std::f64::consts::PI * 1100.0 * 1100.0;
        assert!(
            (area - expected).abs() < expected * 0.001,
            "{area} against {expected}"
        );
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
        let covered = rasterized(outline, (80, 80), Rule::NonZero);
        let area: f64 = covered.iter().map(|&value| f64::from(value) / 255.0).sum();
        let expected = std::f64::consts::PI * 900.0;
        assert!(
            (area - expected).abs() < expected * 0.002,
            "{area} against {expected}"
        );
    }

    #[test]
    fn overlapping_contours_cover_by_their_rule() {
        let overlapping = || {
            let mut outline = Outline::default();
            rectangle(&mut outline, 0.0, 0.0, 20.0, 20.0);
            rectangle(&mut outline, 10.0, 10.0, 20.0, 20.0);
            outline
        };
        let nonzero = rasterized(overlapping(), (40, 40), Rule::NonZero);
        let even_odd = rasterized(overlapping(), (40, 40), Rule::EvenOdd);
        let at = |covered: &[u8], x: usize, y: usize| covered[y * 40 + x];
        assert_eq!(at(&nonzero, 15, 15), 255);
        assert_eq!(at(&nonzero, 5, 25), 0);
        assert_eq!(at(&even_odd, 15, 15), 0);
        assert_eq!(at(&even_odd, 5, 5), 255);
        assert_eq!(at(&even_odd, 25, 25), 255);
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
        let covered = rasterized(outline, (600, 10), Rule::NonZero);
        let at = |x: usize, y: usize| covered[y * 600 + x];
        for x in [3, 299, 597] {
            assert!(at(x, 4).abs_diff(128) <= 1, "{x}: {}", at(x, 4));
        }
        assert_eq!(at(300, 9), 0);
    }

    #[test]
    fn gaps_in_scratch_do_not_bleed_into_batched_shapes() {
        let mut gpu = crate::gpu::testing::Gpu::any().expect("a GPU");
        let target = crate::gpu::texture_of(
            &mut gpu.renderer,
            "raster target",
            DrmFourcc::R8,
            (128, 128),
        )
        .expect("target");
        let mut raster = Rasterizer::default();
        // Non-power-of-two height mirrors a shelf batch whose texture
        // coordinates can sample an adjacent gap texel on boundary rows.
        let scratch = raster
            .scratch(&mut gpu.renderer, Size::from((80, 63)))
            .expect("scratch");
        let (sw, sh) = scratch.size();
        for poison in [[f32::NAN; 4], [60_000.0, 0.0, 0.0, 0.0]] {
            let mut frame = gpu.renderer.frame(&scratch, (sw, sh)).expect("frame");
            let proj = [[2.0 / sw as f32, 0.0], [0.0, 2.0 / sh as f32], [-1.0, -1.0]];
            frame.solid(proj, &[[0.0, 0.0, sw as f32, sh as f32]], poison, false);
            frame.finish().expect("poisoned scratch");

            let mut upper = Outline::default();
            rectangle(&mut upper, 2.0, 2.0, 12.0, 12.0);
            let upper_lines = upper.lines();
            let mut lower = Outline::default();
            rectangle(&mut lower, 2.0, 2.0, 16.0, 20.0);
            let lower_lines = lower.lines();
            let shapes = [
                (
                    Shape {
                        lines: &upper_lines,
                        size: Size::from((16, 16)),
                        rule: Rule::NonZero,
                    },
                    Point::from((0, 0)),
                ),
                (
                    Shape {
                        lines: &lower_lines,
                        size: Size::from((20, 24)),
                        rule: Rule::NonZero,
                    },
                    Point::from((0, 25)),
                ),
                (
                    Shape {
                        lines: &lower_lines,
                        size: Size::from((20, 24)),
                        rule: Rule::NonZero,
                    },
                    Point::from((25, 25)),
                ),
            ];
            raster
                .rasterize(&mut gpu.renderer, &target, &shapes)
                .expect("rasterized");

            for origin in [(0, 25), (25, 25)] {
                let image = crate::gpu::testing::read(
                    &mut gpu.renderer,
                    &target,
                    Rectangle::new(origin.into(), (20, 24).into()),
                )
                .expect("read back");
                let pixels: Vec<u8> = image
                    .pixels
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|pixel| pixel[0])
                    .collect();
                for x in 0..20usize {
                    assert_eq!(
                        pixels[x], 0,
                        "poison={poison:?} origin={origin:?} top padding x={x}"
                    );
                    assert_eq!(
                        pixels[23 * 20 + x],
                        0,
                        "poison={poison:?} origin={origin:?} bottom padding x={x}"
                    );
                }
                for y in 0..24usize {
                    assert_eq!(
                        pixels[y * 20],
                        0,
                        "poison={poison:?} origin={origin:?} left padding y={y}"
                    );
                    assert_eq!(
                        pixels[y * 20 + 19],
                        0,
                        "poison={poison:?} origin={origin:?} right padding y={y}"
                    );
                }
            }
        }
    }
}
