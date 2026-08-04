//! Drop shadows of server-side frames: the frame's outline blurred, baked
//! once for each look and cut into the corners and one pixel wide edges that
//! every window stretches to its own size. Nothing is drawn under the window,
//! so a translucent one shows no dark slab.

use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            ImportMem, Renderer,
            element::{Id, Kind, texture::TextureRenderElement},
            gles::{GlesError, GlesRenderer, GlesTexture},
        },
    },
    utils::{Buffer, Logical, Point, Rectangle, Scale, Transform},
};

use crate::window::CORNER_RADIUS;

struct Layer {
    spread: f64,
    deviation: f64,
    alpha: f64,
}

struct Look {
    layers: [Layer; 2],
    outline: f64,
}

// libadwaita's own window shadows, measured and fitted, so that frames drawn
// here and by clients look alike side by side.
const ACTIVE: Look = Look {
    layers: [
        Layer {
            spread: 2.0,
            deviation: 2.2,
            alpha: 0.094,
        },
        Layer {
            spread: 7.0,
            deviation: 5.6,
            alpha: 0.12,
        },
    ],
    outline: 0.05,
};
const INACTIVE: Look = Look {
    layers: [
        Layer {
            spread: 7.6,
            deviation: 3.2,
            alpha: 0.039,
        },
        Layer {
            spread: -4.7,
            deviation: 6.6,
            alpha: 0.129,
        },
    ],
    outline: 0.048,
};

fn coverage(x: f64, y: f64, size: f64, radius: f64) -> f64 {
    const SAMPLES: u32 = 4;
    let inside = |px: f64, py: f64| {
        let dx = (radius - px).max(px - (size - radius)).max(0.0);
        let dy = (radius - py).max(py - (size - radius)).max(0.0);
        dx * dx + dy * dy <= radius * radius
            && (0.0..=size).contains(&px)
            && (0.0..=size).contains(&py)
    };
    let step = |i: u32| (f64::from(i) + 0.5) / f64::from(SAMPLES);
    let hits = (0..SAMPLES)
        .flat_map(|i| (0..SAMPLES).map(move |j| (i, j)))
        .filter(|&(i, j)| inside(x + step(i), y + step(j)))
        .count();
    hits as f64 / f64::from(SAMPLES * SAMPLES)
}

fn reach(layer: &Layer) -> i32 {
    (3.0 * layer.deviation).ceil() as i32
}

fn kernel(deviation: f64, reach: i32) -> Vec<f64> {
    let cumulative = |x: f64| 0.5 * erfc(-x / (deviation * std::f64::consts::SQRT_2));
    (-reach..=reach)
        .map(|k| cumulative(f64::from(k) + 0.5) - cumulative(f64::from(k) - 0.5))
        .collect()
}

fn erfc(x: f64) -> f64 {
    let z = x.abs();
    let t = 1.0 / (1.0 + 0.5 * z);
    let polynomial = [
        -1.265_512_23,
        1.000_023_68,
        0.374_091_96,
        0.096_784_18,
        -0.186_288_06,
        0.278_868_07,
        -1.135_203_98,
        1.488_515_87,
        -0.822_152_23,
        0.170_872_77,
    ]
    .iter()
    .rev()
    .fold(0.0, |sum, coefficient| sum * t + coefficient);
    let value = t * (-z * z + polynomial).exp();
    if x >= 0.0 { value } else { 2.0 - value }
}

/// A shadow image, square, as alpha over black.
#[derive(Debug, Clone, PartialEq)]
pub struct Baked {
    pub size: i32,
    /// How far the shadow reaches past the frame.
    pub margin: i32,
    /// How far in from each frame corner the shadow still bends with it.
    pub corner: i32,
    /// Row by row.
    pub alpha: Vec<u8>,
}

