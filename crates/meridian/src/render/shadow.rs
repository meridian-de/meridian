//! Drop shadows of server-side frames and of the cards Meridian draws
//! itself: the outline blurred, baked on the GPU once for each look and each
//! scale outputs are at, and cut into the corners and one pixel wide edges
//! that every frame stretches to its own size. Nothing is drawn under the
//! frame, so a translucent one shows no dark slab.

use std::cell::RefCell;

use foldhash::HashMap;

use meridian_kms::drm::buffer::DrmFourcc;
use meridian_style::{ShadowLayer, WindowShadow};
use meridian_vulkan::{Renderer, Texture, VulkanError};

use super::OutputElement;
use crate::{
    geometry::{Buffer, Logical, Point, Rectangle, Scale, Transform},
    renderer::{
        self,
        programs::{shadow, shadow_blur, shadow_shape},
    },
    scene::{self, Draw, Element, Id, Sampled},
    window::CORNER_RADIUS,
};

/// The largest scale a shadow is baked at, which the blur's reach in the
/// shader is sized for: the widest look's three deviations at this scale.
const MAX_BAKED_SCALE: i32 = 3;

struct Layer {
    spread: f64,
    deviation: f64,
    alpha: f64,
}

struct Look {
    layers: [Layer; 2],
    outline: f64,
    radius: i32,
    drop: f64,
    tucked: f64,
}

const fn window(shadow: WindowShadow) -> Look {
    const fn layer(layer: ShadowLayer) -> Layer {
        Layer {
            spread: layer.spread as f64,
            deviation: layer.deviation as f64,
            alpha: layer.alpha as f64,
        }
    }
    Look {
        layers: [layer(shadow.layers[0]), layer(shadow.layers[1])],
        outline: shadow.outline as f64,
        radius: CORNER_RADIUS,
        drop: 0.0,
        tucked: 1.0,
    }
}

const ACTIVE: Look = window(WindowShadow::ACTIVE);
const INACTIVE: Look = window(WindowShadow::INACTIVE);

impl Look {
    /// A card's: 0 4px 16px black at 0.2.
    const fn card(radius: i32) -> Self {
        // One layer; the second lets nothing through.
        Self {
            layers: [
                Layer {
                    spread: 0.0,
                    deviation: 8.0,
                    alpha: 0.2,
                },
                Layer {
                    spread: 0.0,
                    deviation: 8.0,
                    alpha: 0.0,
                },
            ],
            outline: 0.0,
            radius,
            drop: 4.0,
            tucked: 0.0,
        }
    }
}

/// Whose shadow it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Cast {
    /// A window's, the focused one's or another's, rounded by this much.
    Window { active: bool, radius: i32 },
    /// A card's rounded by this much.
    Card { radius: i32 },
}

impl Cast {
    fn look(self) -> Look {
        match self {
            Self::Window {
                active: true,
                radius,
            } => Look { radius, ..ACTIVE },
            Self::Window {
                active: false,
                radius,
            } => Look { radius, ..INACTIVE },
            Self::Card { radius } => Look::card(radius),
        }
    }
}

fn reach(layer: &Layer) -> i32 {
    (3.0 * layer.deviation).ceil() as i32
}

fn baked_scale(scale: f64) -> i32 {
    (scale.ceil() as i32).clamp(1, MAX_BAKED_SCALE)
}

/// How a shadow image, square, is laid out, in logical pixels: it is baked
/// at a whole number of pixels to each.
#[derive(Debug, Clone, PartialEq)]
pub struct Baked {
    pub size: i32,
    /// How far the shadow reaches past the frame.
    pub margin: i32,
    /// How far in from each frame corner the shadow still bends with it.
    pub corner: i32,
}

impl Baked {
    fn measure(look: &Look) -> Self {
        let reach_all = look.layers.iter().map(reach).max().unwrap_or(0);
        let drop = look.drop.ceil() as i32;
        let margin = look
            .layers
            .iter()
            .map(|layer| layer.spread.ceil() as i32 + reach(layer) + drop)
            .fold(1, i32::max);
        let bend = (f64::from(look.radius) * f64::from(meridian_style::CONTINUOUS)).ceil() as i32;
        let corner = bend + reach_all + drop;
        // Both corners and one pixel between them, where the edges are the
        // same all along.
        let size = 2 * corner + 1 + 2 * margin;
        Self {
            size,
            margin,
            corner,
        }
    }

    fn frame(&self) -> i32 {
        self.size - 2 * self.margin
    }

