//! Drop shadows of server-side frames and of the cards Meridian draws
//! itself: the outline blurred, baked on the GPU once for each look and each
//! scale outputs are at, and cut into the corners and one pixel wide edges
//! that every frame stretches to its own size. Nothing is drawn under the
//! frame, so a translucent one shows no dark slab.

use std::{cell::RefCell, collections::HashMap};

use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            Bind, Color32F, Frame, Offscreen, Renderer, Texture,
            element::{Id, Kind, texture::TextureRenderElement},
            gles::{
                GlesError, GlesPixelProgram, GlesRenderer, GlesTexProgram, GlesTexture, Uniform,
                UniformName, UniformType,
            },
        },
    },
    utils::{Buffer, Logical, Physical, Point, Rectangle, Scale, Size, Transform},
};

use super::spliced;
use crate::window::CORNER_RADIUS;

/// The largest scale a shadow is baked at, which the blur's reach in the
/// shader is sized for: the widest look's three deviations at this scale.
const MOST_BAKED_SCALE: i32 = 3;
/// How many pixels the shader's blur takes in either side of a pixel at
/// most.
const MOST_REACH: i32 = 72;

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
    radius: CORNER_RADIUS,
    drop: 0.0,
    tucked: 1.0,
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
    radius: CORNER_RADIUS,
    drop: 0.0,
    tucked: 1.0,
};

impl Look {
    /// A card's, as `--shadow-card` in data/glass.css has it: 0 4px 16px
    /// black at 0.2.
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
    /// A window's, the focused one's or another's.
    Window { active: bool },
    /// A card's rounded by this much.
    Card { radius: i32 },
}

impl Cast {
    fn look(self) -> Look {
        match self {
            Self::Window { active: true } => ACTIVE,
            Self::Window { active: false } => INACTIVE,
            Self::Card { radius } => Look::card(radius),
        }
    }
}

fn reach(layer: &Layer) -> i32 {
    (3.0 * layer.deviation).ceil() as i32
}

fn baked_scale(scale: f64) -> i32 {
    (scale.ceil() as i32).clamp(1, MOST_BAKED_SCALE)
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
        let corner = look.radius + reach_all + drop;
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
        renderer: &mut GlesRenderer,
        programs: &Programs,
        look: &Look,
        scale: i32,
    ) -> Result<GlesTexture, GlesError> {
        let side = self.size * scale;
        let scale = f64::from(scale);
        let layer = |layer: &Layer| {
            (
                (layer.spread * scale) as f32,
                (layer.deviation * scale) as f32,
                layer.alpha as f32,
            )
        };
        let (first, second) = (layer(&look.layers[0]), layer(&look.layers[1]));
        let mut placed = vec![
            Uniform::new("image", side as f32),
            Uniform::new("margin", (f64::from(self.margin) * scale) as f32),
            Uniform::new("frame", (f64::from(self.frame()) * scale) as f32),
            Uniform::new("radius", (f64::from(look.radius) * scale) as f32),
            Uniform::new("first", first),
            Uniform::new("second", second),
            Uniform::new("drop", (look.drop * scale) as f32),
        ];
        // Half floats hold each layer's shape and blur, for what is left of
        // them to be no coarser than the byte the shadow ends as.
        let mut texture = |format| renderer.create_buffer(format, (side, side).into());
        let mut shape: GlesTexture = texture(Fourcc::Abgr16161616f)?;
        let mut across: GlesTexture = texture(Fourcc::Abgr16161616f)?;
        let mut baked: GlesTexture = texture(Fourcc::Abgr8888)?;
        let whole = Rectangle::<i32, Physical>::from_size((side, side).into());
        {
            let mut target = renderer.bind(&mut shape)?;
            let mut frame = renderer.render(&mut target, whole.size, Transform::Normal)?;
            frame.clear(Color32F::TRANSPARENT, &[whole])?;
            frame.render_pixel_shader_to(
                &programs.shape,
                Rectangle::from_size((1.0, 1.0).into()),
                whole,
                Size::from((1, 1)),
                None,
                1.0,
                &placed,
            )?;
            let _ = frame.finish()?;
        }
        pass(
            renderer,
            &programs.blur,
            &shape,
            &mut across,
            &[
                Uniform::new("image", side as f32),
                Uniform::new("deviation", (first.1, second.1)),
                Uniform::new("axis", (1.0_f32, 0.0_f32)),
            ],
        )?;
        placed.push(Uniform::new("outline", look.outline as f32));
        placed.push(Uniform::new("tucked", (look.tucked * scale) as f32));
        pass(renderer, &programs.compose, &across, &mut baked, &placed)?;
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

fn rect<Kind>(x: i32, y: i32, w: i32, h: i32) -> Rectangle<i32, Kind> {
    Rectangle::new((x, y).into(), (w, h).into())
}

/// A piece of the shadow image, and where it goes relative to the frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Slice {
    pub source: Rectangle<i32, Buffer>,
    pub dest: Rectangle<i32, Logical>,
}

