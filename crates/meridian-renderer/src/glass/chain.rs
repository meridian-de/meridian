//! The blur itself: a picture halved again and again, then doubled back,
//! each pass spreading every texel over its neighbors, so that each halving
//! about doubles how far the blur reaches.

use drm_fourcc::DrmFourcc;
use meridian_vulkan::{Renderer, Texture, VulkanError};

use crate::{
    geometry::{Physical, Rectangle, Size},
    gpu::{
        self,
        programs::{blur_down, blur_first, blur_up, gaussian, gaussian_first},
    },
    scene,
};

type Rect = Rectangle<i32, Physical>;

/// How far around a texel a pass reads, in the texels of the texture it
/// reads: taps a texel away at most, each filtered over the texels next to
/// it, and half a texel more where a size halved was rounded up.
const READS: i32 = 2;

const MAX_RECTS: usize = 4;

/// The textures a picture of one size is blurred through. They hold light,
/// in half floats: averaged as encoded, dark and light meeting make a
/// darker middle than the light they add up to, and eight bits band.
///
/// The way down and the way back up each keep textures of their own, so
/// that where the picture changed only what it reaches is blurred again,
/// the rest of each texture as the last blur left it.
#[derive(Debug)]
pub struct Chain {
    passes: Passes,
}

#[derive(Debug)]
enum Passes {
    Pyramid {
        down: Vec<Texture>,
        /// Each doubling back, largest first, the deepest halving left out:
        /// as large as the picture first when `whole`, as its first halving
        /// otherwise.
        up: Vec<Texture>,
        spread: f32,
    },
    Gaussian {
        temp: Texture,
        blurred: Texture,
        deviation: f32,
    },
}

impl Chain {
    /// For pictures `size` large, halved `halvings` times, each pass
    /// spreading `spread` of its usual reach, the blur ending at their size
    /// when `whole`, at half of it otherwise. When `halvings == 0`, blurs at
    /// full resolution with a separable Gaussian of deviation `spread`.
    ///
    /// # Errors
    /// When the GPU has no memory for its pictures.
    pub fn new(
        renderer: &mut Renderer,
        size: Size<i32, Physical>,
        halvings: u32,
        spread: f32,
        whole: bool,
    ) -> Result<Self, VulkanError> {
        if halvings == 0 {
            let size = (size.w.max(1), size.h.max(1));
            let temp = gpu::texture_of(renderer, "blur", DrmFourcc::Abgr16161616f, size)?;
            let blurred = gpu::texture_of(renderer, "blur", DrmFourcc::Abgr16161616f, size)?;
            return Ok(Self {
                passes: Passes::Gaussian {
                    temp,
                    blurred,
                    deviation: spread.clamp(0.25, 8.0),
                },
            });
        }
        let mut texture = |level| {
            let size = halved(size, level);
            gpu::texture_of(renderer, "blur", DrmFourcc::Abgr16161616f, (size.w, size.h))
        };
        let down = (1..=halvings).map(&mut texture).collect::<Result<_, _>>()?;
        let up = (u32::from(!whole)..halvings)
            .map(&mut texture)
            .collect::<Result<_, _>>()?;
        Ok(Self {
            passes: Passes::Pyramid { down, up, spread },
        })
    }

    /// Halvings alone, `halvings` of them, of pictures `size` large: each
    /// texel the mean of the four under it, spread no further.
    ///
    /// # Errors
    /// When the GPU has no memory for its pictures.
    pub fn halving(
        renderer: &mut Renderer,
        size: Size<i32, Physical>,
        halvings: u32,
    ) -> Result<Self, VulkanError> {
        let down = (1..=halvings)
            .map(|level| {
                let size = halved(size, level);
                gpu::texture_of(renderer, "blur", DrmFourcc::Abgr16161616f, (size.w, size.h))
            })
            .collect::<Result<_, _>>()?;
        Ok(Self {
            passes: Passes::Pyramid {
                down,
                up: Vec::new(),
                spread: 0.0,
            },
        })
    }

    /// The smallest halving, in light.
    pub fn smallest(&self) -> &Texture {
        match &self.passes {
            Passes::Pyramid { down, .. } => down.last().unwrap_or_else(|| self.blurred()),
            Passes::Gaussian { blurred, .. } => blurred,
        }
    }