impl Baked {
    fn bake(look: &Look) -> Self {
        let radius = f64::from(CORNER_RADIUS);
        let reach_all = look.layers.iter().map(reach).max().unwrap_or(0);
        let margin = look
            .layers
            .iter()
            .map(|layer| layer.spread.ceil() as i32 + reach(layer))
            .fold(1, i32::max);
        let corner = CORNER_RADIUS + reach_all;
        // Both corners and one pixel between them, where the edges are the
        // same all along.
        let frame = 2 * corner + 1;
        let size = frame + 2 * margin;
        let length = (size * size) as usize;
        let index = |x: i32, y: i32| (y * size + x) as usize;
        let blur = |from: &[f64], weights: &[f64], reach: i32, step: (i32, i32)| {
            let mut to = vec![0.0; length];
            for y in 0..size {
                for x in 0..size {
                    to[index(x, y)] = (-reach..=reach)
                        .map(|k| (x + k * step.0, y + k * step.1, k))
                        .filter(|&(sx, sy, _)| (0..size).contains(&sx) && (0..size).contains(&sy))
                        .map(|(sx, sy, k)| from[index(sx, sy)] * weights[(k + reach) as usize])
                        .sum();
                }
            }
            to
        };

        // What each pixel lets through of what is under it.
        let mut kept = vec![1.0; length];
        for layer in &look.layers {
            let mut shape = vec![0.0; length];
            for y in 0..size {
                for x in 0..size {
                    shape[index(x, y)] = coverage(
                        f64::from(x - margin) + layer.spread,
                        f64::from(y - margin) + layer.spread,
                        f64::from(frame) + 2.0 * layer.spread,
                        (radius + layer.spread).max(0.0),
                    );
                }
            }
            let reach = reach(layer);
            let weights = kernel(layer.deviation, reach);
            let blurred = blur(
                &blur(&shape, &weights, reach, (1, 0)),
                &weights,
                reach,
                (0, 1),
            );
            for (kept, blurred) in kept.iter_mut().zip(blurred) {
                *kept *= 1.0 - layer.alpha * blurred;
            }
        }

        let mut alpha = Vec::with_capacity(length);
        for y in 0..size {
            for x in 0..size {
                let (fx, fy) = (f64::from(x - margin), f64::from(y - margin));
                let window = coverage(fx, fy, f64::from(frame), radius);
                let line =
                    coverage(fx + 1.0, fy + 1.0, f64::from(frame + 2), radius + 1.0) - window;
                let shadow = 1.0 - kept[index(x, y)] * (1.0 - look.outline * line);
                alpha.push(((shadow * (1.0 - window)).clamp(0.0, 1.0) * 255.0).round() as u8);
            }
        }
        Self {
            size,
            margin,
            corner,
            alpha,
        }
    }

    fn pixels(&self) -> Vec<u8> {
        self.alpha
            .iter()
            .flat_map(|&alpha| [0, 0, 0, alpha])
            .collect()
    }

    /// Where each of the eight pieces is taken from and drawn to, around a
    /// frame of this size at the origin. Pieces with nothing to draw are left
    /// out.
    pub fn slices(&self, width: i32, height: i32) -> Vec<Slice> {
        let (margin, corner) = (self.margin, self.corner);
        let far = self.size - margin - corner;
        // A frame too small for two corners gets each cut at its middle.
        let left = corner.min(width / 2);
        let right = corner.min(width - left);
        let top = corner.min(height / 2);
        let bottom = corner.min(height - top);
        [
            (
                rect(0, 0, margin + left, margin + top),
                rect(-margin, -margin, margin + left, margin + top),
            ),
            (
                rect(far + corner - right, 0, right + margin, margin + top),
                rect(width - right, -margin, right + margin, margin + top),
            ),
            (
                rect(0, far + corner - bottom, margin + left, bottom + margin),
                rect(-margin, height - bottom, margin + left, bottom + margin),
            ),
            (
                rect(
                    far + corner - right,
                    far + corner - bottom,
                    right + margin,
                    bottom + margin,
                ),
                rect(
                    width - right,
                    height - bottom,
                    right + margin,
                    bottom + margin,
                ),
            ),
            (
                rect(margin + corner, 0, 1, margin),
                rect(left, -margin, width - left - right, margin),
            ),
            (
                rect(margin + corner, far + corner, 1, margin),
                rect(left, height, width - left - right, margin),
            ),
            (
                rect(0, margin + corner, margin, 1),
                rect(-margin, top, margin, height - top - bottom),
            ),
            (
                rect(far + corner, margin + corner, margin, 1),
                rect(width, top, margin, height - top - bottom),
            ),
        ]
        .into_iter()
        .filter(|(_, dest)| dest.size.w > 0 && dest.size.h > 0)
        .map(|(source, dest)| Slice { source, dest })
        .collect()
    }
}

fn rect<Kind>(x: i32, y: i32, w: i32, h: i32) -> Rectangle<i32, Kind> {
    Rectangle::new((x, y).into(), (w, h).into())
}

/// A piece of the shadow image, and where it goes relative to the frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Slice {
    pub source: Rectangle<i32, Buffer>,
    pub dest: Rectangle<i32, Logical>,
}

/// The shadows of focused and other windows, on the GPU.
#[derive(Debug)]
pub struct Shadows {
    active: (Baked, GlesTexture),
    inactive: (Baked, GlesTexture),
}

/// The ids a window's shadow is drawn with, one for each piece, kept from
/// frame to frame so that only what changes is drawn again.
pub type SliceIds = [Id; 8];

impl Shadows {
    /// # Errors
    /// When the renderer cannot take the images.
    pub fn new(renderer: &mut GlesRenderer) -> Result<Self, GlesError> {
        let mut upload = |look: &Look| {
            let baked = Baked::bake(look);
            let texture = renderer.import_memory(
                &baked.pixels(),
                Fourcc::Argb8888,
                (baked.size, baked.size).into(),
                false,
            )?;
            Ok::<_, GlesError>((baked, texture))
        };
        Ok(Self {
            active: upload(&ACTIVE)?,
            inactive: upload(&INACTIVE)?,
        })
    }