fn pass(
    renderer: &mut GlesRenderer,
    program: &GlesTexProgram,
    from: &GlesTexture,
    into: &mut GlesTexture,
    uniforms: &[Uniform<'_>],
) -> Result<(), GlesError> {
    let source = from.size();
    let size = into.size();
    let whole = Rectangle::<i32, Physical>::from_size((size.w, size.h).into());
    let mut target = renderer.bind(into)?;
    let mut frame = renderer.render(&mut target, whole.size, Transform::Normal)?;
    frame.clear(Color32F::TRANSPARENT, &[whole])?;
    frame.render_texture_from_to(
        from,
        Rectangle::from_size(source.to_f64()),
        whole,
        &[whole],
        &[],
        Transform::Normal,
        1.0,
        Some(program),
        uniforms,
    )?;
    let _ = frame.finish()?;
    Ok(())
}

#[derive(Debug)]
struct Programs {
    shape: GlesPixelProgram,
    blur: GlesTexProgram,
    compose: GlesTexProgram,
}

/// The shadows of windows and cards, on the GPU.
#[derive(Debug)]
pub struct Shadows {
    programs: Programs,
    textures: RefCell<HashMap<(Cast, i32), GlesTexture>>,
}

/// The ids a shadow is drawn with, one for each piece, kept from frame to
/// frame so that only what changes is drawn again.
pub type SliceIds = [Id; 8];

impl Shadows {
    /// # Errors
    /// When the renderer cannot take the images.
    pub fn new(renderer: &mut GlesRenderer) -> Result<Self, GlesError> {
        let float = |name: &'static str| UniformName::new(name, UniformType::_1f);
        let vec2 = |name: &'static str| UniformName::new(name, UniformType::_2f);
        let vec3 = |name: &'static str| UniformName::new(name, UniformType::_3f);
        let source =
            |source: &str| spliced(source).replace("MOST_REACH_VALUE", &MOST_REACH.to_string());
        let placed = [
            float("image"),
            float("margin"),
            float("frame"),
            float("radius"),
            vec3("first"),
            vec3("second"),
            float("drop"),
        ];
        let programs = Programs {
            shape: renderer.compile_custom_pixel_shader(
                source(include_str!("shaders/shadow_shape.frag")),
                &placed,
            )?,
            blur: renderer.compile_custom_texture_shader(
                source(include_str!("shaders/shadow_blur.frag")),
                &[float("image"), vec2("deviation"), vec2("axis")],
            )?,
            compose: renderer.compile_custom_texture_shader(
                source(include_str!("shaders/shadow.frag")),
                &[&placed[..], &[float("outline"), float("tucked")]].concat(),
            )?,
        };
        let mut textures = HashMap::new();
        for active in [true, false] {
            let cast = Cast::Window { active };
            let look = cast.look();
            textures.insert(
                (cast, 1),
                Baked::measure(&look).bake(renderer, &programs, &look, 1)?,
            );
        }
        Ok(Self {
            programs,
            textures: RefCell::new(textures),
        })
    }

    /// How far past a window's frame its shadow can reach.
    pub fn margin() -> i32 {
        Baked::measure(&ACTIVE)
            .margin
            .max(Baked::measure(&INACTIVE).margin)
    }

    fn texture(&self, renderer: &mut GlesRenderer, cast: Cast, scale: i32) -> Option<GlesTexture> {
        let mut textures = self.textures.borrow_mut();
        if let Some(texture) = textures.get(&(cast, scale)) {
            return Some(texture.clone());
        }
        let look = cast.look();
        match Baked::measure(&look).bake(renderer, &self.programs, &look, scale) {
            Ok(texture) => {
                textures.insert((cast, scale), texture.clone());
                Some(texture)
            }
            Err(error) => {
                tracing::warn!("cannot bake a shadow at scale {scale}: {error}");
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
        renderer: &mut GlesRenderer,
        ids: &SliceIds,
        cast: Cast,
        frame: Rectangle<f64, Logical>,
        scale: f64,
        output: (Point<i32, Logical>, Scale<f64>),
        alpha: f32,
    ) -> Vec<TextureRenderElement<GlesTexture>> {
        let (origin, output_scale) = output;
        let bake = baked_scale(output_scale.x.max(output_scale.y));
        let Some(texture) = self.texture(renderer, cast, bake) else {
            return Vec::new();
        };
        let baked = Baked::measure(&cast.look());
        let size = (frame.size.to_f64().downscale(scale)).to_i32_round();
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
                let location = Point::<i32, Logical>::from((left, top)) - origin;
                TextureRenderElement::from_static_texture(
                    id.clone(),
                    renderer.context_id(),
                    location.to_f64().to_physical(output_scale),
                    texture.clone(),
                    bake,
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
    use crate::backend::gpu::{Gpu, read};

    const FOCUSED: Cast = Cast::Window { active: true };
    const UNFOCUSED: Cast = Cast::Window { active: false };
    const CARD: Cast = Cast::Card { radius: 28 };

    fn baked(cast: Cast, scale: i32) -> (Baked, i32, Vec<u8>) {
        let mut gpu = Gpu::any().expect("a GPU");
        let shadows = Shadows::new(&mut gpu.renderer).expect("the shadows bake");
        let mut texture = shadows
            .texture(&mut gpu.renderer, cast, scale)
            .expect("the shadow bakes");
        let baked = Baked::measure(&cast.look());
        let side = baked.size * scale;
        let target = gpu.renderer.bind(&mut texture).unwrap();
        let image = read(
            &mut gpu.renderer,
            &target,
            Rectangle::from_size((side, side).into()),
        )
        .expect("the shadow reads back");
        let alpha = image.pixels.chunks_exact(4).map(|pixel| pixel[3]).collect();
        (baked, side, alpha)
    }

    fn at((_, side, alpha): &(Baked, i32, Vec<u8>), x: i32, y: i32) -> u8 {
        alpha[(y * side + x) as usize]
    }

    #[test]
    fn the_shadow_is_clear_under_the_frame_and_fades_outwards() {
        for scale in 1..=MOST_BAKED_SCALE {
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
    fn the_blur_reaches_as_far_as_the_widest_look_at_the_largest_scale_needs() {
        for cast in [FOCUSED, UNFOCUSED, CARD] {
            for layer in &cast.look().layers {
                let most = (3.0 * layer.deviation * f64::from(MOST_BAKED_SCALE)).ceil() as i32;
                assert!(most <= MOST_REACH, "{most}");
            }
        }
    }

    #[test]
    fn a_shadow_is_baked_at_the_next_whole_scale_up() {
        assert_eq!(baked_scale(1.0), 1);
        assert_eq!(baked_scale(1.25), 2);
        assert_eq!(baked_scale(2.0), 2);
        assert_eq!(baked_scale(5.0), MOST_BAKED_SCALE);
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
}