    /// Blurs `picture`, encoded as drawn, again where `changed` reaches,
    /// in its pixels: where the blur changed, in the blur's.
    ///
    /// # Errors
    /// When the GPU fails.
    pub fn blur(
        &mut self,
        renderer: &mut Renderer,
        picture: &Texture,
        changed: &[Rect],
    ) -> Result<Vec<Rect>, VulkanError> {
        match &self.passes {
            Passes::Gaussian {
                temp,
                blurred,
                deviation,
            } => blur_gaussian(renderer, picture, temp, blurred, *deviation, changed),
            Passes::Pyramid { down, up, spread } => {
                blur_pyramid(renderer, picture, down, up, *spread, changed)
            }
        }
    }

    /// The blur, in light.
    pub fn blurred(&self) -> &Texture {
        match &self.passes {
            Passes::Pyramid { down, up, .. } => up.first().unwrap_or_else(|| &down[0]),
            Passes::Gaussian { blurred, .. } => blurred,
        }
    }
}

fn reached(rects: &[Rect], level: &Texture, reach: impl Fn(Rect) -> Rect) -> Vec<Rect> {
    let (width, height) = level.size();
    let whole = Rect::from_size((width.cast_signed(), height.cast_signed()).into());
    let rects: Vec<Rect> = rects
        .iter()
        .filter_map(|&rect| reach(rect).intersection(whole))
        .collect();
    if rects.len() > MAX_RECTS {
        rects.into_iter().reduce(Rect::merge).into_iter().collect()
    } else {
        rects
    }
}

fn grown(rect: Rect, by: i32) -> Rect {
    Rect::new(
        (rect.loc.x - by, rect.loc.y - by).into(),
        (rect.size.w + 2 * by, rect.size.h + 2 * by).into(),
    )
}

fn halved_out(rect: Rect) -> Rect {
    let (left, top) = (rect.loc.x.div_euclid(2), rect.loc.y.div_euclid(2));
    let right = (rect.loc.x + rect.size.w + 1).div_euclid(2);
    let bottom = (rect.loc.y + rect.size.h + 1).div_euclid(2);
    Rect::new((left, top).into(), (right - left, bottom - top).into())
}

fn doubled(rect: Rect) -> Rect {
    Rect::new(
        (rect.loc.x * 2, rect.loc.y * 2).into(),
        (rect.size.w * 2, rect.size.h * 2).into(),
    )
}

fn halved(size: Size<i32, Physical>, times: u32) -> Size<i32, Physical> {
    let (mut w, mut h) = (size.w.max(1), size.h.max(1));
    for _ in 0..times {
        (w, h) = ((w + 1) / 2, (h + 1) / 2);
    }
    (w, h).into()
}

fn blur_gaussian(
    renderer: &mut Renderer,
    picture: &Texture,
    temp: &Texture,
    blurred: &Texture,
    deviation: f32,
    changed: &[Rect],
) -> Result<Vec<Rect>, VulkanError> {
    let reach = (deviation * 3.0).ceil().min(24.0) as i32;
    let horiz = reached(changed, temp, |rect| {
        Rect::new(
            (rect.loc.x - reach, rect.loc.y).into(),
            (rect.size.w + 2 * reach, rect.size.h).into(),
        )
    });
    pass_gaussian(
        renderer,
        &gaussian_first::SHADER,
        picture,
        temp,
        [1.0, 0.0],
        deviation,
        &horiz,
    )?;
    let rects = reached(&horiz, blurred, |rect| {
        Rect::new(
            (rect.loc.x, rect.loc.y - reach).into(),
            (rect.size.w, rect.size.h + 2 * reach).into(),
        )
    });
    pass_gaussian(
        renderer,
        &gaussian::SHADER,
        temp,
        blurred,
        [0.0, 1.0],
        deviation,
        &rects,
    )?;
    Ok(rects)
}

