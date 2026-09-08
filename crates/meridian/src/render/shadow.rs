//! Drop shadows of server-side frames: the frame's outline blurred, baked
//! on the GPU once for each look and cut into the corners and one pixel wide
//! edges that every window stretches to its own size. Nothing is drawn under
//! the window, so a translucent one shows no dark slab.

use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            Bind, Color32F, Frame, Offscreen, Renderer,
            element::{Id, Kind, texture::TextureRenderElement},
            gles::{
                GlesError, GlesPixelProgram, GlesRenderer, GlesTexture, Uniform, UniformName,
                UniformType,
            },
        },
    },
    utils::{Buffer, Logical, Physical, Point, Rectangle, Scale, Size, Transform},
};

use crate::window::CORNER_RADIUS;

const COVERAGE: &str = include_str!("shaders/coverage.glsl");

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

fn reach(layer: &Layer) -> i32 {
    (3.0 * layer.deviation).ceil() as i32
}

/// How a shadow image, square, is laid out.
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
        let margin = look
            .layers
            .iter()
            .map(|layer| layer.spread.ceil() as i32 + reach(layer))
            .fold(1, i32::max);
        let corner = CORNER_RADIUS + reach_all;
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
        program: &GlesPixelProgram,
        look: &Look,
    ) -> Result<GlesTexture, GlesError> {
        let mut texture: GlesTexture =
            renderer.create_buffer(Fourcc::Abgr8888, (self.size, self.size).into())?;
        let whole = Rectangle::<i32, Physical>::from_size((self.size, self.size).into());
        let layer = |layer: &Layer| {
            (
                layer.spread as f32,
                layer.deviation as f32,
                layer.alpha as f32,
            )
        };
        let mut target = renderer.bind(&mut texture)?;
        let mut frame = renderer.render(&mut target, whole.size, Transform::Normal)?;
        frame.clear(Color32F::TRANSPARENT, &[whole])?;
        frame.render_pixel_shader_to(
            program,
            Rectangle::from_size((1.0, 1.0).into()),
            whole,
            Size::from((1, 1)),
            None,
            1.0,
            &[
                Uniform::new("image", self.size as f32),
                Uniform::new("margin", self.margin as f32),
                Uniform::new("frame", self.frame() as f32),
                Uniform::new("radius", CORNER_RADIUS as f32),
                Uniform::new("first", layer(&look.layers[0])),
                Uniform::new("second", layer(&look.layers[1])),
                Uniform::new("outline", look.outline as f32),
            ],
        )?;
        let _ = frame.finish()?;
        drop(target);
        Ok(texture)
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
        let float = |name: &'static str| UniformName::new(name, UniformType::_1f);
        let program = renderer.compile_custom_pixel_shader(
            include_str!("shaders/shadow.frag").replace("//_COVERAGE_", COVERAGE),
            &[
                float("image"),
                float("margin"),
                float("frame"),
                float("radius"),
                UniformName::new("first", UniformType::_3f),
                UniformName::new("second", UniformType::_3f),
                float("outline"),
            ],
        )?;
        let mut bake = |look: &Look| {
            let baked = Baked::measure(look);
            let texture = baked.bake(renderer, &program, look)?;
            Ok::<_, GlesError>((baked, texture))
        };
        Ok(Self {
            active: bake(&ACTIVE)?,
            inactive: bake(&INACTIVE)?,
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
    use crate::backend::gpu::{Gpu, read};

    fn baked(look: &Look) -> (Baked, Vec<u8>) {
        let mut gpu = Gpu::any().expect("a GPU");
        let baked = Baked::measure(look);
        let shaders = Shadows::new(&mut gpu.renderer).expect("the shadows bake");
        let mut texture = if std::ptr::eq(look, &ACTIVE) {
            shaders.active.1
        } else {
            shaders.inactive.1
        };
        let target = gpu.renderer.bind(&mut texture).unwrap();
        let image = read(
            &mut gpu.renderer,
            &target,
            Rectangle::from_size((baked.size, baked.size).into()),
        )
        .expect("the shadow reads back");
        let alpha = image.pixels.chunks_exact(4).map(|pixel| pixel[3]).collect();
        (baked, alpha)
    }

    fn at((baked, alpha): &(Baked, Vec<u8>), x: i32, y: i32) -> u8 {
        alpha[(y * baked.size + x) as usize]
    }

    #[test]
    fn the_shadow_is_clear_under_the_frame_and_fades_outwards() {
        let shadow = baked(&ACTIVE);
        let (size, margin) = (shadow.0.size, shadow.0.margin);
        let middle = size / 2;
        assert_eq!(at(&shadow, middle, middle), 0);
        let below = size - margin;
        let darkness: Vec<u8> = (0..margin)
            .map(|down| at(&shadow, middle, below + down))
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
        let just_below = |shadow: &(Baked, Vec<u8>)| {
            at(
                shadow,
                shadow.0.size / 2,
                shadow.0.size - shadow.0.margin + 2,
            )
        };
        assert!(just_below(&baked(&ACTIVE)) > just_below(&baked(&INACTIVE)));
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