    /// How far past a frame its shadow can reach.
    pub fn margin(&self) -> i32 {
        self.active.0.margin.max(self.inactive.0.margin)
    }

    /// The pieces of a shadow around a frame, as a picture of it scaled by
    /// `scale` from its top left: the frame's own size is `frame.size /
    /// scale`.
    #[allow(clippy::too_many_arguments)]
    pub fn elements(
        &self,
        renderer: &GlesRenderer,
        ids: &SliceIds,
        active: bool,
        frame: Rectangle<f64, Logical>,
        scale: f64,
        output: (Point<i32, Logical>, Scale<f64>),
        alpha: f32,
    ) -> Vec<TextureRenderElement<GlesTexture>> {
        let (baked, texture) = if active { &self.active } else { &self.inactive };
        let (origin, output_scale) = output;
        let size = (frame.size.to_f64().downscale(scale)).to_i32_round();
        baked
            .slices(size.w, size.h)
            .into_iter()
            .zip(ids)
            .map(|(slice, id)| {
                // Places edges directly instead of scaling sizes, so adjacent pieces
                // that meet still do.
                let edge = |at: i32, from: f64| (from + f64::from(at) * scale).round() as i32;
                let dest = slice.dest;
                let (left, top) = (edge(dest.loc.x, frame.loc.x), edge(dest.loc.y, frame.loc.y));
                let right = edge(dest.loc.x + dest.size.w, frame.loc.x);
                let bottom = edge(dest.loc.y + dest.size.h, frame.loc.y);
                let location = Point::<i32, Logical>::from((left, top)) - origin;
                TextureRenderElement::from_static_texture(
                    id.clone(),
                    renderer.context_id(),
                    location.to_f64().to_physical(output_scale),
                    texture.clone(),
                    1,
                    Transform::Normal,
                    Some(alpha),
                    Some(Rectangle::new(
                        (f64::from(slice.source.loc.x), f64::from(slice.source.loc.y)).into(),
                        (
                            f64::from(slice.source.size.w),
                            f64::from(slice.source.size.h),
                        )
                            .into(),
                    )),
                    Some((right - left, bottom - top).into()),
                    None,
                    Kind::Unspecified,
                )
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(baked: &Baked, x: i32, y: i32) -> u8 {
        baked.alpha[(y * baked.size + x) as usize]
    }

    #[test]
    fn erfc_matches_known_values() {
        assert!((erfc(0.0) - 1.0).abs() < 1e-6);
        assert!((erfc(1.0) - 0.157_299_2).abs() < 1e-6);
        assert!((erfc(-1.0) - 1.842_700_8).abs() < 1e-6);
    }

    #[test]
    fn the_shadow_is_clear_under_the_frame_and_fades_outwards() {
        let baked = Baked::bake(&ACTIVE);
        let middle = baked.size / 2;
        assert_eq!(at(&baked, middle, middle), 0);
        let below = baked.size - baked.margin;
        let darkness: Vec<u8> = (0..baked.margin)
            .map(|down| at(&baked, middle, below + down))
            .collect();
        assert!(darkness[0] > 0, "{darkness:?}");
        assert!(
            darkness.windows(2).all(|pair| pair[0] >= pair[1]),
            "{darkness:?}"
        );
        assert!(*darkness.last().unwrap() <= 1, "{darkness:?}");
    }

    #[test]
    fn a_focused_window_casts_the_deeper_shadow() {
        let active = Baked::bake(&ACTIVE);
        let inactive = Baked::bake(&INACTIVE);
        let just_below = |baked: &Baked| at(baked, baked.size / 2, baked.size - baked.margin + 2);
        assert!(just_below(&active) > just_below(&inactive));
    }

    #[test]
    fn slices_cover_everything_around_the_frame_once() {
        let baked = Baked::bake(&ACTIVE);
        let (width, height) = (300, 200);
        let slices = baked.slices(width, height);
        assert_eq!(slices.len(), 8);
        let margin = baked.margin;
        for y in -margin..height + margin {
            for x in -margin..width + margin {
                let inside = (0..width).contains(&x) && (0..height).contains(&y);
                let covering = slices
                    .iter()
                    .filter(|slice| slice.dest.contains((x, y)))
                    .count();
                assert!(covering <= 1, "({x}, {y}) is covered {covering} times");
                assert!(inside || covering == 1, "({x}, {y}) is not covered");
            }
        }
        for slice in &slices {
            assert!(slice.source.loc.x >= 0 && slice.source.loc.y >= 0);
            assert!(slice.source.loc.x + slice.source.size.w <= baked.size);
            assert!(slice.source.loc.y + slice.source.size.h <= baked.size);
        }
    }

    #[test]
    fn a_frame_narrower_than_two_corners_has_no_edges_across() {
        let baked = Baked::bake(&ACTIVE);
        let slices = baked.slices(20, 200);
        assert_eq!(slices.len(), 6);
    }
}