fn blur_pyramid(
    renderer: &mut Renderer,
    picture: &Texture,
    down: &[Texture],
    up: &[Texture],
    spread: f32,
    changed: &[Rect],
) -> Result<Vec<Rect>, VulkanError> {
    let mut from = picture.clone();
    let mut rects = changed.to_vec();
    for (index, level) in down.iter().enumerate() {
        let shader = if index == 0 {
            &blur_first::SHADER
        } else {
            &blur_down::SHADER
        };
        rects = reached(&rects, level, |rect| halved_out(grown(rect, READS)));
        pass(renderer, shader, &from, level, spread, &rects)?;
        from = level.clone();
    }
    for level in up.iter().rev() {
        rects = reached(&rects, level, |rect| doubled(grown(rect, READS)));
        pass(renderer, &blur_up::SHADER, &from, level, spread, &rects)?;
        from = level.clone();
    }
    Ok(rects)
}

fn pass_gaussian(
    renderer: &mut Renderer,
    shader: &'static meridian_vulkan::Shader,
    from: &Texture,
    into: &Texture,
    axis: [f32; 2],
    deviation: f32,
    rects: &[Rect],
) -> Result<(), VulkanError> {
    let (width, height) = from.size();
    scene::pass_over(
        renderer,
        shader,
        &gaussian::Params {
            texel: [1.0 / width as f32, 1.0 / height as f32],
            axis,
            deviation,
        },
        Some(from),
        into,
        rects,
    )?;
    Ok(())
}