    fn bake(
        &self,
        renderer: &mut Renderer,
        look: &Look,
        scale: i32,
    ) -> Result<Texture, VulkanError> {
        let side = self.size * scale;
        let scale = f64::from(scale);
        let layer = |layer: &Layer| {
            [
                (layer.spread * scale) as f32,
                (layer.deviation * scale) as f32,
                layer.alpha as f32,
            ]
        };
        let (first, second) = (layer(&look.layers[0]), layer(&look.layers[1]));
        let placed = shadow_shape::Params {
            image: side as f32,
            margin: (f64::from(self.margin) * scale) as f32,
            frame: (f64::from(self.frame()) * scale) as f32,
            radius: (f64::from(look.radius) * scale) as f32,
            first,
            second,
            drop: (look.drop * scale) as f32,
        };
        // Half floats hold each layer's shape and blur, for what is left of
        // them to be no coarser than the byte the shadow ends as.
        let shape = renderer::texture_of(
            renderer,
            "shadow bake",
            DrmFourcc::Abgr16161616f,
            (side, side),
        )?;
        let across = renderer::texture_of(
            renderer,
            "shadow bake",
            DrmFourcc::Abgr16161616f,
            (side, side),
        )?;
        let baked = renderer::texture(renderer, "shadow", (side, side))?;
        let (weights, reach) = weights([first[1], second[1]]);
        scene::pass(renderer, &shadow_shape::SHADER, &placed, None, &shape)?;
        scene::pass(
            renderer,
            &shadow_blur::SHADER,
            &shadow_blur::Params {
                image: side as f32,
                axis: [1.0, 0.0],
                weights,
                reach,
            },
            Some(&shape),
            &across,
        )?;
        let composed = shadow::Params {
            image: placed.image,
            margin: placed.margin,
            frame: placed.frame,
            radius: placed.radius,
            first,
            second,
            outline: look.outline as f32,
            tucked: (look.tucked * scale) as f32,
            weights,
            reach,
        };
        scene::pass(renderer, &shadow::SHADER, &composed, Some(&across), &baked)?;
        Ok(baked)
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

/// Each pixel's share of the Gaussian of each of two `deviations`, by how
/// many pixels it is from the one blurred, as the bake's blurs take them:
/// what of it lies between the pixel's edges, and none past three
/// deviations. Two distances to each four, the even one first; and how far
/// the wider reaches. Identical across pixels, so precomputed once here.
fn weights<const N: usize>(deviations: [f32; 2]) -> ([[f32; 4]; N], f32) {
    let most = 2 * N - 1;
    let reaches = deviations.map(|deviation| (3.0 * deviation).ceil().min(most as f32) as usize);
    let share = |layer: usize, away: usize| {
        if away > reaches[layer] {
            return 0.0;
        }
        let across = f64::from(deviations[layer]) * std::f64::consts::SQRT_2;
        let away = away as f64;
        (0.5 * (erfc(-(away + 0.5) / across) - erfc(-(away - 0.5) / across))) as f32
    };
    let mut weights = [[0.0; 4]; N];
    for (pair, four) in weights.iter_mut().enumerate() {
        let (even, odd) = (2 * pair, 2 * pair + 1);
        *four = [share(0, even), share(1, even), share(0, odd), share(1, odd)];
    }
    (weights, reaches[0].max(reaches[1]) as f32)
}

fn erfc(x: f64) -> f64 {
    let z = x.abs();
    let t = 1.0 / (1.0 + 0.5 * z);
    let polynomial = -1.265_512_23
        + t * (1.000_023_68
            + t * (0.374_091_96
                + t * (0.096_784_18
                    + t * (-0.186_288_06
                        + t * (0.278_868_07
                            + t * (-1.135_203_98
                                + t * (1.488_515_87 + t * (-0.822_152_23 + t * 0.170_872_77))))))));
    let value = t * (-z * z + polynomial).exp();
    if x >= 0.0 { value } else { 2.0 - value }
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

/// The shadows of windows and cards, on the GPU.
#[derive(Debug, Default)]
pub struct Shadows {
    textures: RefCell<HashMap<(Cast, i32, bool), Texture>>,
}

/// The ids a shadow is drawn with, one for each piece, kept from frame to
/// frame so that only what changes is drawn again.
pub type SliceIds = [Id; 8];

impl Shadows {
    /// How far past a window's frame its shadow can reach.
    pub fn margin() -> i32 {
        Baked::measure(&ACTIVE)
            .margin
            .max(Baked::measure(&INACTIVE).margin)
    }

    fn texture(&self, renderer: &mut Renderer, cast: Cast, scale: i32) -> Option<Texture> {
        if renderer.device_lost() {
            return None;
        }
        let mut textures = self.textures.borrow_mut();
        let key = (cast, scale, renderer.simple_corners);
        if let Some(texture) = textures.get(&key)
            && texture.on(renderer.device())
        {
            return Some(texture.clone());
        }
        let look = cast.look();
        match Baked::measure(&look).bake(renderer, &look, scale) {
            Ok(texture) => {
                textures.insert(key, texture.clone());
                Some(texture)
            }
            Err(error) => {
                if !error.is_device_lost() {
                    tracing::warn!("cannot bake a shadow at scale {scale}: {error}");
                }
                None
            }
        }
    }

    /// The pieces of a shadow around a frame, as a picture of it scaled by
    /// `scale` from its top left: the frame's own size is `frame.size /
    /// scale`.
    #[expect(
        clippy::too_many_arguments,
        reason = "the frame, its look and where the shadow lands"
    )]
    pub fn elements(
        &self,
        renderer: &mut Renderer,
        ids: &SliceIds,
        cast: Cast,
        frame: Rectangle<f64, Logical>,
        scale: f64,
        output: (Point<i32, Logical>, Scale<f64>),
        alpha: f32,
    ) -> Vec<OutputElement> {
        let (origin, output_scale) = output;
        let bake = baked_scale(output_scale.x.max(output_scale.y));
        let Some(texture) = self.texture(renderer, cast, bake) else {
            return Vec::new();
        };
        let baked = Baked::measure(&cast.look());
        let size = (frame.size.to_f64().downscale(scale)).to_i32_round();
        let physical = |point: Point<i32, Logical>| {
            (point - origin)
                .to_f64()
                .to_physical(output_scale)
                .to_i32_round()
        };
        baked
            .slices(size.w, size.h)
            .into_iter()
            .zip(ids)
            .map(|(slice, id)| {
                // Places edges directly instead of scaling sizes, so adjacent pieces
                // that meet still do; those along the frame's own edges are
                // taken in under it, so that no line of what is behind shows
                // between a window drawn scaled and its shadow.
                let edge = |at: i32, from: f64, far: i32| {
                    let placed = from + f64::from(at) * scale;
                    (if at == 0 {
                        placed.ceil()
                    } else if at == far {
                        placed.floor()
                    } else {
                        placed.round()
                    }) as i32
                };
                let dest = slice.dest;
                let left = edge(dest.loc.x, frame.loc.x, size.w);
                let top = edge(dest.loc.y, frame.loc.y, size.h);
                let right = edge(dest.loc.x + dest.size.w, frame.loc.x, size.w);
                let bottom = edge(dest.loc.y + dest.size.h, frame.loc.y, size.h);
                let start = physical(Point::from((left, top)));
                let end = physical(Point::from((right, bottom)));
                let source = slice.source.to_f64().upscale(f64::from(bake));
                let mut element = Element::new(
                    *id,
                    Rectangle::new(start, (end - start).to_size()),
                    Draw::Texture(Sampled {
                        image: texture.clone(),
                        src: source,
                        transform: Transform::Normal,
                        content: None,
                    }),
                );
                element.alpha = alpha;
                element
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{backend::gpu::Gpu, renderer::programs::MAX_REACH};

    const FOCUSED: Cast = Cast::Window {
        active: true,
        radius: CORNER_RADIUS,
    };
    const UNFOCUSED: Cast = Cast::Window {
        active: false,
        radius: CORNER_RADIUS,
    };
    const CARD: Cast = Cast::Card { radius: 28 };

    fn baked(cast: Cast, scale: i32) -> (Baked, i32, Vec<u8>) {
        let mut gpu = Gpu::any().expect("a GPU");
        let texture = Shadows::default()
            .texture(&mut gpu.renderer, cast, scale)
            .expect("the shadow bakes");
        let baked = Baked::measure(&cast.look());
        let side = baked.size * scale;
        let image = renderer::read(
            &mut gpu.renderer,
            &texture,
            Rectangle::from_size((side, side).into()),
        )
        .expect("the shadow reads back");
        let alpha = image
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .map(|pixel| pixel[3])
            .collect();
        (baked, side, alpha)
    }

    fn at((_, side, alpha): &(Baked, i32, Vec<u8>), x: i32, y: i32) -> u8 {
        alpha[(y * side + x) as usize]
    }

    #[test]
    fn the_shadow_is_clear_under_the_frame_and_fades_outwards() {
        for scale in 1..=MAX_BAKED_SCALE {
            let shadow = baked(FOCUSED, scale);
            let (side, margin) = (shadow.1, shadow.0.margin * scale);
            let middle = side / 2;
            assert_eq!(at(&shadow, middle, middle), 0);
            let below = side - margin;
            let darkness: Vec<u8> = (0..margin)
                .map(|down| at(&shadow, middle, below + down))
                .collect();
            assert!(darkness[0] > 0, "{darkness:?}");
            assert!(
                darkness.windows(2).all(|pair| pair[0] >= pair[1]),
                "at {scale}: {darkness:?}"
            );
            assert!(*darkness.last().unwrap() <= 1, "at {scale}: {darkness:?}");
        }
    }

    #[test]
    fn a_focused_window_casts_the_deeper_shadow() {
        let just_below = |shadow: &(Baked, i32, Vec<u8>)| {
            at(shadow, shadow.1 / 2, shadow.1 - shadow.0.margin + 2)
        };
        assert!(just_below(&baked(FOCUSED, 1)) > just_below(&baked(UNFOCUSED, 1)));
    }

    #[test]
    fn a_card_casts_its_shadow_down_and_none_on_itself() {
        let shadow = baked(CARD, 1);
        let (side, margin) = (shadow.1, shadow.0.margin);
        let middle = side / 2;
        assert_eq!(at(&shadow, middle, middle), 0);
        // Just inside its edges, where a window's reaches in under them.
        assert_eq!(at(&shadow, middle, margin + 1), 0);
        assert_eq!(at(&shadow, margin + 1, middle), 0);
        let above = at(&shadow, middle, margin - 6);
        let below = at(&shadow, middle, side - margin + 5);
        assert!(below > above + 10, "below {below}, above {above}");
    }

    #[test]
    fn a_cards_shadow_below_it_is_its_shape_blurred_by_a_gaussian() {
        for scale in 1..=MAX_BAKED_SCALE {
            let shadow = baked(CARD, scale);
            let (side, margin) = (shadow.1, shadow.0.margin * scale);
            let look = CARD.look();
            let layer = &look.layers[0];
            let deviation = layer.deviation * f64::from(scale);
            let reach = (3.0 * deviation).ceil() + 0.5;
            let below = |z: f64| 0.5 * erfc(-z / (deviation * std::f64::consts::SQRT_2));
            // Its middle column is farther in from the sides than the blur
            // reaches, and so is its top from the rows under it.
            let across = below(reach) - below(-reach);
            let bottom = f64::from(side - margin) + look.drop * f64::from(scale);
            for y in side - margin..side {
                let centre = f64::from(y) + 0.5;
                let down = below((bottom - centre).max(-reach)) - below(-reach);
                let expected = (255.0 * layer.alpha * across * down).round() as i32;
                let seen = i32::from(at(&shadow, side / 2, y));
                assert!(
                    (seen - expected).abs() <= 1,
                    "at {scale}, row {y}: {seen}, expected {expected}"
                );
            }
        }
    }

    #[test]
    fn the_blur_reaches_as_far_as_the_widest_look_at_the_largest_scale_needs() {
        for cast in [FOCUSED, UNFOCUSED, CARD] {
            for layer in &cast.look().layers {
                let most = (3.0 * layer.deviation * f64::from(MAX_BAKED_SCALE)).ceil() as i32;
                assert!(most <= MAX_REACH, "{most}");
            }
        }
    }

    #[test]
    fn a_shadow_is_baked_at_the_next_whole_scale_up() {
        assert_eq!(baked_scale(1.0), 1);
        assert_eq!(baked_scale(1.25), 2);
        assert_eq!(baked_scale(2.0), 2);
        assert_eq!(baked_scale(5.0), MAX_BAKED_SCALE);
    }

    #[test]
    fn slices_cover_everything_around_the_frame_once() {
        let baked = Baked::measure(&ACTIVE);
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
        let baked = Baked::measure(&ACTIVE);
        let slices = baked.slices(20, 200);
        assert_eq!(slices.len(), 6);
    }

    #[test]
    fn a_wide_continuous_corner_is_not_shrunk_by_the_baked_frame() {
        let mut gpu = Gpu::any().expect("a GPU");
        let look = Look {
            layers: [
                Layer {
                    spread: 0.0,
                    deviation: 1.0,
                    alpha: 1.0,
                },
                Layer {
                    spread: 0.0,
                    deviation: 1.0,
                    alpha: 0.0,
                },
            ],
            outline: 0.0,
            radius: 40,
            drop: 0.0,
            tucked: 0.0,
        };
        let baked = Baked::measure(&look);
        let texture = baked.bake(&mut gpu.renderer, &look, 1).expect("baked");
        let image = renderer::read(
            &mut gpu.renderer,
            &texture,
            Rectangle::from_size((baked.size, baked.size).into()),
        )
        .expect("read back");
        let alpha = |x: i32, y: i32| image.pixels[((y * baked.size + x) * 4 + 3) as usize];
        // Twenty pixels in from the left, a continuous corner of 40 (span 56)
        // is still more than five pixels below the top edge: a pixel two rows
        // down from the top is well outside its three-sigma blur.
        assert!(
            alpha(baked.margin + 20, baked.margin + 2) <= 4,
            "at (margin + 20, margin + 2): {}",
            alpha(baked.margin + 20, baked.margin + 2)
        );
    }
}