fn pass(
    renderer: &mut Renderer,
    shader: &'static meridian_vulkan::Shader,
    from: &Texture,
    into: &Texture,
    spread: f32,
    rects: &[Rect],
) -> Result<(), VulkanError> {
    let (width, height) = from.size();
    scene::pass_over(
        renderer,
        shader,
        &blur_first::Params {
            texel: [1.0 / width as f32, 1.0 / height as f32],
            spread,
        },
        Some(from),
        into,
        rects,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs::File;

    use meridian_vulkan::Region;

    use super::*;

    const ABGR: u32 = u32::from_le_bytes(*b"AB24");
    const SIZE: (i32, i32) = (397, 261);

    fn renderer() -> Renderer {
        let node = crate::gpu::testing::test_node().map(|path| {
            let file = File::open(path).expect("the node opens");
            rustix::fs::fstat(&file).expect("the node stats").st_rdev
        });
        gpu::open(node, true).expect("a renderer")
    }

    fn picture(renderer: &mut Renderer, lit: Option<Rect>) -> Texture {
        let (width, height) = SIZE;
        let mut bytes = Vec::new();
        for y in 0..height {
            for x in 0..width {
                let white = lit.is_some_and(|lit| lit.contains((x, y)));
                let stripe = if (x / 7 + y / 5) % 2 == 0 { 230 } else { 20 };
                let [r, g, b] = if white {
                    [255; 3]
                } else {
                    [stripe, (x * 2) as u8, (y * 4) as u8]
                };
                bytes.extend([r, g, b, 255]);
            }
        }
        renderer
            .import_memory(
                &bytes,
                ABGR,
                (width as u32, height as u32),
                width as usize * 4,
                false,
            )
            .expect("the picture uploads")
    }

    fn pixels(renderer: &mut Renderer, chain: &Chain) -> Vec<u8> {
        let blurred = chain.blurred().clone();
        let (width, height) = blurred.size();
        let region = Region {
            x: 0,
            y: 0,
            width,
            height,
        };
        renderer
            .read(&blurred, region)
            .and_then(|readback| readback.rgba())
            .expect("the blur reads back")
    }

    #[test]
    fn a_blur_again_where_the_picture_changed_matches_one_of_all_of_it() {
        let mut renderer = renderer();
        let whole = Rect::from_size(SIZE.into());
        let lits = [
            Rect::new((200, 120).into(), (5, 3).into()),
            Rect::new((0, 0).into(), (1, 1).into()),
            Rect::new((391, 258).into(), (6, 3).into()),
            Rect::new((180, 90).into(), (4, 4).into()),
        ];
        for ((halvings, spread, whole_size), lit) in [
            (4, 1.0, true),
            (3, 0.7, false),
            (5, 1.0, true),
            (0, 1.5, true),
        ]
        .into_iter()
        .zip(lits)
        {
            let before = picture(&mut renderer, None);
            let after = picture(&mut renderer, Some(lit));
            let mut kept = Chain::new(&mut renderer, SIZE.into(), halvings, spread, whole_size)
                .expect("a chain");
            kept.blur(&mut renderer, &before, &[whole]).expect("a blur");
            let changed = kept.blur(&mut renderer, &after, &[lit]).expect("a blur");
            let mut fresh = Chain::new(&mut renderer, SIZE.into(), halvings, spread, whole_size)
                .expect("a chain");
            fresh.blur(&mut renderer, &after, &[whole]).expect("a blur");
            let width = kept.blurred().size().0.cast_signed();
            let (kept, fresh) = (pixels(&mut renderer, &kept), pixels(&mut renderer, &fresh));
            // Drawn over less of it, a pass interpolates its coordinates
            // over other triangles, which can round a channel apart.
            for ((kept, fresh), at) in kept.chunks(4).zip(fresh.chunks(4)).zip(0..) {
                let apart = kept.iter().zip(fresh).map(|(k, f)| k.abs_diff(*f)).max();
                if apart == Some(0) {
                    continue;
                }
                let point = (at % width, at / width);
                assert!(
                    apart <= Some(1) && changed.iter().any(|rect| rect.contains(point)),
                    "{halvings} halvings: {kept:?} kept at {point:?}, {fresh:?} anew, {changed:?} changed"
                );
            }
            assert!(
                changed.iter().all(|rect| rect.size.w < width),
                "{changed:?} spans the blur"
            );
        }
    }

    fn light(renderer: &mut Renderer, chain: &Chain) -> (usize, usize, Vec<[f32; 4]>) {
        let (width, height) = chain.blurred().size();
        let region = Region {
            x: 0,
            y: 0,
            width,
            height,
        };
        let texels = renderer
            .read_halves(chain.blurred(), region)
            .and_then(|readback| readback.halves())
            .expect("the blur reads back");
        (width as usize, height as usize, texels)
    }

    #[test]
    fn a_blur_far_enough_ends_at_half_size_and_looks_as_one_at_whole_size() {
        let mut renderer = renderer();
        let whole = Rect::from_size(SIZE.into());
        let encoded = |light: f32| light.clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0;
        for halvings in super::super::backdrop::HALVED_FROM..=6 {
            let stripes = picture(&mut renderer, None);
            let mut kept = Vec::new();
            for whole_size in [true, false] {
                let mut chain = Chain::new(&mut renderer, SIZE.into(), halvings, 1.0, whole_size)
                    .expect("a chain");
                chain
                    .blur(&mut renderer, &stripes, &[whole])
                    .expect("a blur");
                kept.push(light(&mut renderer, &chain));
            }
            let ((width, height, full), (half_width, half_height, half)) = (&kept[0], &kept[1]);
            assert_eq!((*width, *height), (397, 261));
            // Sampled up as the GPU samples it: linearly, between the
            // middles of the texels.
            let at = |x: usize, size: usize, half: usize| {
                let place = ((x as f32 + 0.5) / size as f32 * half as f32 - 0.5)
                    .clamp(0.0, half as f32 - 1.0);
                let low = place.floor() as usize;
                (low, (low + 1).min(half - 1), place - low as f32)
            };
            for y in 0..*height {
                let (top, bottom, down) = at(y, *height, *half_height);
                for x in 0..*width {
                    let (left, right, across) = at(x, *width, *half_width);
                    for channel in 0..3 {
                        let texel = |x: usize, y: usize| half[y * half_width + x][channel];
                        let row =
                            |y: usize| texel(left, y) * (1.0 - across) + texel(right, y) * across;
                        let up = row(top) * (1.0 - down) + row(bottom) * down;
                        let apart = (encoded(up) - encoded(full[y * width + x][channel])).abs();
                        assert!(
                            apart < 0.5,
                            "{halvings} halvings: {apart} of 255 apart at {x}, {y}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn a_rectangle_halved_keeps_every_texel_it_touches() {
        let halved = halved_out(Rect::new((3, 4).into(), (2, 1).into()));
        assert_eq!(halved, Rect::new((1, 2).into(), (2, 1).into()));
        let halved = halved_out(Rect::new((-3, 0).into(), (1, 1).into()));
        assert_eq!(halved, Rect::new((-2, 0).into(), (1, 1).into()));
    }

    #[test]
    fn halving_rounds_up_and_never_empties() {
        assert_eq!(halved((100, 30).into(), 2), (25, 8).into());
        assert_eq!(halved((5, 5).into(), 6), (1, 1).into());
        assert_eq!(halved((0, 7).into(), 0), (1, 7).into());
    }
}
