//! A planned frame drawn on the GPU: each element over its rectangles,
//! bottom first, with the matrices the compositor's shaders were written
//! for, which the GLES renderer they come from gave them.

use glam::{Affine2, Mat3, Vec2};
use meridian_vulkan::{
    self as vulkan, Ended, Params, Renderer, Shader, Standard, Texture, VulkanError,
};

use super::{Draw, Drawn, Element, Image, Input, Sampled, Tracker};
use crate::geometry::{Buffer, Physical, Point, Rectangle, Size, Transform};

impl Image for Texture {
    fn same(&self, other: &Self) -> bool {
        Texture::same(self, other)
    }

    fn size(&self) -> Size<i32, Buffer> {
        let (w, h) = Texture::size(self);
        Size::from((w.cast_signed(), h.cast_signed()))
    }

    fn y_inverted(&self) -> bool {
        Texture::y_inverted(self)
    }
}

/// Draws `drawn` into `frame`, an output `size` large turned by
/// `transform`, cleared to `clear` where no element covers it opaque.
///
/// # Errors
/// When the GPU fails to take a draw.
pub fn draw(
    frame: &mut vulkan::Frame<'_>,
    drawn: &Drawn<'_, Texture>,
    size: Size<i32, Physical>,
    transform: Transform,
    clear: [f32; 4],
) -> Result<(), VulkanError> {
    // Each damaged pixel is cleared or drawn opaque before anything is
    // blended over it.
    within_drawn(frame, &drawn.damage, size, transform);
    let projection = projection(size, transform);
    let cleared = instances(&drawn.clear, size, (0, 0));
    if !cleared.is_empty() {
        frame.solid(affine(projection), &cleared, clear, false);
    }
    for (element, rects) in &drawn.draws {
        element_into(frame, projection, size, element, rects)?;
    }
    for held in &drawn.held {
        frame.hand_back(held.clone());
    }
    Ok(())
}

/// Draws `elements`, topmost first, into all of `target` from nothing, as
/// an output `size` large turned by `transform` shows them, cleared to
/// `clear` where no element covers it opaque: a picture drawn once, not an
/// output followed from frame to frame.
///
/// # Errors
/// When the GPU fails to take a draw.
pub fn draw_into(
    renderer: &mut Renderer,
    target: &Texture,
    elements: Vec<Element<Texture>>,
    size: Size<i32, Physical>,
    transform: Transform,
    clear: [f32; 4],
) -> Result<Ended, VulkanError> {
    let mut tracker = Tracker::default();
    let drawn = tracker.frame(elements, size, 0, clear);
    let mut frame = renderer.frame(target, target.size())?;
    draw(&mut frame, &drawn, size, transform, clear)?;
    frame.finish()
}

/// Draws all of `target` with `shader`, from all of `from` when it samples
/// a texture: one pass of an effect that takes a picture into another.
///
/// # Errors
/// When the GPU fails to take the draw.
pub fn pass<P: Params>(
    renderer: &mut Renderer,
    shader: &'static Shader,
    params: &P,
    from: Option<&Texture>,
    target: &Texture,
) -> Result<Ended, VulkanError> {
    let (width, height) = target.size();
    let whole = Rectangle::from_size(Size::from((width.cast_signed(), height.cast_signed())));
    pass_over(renderer, shader, params, from, target, &[whole])
}

/// The same pass drawing only `rects` of `target`, the rest of it kept.
///
/// # Errors
/// When the GPU fails to take the draw.
pub fn pass_over<P: Params>(
    renderer: &mut Renderer,
    shader: &'static Shader,
    params: &P,
    from: Option<&Texture>,
    target: &Texture,
    rects: &[Rectangle<i32, Physical>],
) -> Result<Ended, VulkanError> {
    let (width, height) = target.size();
    let size = Size::from((width.cast_signed(), height.cast_signed()));
    let whole = Rectangle::from_size(size);
    let tex_matrix = match from {
        Some(texture) => {
            let (width, height) = texture.size();
            let sampled = Sampled {
                image: texture.clone(),
                src: Rectangle::from_size((f64::from(width), f64::from(height)).into()),
                transform: Transform::Normal,
                content: None,
            };
            sampling_matrix(&sampled, size)
        }
        None => texture_matrix(
            Rectangle::from_size((1.0, 1.0).into()),
            whole,
            Size::from((1, 1)),
            Transform::Normal,
        ),
    };
    let quads = instances(rects, size, (0, 0));
    let mut frame = renderer.frame(target, (width, height))?;
    within_drawn(&mut frame, rects, size, Transform::Normal);
    frame.effect(
        shader,
        params,
        from,
        standard(projection(size, Transform::Normal), tex_matrix, 1.0),
        &quads,
        false,
    )?;
    frame.finish()
}

fn within_drawn(
    frame: &mut vulkan::Frame<'_>,
    rects: &[Rectangle<i32, Physical>],
    size: Size<i32, Physical>,
    transform: Transform,
) {
    let Some(bounds) = rects.iter().copied().reduce(Rectangle::merge) else {
        return;
    };
    let covered = Rectangle::subtract_rects_many([bounds], rects.iter().copied()).is_empty();
    let area = transform.invert().transform_rect_in(bounds, &size);
    frame.within(
        vulkan::Region {
            x: area.loc.x.max(0).cast_unsigned(),
            y: area.loc.y.max(0).cast_unsigned(),
            width: area.size.w.max(0).cast_unsigned(),
            height: area.size.h.max(0).cast_unsigned(),
        },
        covered,
    );
}

fn element_into(
    frame: &mut vulkan::Frame<'_>,
    projection: Mat3,
    size: Size<i32, Physical>,
    element: &Element<Texture>,
    rects: &[Rectangle<i32, Physical>],
) -> Result<(), VulkanError> {
    let dst = element.geometry;
    let whole = (element.alpha - 1.0).abs() < f32::EPSILON;
    // Blending only where what is under the element may show.
    let (opaque, translucent) = if whole && !element.opaque.is_empty() {
        let translucent =
            Rectangle::subtract_rects_many(rects.iter().copied(), element.opaque.iter().copied());
        let opaque =
            Rectangle::subtract_rects_many(rects.iter().copied(), translucent.iter().copied());
        (opaque, translucent)
    } else {
        (Vec::new(), rects.to_vec())
    };
    for (rects, blend) in [(translucent, true), (opaque, false)] {
        if rects.is_empty() {
            continue;
        }
        if let Draw::Solid(color) = element.draw {
            // Premultiplied, so the alpha scales every channel.
            let color = color.map(|channel| channel * element.alpha);
            let quads = instances(&rects, size, (0, 0));
            frame.solid(affine(projection), &quads, color, blend && color[3] < 1.0);
            continue;
        }
        let local: Vec<_> = rects
            .iter()
            .map(|rect| Rectangle::new(rect.loc - dst.loc, rect.size))
            .collect();
        let quads = instances(&local, dst.size, (0, 0));
        if quads.is_empty() {
            continue;
        }
        let matrix =
            projection * Mat3::from_translation(Vec2::new(dst.loc.x as f32, dst.loc.y as f32));
        match &element.draw {
            Draw::Solid(_) => unreachable!("drawn above"),
            Draw::Texture(sampled) => {
                let standard = standard(matrix, sampling_matrix(sampled, dst.size), element.alpha);
                frame.texture(&sampled.image, standard, &quads, blend)?;
            }
            Draw::Effect {
                shader,
                params,
                input,
            } => {
                let (texture, tex_matrix) = match input {
                    Input::Texture(sampled) => {
                        (Some(&sampled.image), sampling_matrix(sampled, dst.size))
                    }
                    Input::Space { src, size } => {
                        (None, texture_matrix(*src, dst, *size, Transform::Normal))
                    }
                };
                let standard = standard(matrix, tex_matrix, element.alpha);
                frame.effect_block(shader, params, texture, standard, &quads, blend)?;
            }
        }
    }
    Ok(())
}

fn standard(matrix: Mat3, tex_matrix: Mat3, alpha: f32) -> Standard {
    Standard {
        matrix: affine(matrix),
        tex_matrix: affine(tex_matrix),
        alpha,
        ..Standard::default()
    }
}

/// From the pixels of a texture's draw over a rectangle `dst` large,
/// relative to it, to the texture's coordinates.
pub fn sampling_matrix<T: Image>(sampled: &Sampled<T>, dst: Size<i32, Physical>) -> Mat3 {
    let matrix = texture_matrix(
        sampled.src,
        Rectangle::from_size(dst),
        Image::size(&sampled.image),
        sampled.transform,
    );
    if sampled.image.y_inverted() {
        Mat3::from_cols_array(&[1.0, 0.0, 0.0, 0.0, -1.0, 0.0, 0.0, 1.0, 1.0]) * matrix
    } else {
        matrix
    }
}

/// The projection: from the pixels of an output `size`
/// large as it shows them, to clip space in its buffer turned by
/// `transform`, rows top first.
pub fn projection(size: Size<i32, Physical>, transform: Transform) -> Mat3 {
    // The output's transform turns its buffer into what it shows; drawing
    // goes the other way.
    let undo = transform.invert();
    let shown = size.to_f64();
    let to_buffer = |x: f64, y: f64| {
        let point = undo.transform_point_in(Point::new(x, y), &shown);
        Vec2::new(point.x as f32, point.y as f32)
    };
    let origin = to_buffer(0.0, 0.0);
    let into_buffer = Affine2::from_cols(
        to_buffer(1.0, 0.0) - origin,
        to_buffer(0.0, 1.0) - origin,
        origin,
    );
    let buffer = undo.transform_size(shown);
    let (w, h) = (buffer.w as f32, buffer.h as f32);
    let into_clip = Affine2::from_cols_array(&[2.0 / w, 0.0, 0.0, 2.0 / h, -1.0, -1.0]);
    Mat3::from(into_clip * into_buffer)
}

fn turn(transform: Transform) -> Affine2 {
    let columns = match transform {
        Transform::Normal => [1.0, 0.0, 0.0, 1.0],
        Transform::_90 => [0.0, -1.0, 1.0, 0.0],
        Transform::_180 => [-1.0, 0.0, 0.0, -1.0],
        Transform::_270 => [0.0, 1.0, -1.0, 0.0],
        Transform::Flipped => [-1.0, 0.0, 0.0, 1.0],
        Transform::Flipped90 => [0.0, 1.0, 1.0, 0.0],
        Transform::Flipped180 => [1.0, 0.0, 0.0, -1.0],
        Transform::Flipped270 => [0.0, -1.0, -1.0, 0.0],
    };
    Affine2::from_cols_array(&[columns[0], columns[1], columns[2], columns[3], 0.0, 0.0])
}

/// The texture matrix: from the pixels drawn to, relative
/// to `dst`, to the texture's coordinates of `src`, turned by `transform`.
pub fn texture_matrix(
    src: Rectangle<f64, Buffer>,
    dst: Rectangle<i32, Physical>,
    texture: Size<i32, Buffer>,
    transform: Transform,
) -> Mat3 {
    let turned = transform.transform_size(src.size);
    let scale = turned.to_f64() / dst.size.to_f64();
    let translation = match transform {
        Transform::Normal | Transform::Flipped90 => Vec2::ZERO,
        Transform::_90 => Vec2::new(0.0, turned.w as f32),
        Transform::_180 => Vec2::new(turned.w as f32, turned.h as f32),
        Transform::_270 => Vec2::new(turned.h as f32, 0.0),
        Transform::Flipped => Vec2::new(turned.w as f32, 0.0),
        Transform::Flipped180 => Vec2::new(0.0, turned.h as f32),
        Transform::Flipped270 => Vec2::new(turned.h as f32, turned.w as f32),
    };
    let matrix = Affine2::from_scale(Vec2::new(
        (1.0 / f64::from(texture.w)) as f32,
        (1.0 / f64::from(texture.h)) as f32,
    )) * Affine2::from_translation(Vec2::new(src.loc.x as f32, src.loc.y as f32))
        * Affine2::from_translation(translation)
        * turn(transform)
        * Affine2::from_scale(Vec2::new(scale.x as f32, scale.y as f32));
    Mat3::from(matrix)
}

/// The two columns and translation of an affine matrix.
pub fn affine(matrix: Mat3) -> vulkan::Affine {
    [
        [matrix.x_axis.x, matrix.x_axis.y],
        [matrix.y_axis.x, matrix.y_axis.y],
        [matrix.z_axis.x, matrix.z_axis.y],
    ]
}

/// The damage inside a rectangle `size` large, each piece as a rectangle
/// of the quad's instances, offset by `origin`.
pub fn instances(
    damage: &[Rectangle<i32, Physical>],
    size: Size<i32, Physical>,
    origin: (i32, i32),
) -> Vec<[f32; 4]> {
    damage
        .iter()
        .filter_map(|rect| {
            let inside = rect.intersection(Rectangle::from_size(size))?;
            (!inside.is_empty()).then(|| {
                [
                    (origin.0 + inside.loc.x) as f32,
                    (origin.1 + inside.loc.y) as f32,
                    inside.size.w as f32,
                    inside.size.h as f32,
                ]
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::{fs::File, rc::Rc, sync::Arc};

    use super::*;
    use crate::{
        gpu::programs::rounded_rect,
        scene::{Id, Tracker, tests::rect},
    };
    use meridian_vulkan::{Device, Priority, Region, Renderer};

    #[test]
    fn the_projection_undoes_the_output_transform_as_geometry_does() {
        let shown = Size::<i32, Physical>::new(4, 3);
        for transform in Transform::ALL {
            let buffer = transform.transform_size(shown);
            let projection = projection(shown, transform);
            for (x, y) in [(0, 0), (4, 0), (0, 3), (4, 3), (1, 2)] {
                let clip = projection * glam::Vec3::new(x as f32, y as f32, 1.0);
                let there = transform
                    .invert()
                    .transform_point_in(Point::new(x, y), &shown);
                let expected = glam::Vec2::new(
                    2.0 * there.x as f32 / buffer.w as f32 - 1.0,
                    2.0 * there.y as f32 / buffer.h as f32 - 1.0,
                );
                assert!(
                    clip.truncate().abs_diff_eq(expected, 1e-6),
                    "{transform:?} at {x}, {y}: {clip} for {expected}"
                );
            }
        }
    }

    const ABGR: u32 = u32::from_le_bytes(*b"AB24");
    const SIZE: (i32, i32) = (64, 48);
    const BLACK: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

    struct Gpu {
        device: Arc<Device>,
        renderer: Renderer,
        target: Texture,
    }

    impl Drop for Gpu {
        fn drop(&mut self) {
            if !std::thread::panicking() {
                assert_eq!(self.device.validation_errors(), 0, "Vulkan was used right");
            }
        }
    }

    fn gpu() -> Gpu {
        let node = crate::gpu::testing::test_node().map(|path| {
            let file = File::open(path).expect("the node opens");
            rustix::fs::fstat(&file).expect("the node stats").st_rdev
        });
        let device =
            Device::open(node, Priority::Normal, true).expect("Vulkan opens the render node");
        let mut renderer = Renderer::new(&device).expect("a renderer");
        renderer
            .register(&rounded_rect::SHADER)
            .expect("the shader is taken");
        let target = renderer
            .create_texture(ABGR, (SIZE.0 as u32, SIZE.1 as u32), "test")
            .expect("a target");
        Gpu {
            device,
            renderer,
            target,
        }
    }

    impl Gpu {
        fn frame(
            &mut self,
            tracker: &mut Tracker<Texture>,
            elements: &[Element<Texture>],
            age: usize,
        ) {
            let size = Size::from(SIZE);
            let drawn = tracker.frame(elements.to_vec(), size, age, BLACK);
            let mut frame = self
                .renderer
                .frame(&self.target, (SIZE.0 as u32, SIZE.1 as u32))
                .expect("a frame");
            draw(&mut frame, &drawn, size, Transform::Normal, BLACK).expect("drawn");
            frame.finish().expect("finished");
        }

        fn pixels(&mut self) -> Vec<u8> {
            self.renderer
                .read(
                    &self.target,
                    Region {
                        x: 0,
                        y: 0,
                        width: SIZE.0 as u32,
                        height: SIZE.1 as u32,
                    },
                )
                .expect("read back")
                .rgba()
                .expect("the copy ends")
        }
    }

    fn at(pixels: &[u8], x: i32, y: i32) -> [u8; 4] {
        let at = ((y * SIZE.0 + x) * 4) as usize;
        pixels[at..at + 4].try_into().expect("four bytes")
    }

    fn solid(id: Id, geometry: Rectangle<i32, Physical>, color: [f32; 4]) -> Element<Texture> {
        Element::new(id, geometry, Draw::Solid(color))
    }

    #[test]
    fn solids_blend_premultiplied_over_an_opaque_one() {
        let mut gpu = gpu();
        let mut tracker = Tracker::default();
        let mut under = solid(Id::new(), rect(0, 0, 64, 48), [0.0, 0.0, 1.0, 1.0]);
        under.opaque = vec![under.geometry];
        let mut over = solid(Id::new(), rect(0, 0, 32, 48), [1.0, 0.0, 0.0, 1.0]);
        over.alpha = 0.5;
        gpu.frame(&mut tracker, &[over, under], 0);
        let pixels = gpu.pixels();
        let [r, g, b, _] = at(&pixels, 10, 10);
        assert!(
            r.abs_diff(128) <= 1 && g == 0 && b.abs_diff(128) <= 1,
            "{r} {g} {b}"
        );
        assert_eq!(at(&pixels, 50, 10), [0, 0, 255, 255]);
    }

    #[test]
    fn a_texture_lands_where_its_geometry_says_scaled_to_it() {
        let mut gpu = gpu();
        let mut tracker = Tracker::default();
        // Two by two pixels: red, green / blue, white.
        let data = [
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
        ];
        let image = gpu
            .renderer
            .import_memory(&data, ABGR, (2, 2), 8, false)
            .expect("the texture is taken");
        let element = Element::new(
            Id::new(),
            rect(16, 8, 32, 32),
            Draw::Texture(Sampled {
                image,
                src: Rectangle::from_size(Size::from((2.0, 2.0))),
                transform: Transform::Normal,
                content: None,
            }),
        );
        gpu.renderer.upscale = meridian_vulkan::Filter::Nearest;
        gpu.frame(&mut tracker, &[element], 0);
        let pixels = gpu.pixels();
        assert_eq!(at(&pixels, 20, 12), [255, 0, 0, 255]);
        assert_eq!(at(&pixels, 44, 12), [0, 255, 0, 255]);
        assert_eq!(at(&pixels, 20, 36), [0, 0, 255, 255]);
        assert_eq!(at(&pixels, 44, 36), [255, 255, 255, 255]);
        assert_eq!(at(&pixels, 2, 2), [0, 0, 0, 255], "cleared around it");
    }

    #[test]
    fn a_later_frame_draws_only_what_changed_and_keeps_the_rest() {
        let mut gpu = gpu();
        let mut tracker = Tracker::default();
        let (still, moving) = (Id::new(), Id::new());
        let left = solid(still, rect(0, 0, 16, 16), [0.0, 1.0, 0.0, 1.0]);
        gpu.frame(
            &mut tracker,
            &[
                left.clone(),
                solid(moving, rect(32, 0, 8, 8), [1.0, 1.0, 1.0, 1.0]),
            ],
            0,
        );
        // Painted behind the tracker's back: kept unless damage reaches it.
        let mut frame = gpu
            .renderer
            .frame(&gpu.target, (SIZE.0 as u32, SIZE.1 as u32))
            .expect("a frame");
        frame.solid(
            affine(projection(Size::from(SIZE), Transform::Normal)),
            &[[0.0, 40.0, 4.0, 4.0]],
            [1.0, 0.0, 1.0, 1.0],
            false,
        );
        frame.finish().expect("finished");
        gpu.frame(
            &mut tracker,
            &[left, solid(moving, rect(40, 0, 8, 8), [1.0, 1.0, 1.0, 1.0])],
            1,
        );
        let pixels = gpu.pixels();
        assert_eq!(at(&pixels, 1, 41), [255, 0, 255, 255], "outside the damage");
        assert_eq!(at(&pixels, 33, 1), [0, 0, 0, 255], "where it was, cleared");
        assert_eq!(at(&pixels, 41, 1), [255, 255, 255, 255], "where it is");
        assert_eq!(at(&pixels, 1, 1), [0, 255, 0, 255]);
    }

    #[test]
    fn a_changed_texel_damages_exactly_where_it_is_drawn_in_every_transform() {
        let mut gpu = gpu();
        // Four by two, black but for the texel at (3, 0).
        let mut data = vec![0u8; 4 * 2 * 4];
        for pixel in data.chunks_exact_mut(4) {
            pixel[3] = 255;
        }
        data[12..16].copy_from_slice(&[255, 255, 255, 255]);
        let image = gpu
            .renderer
            .import_memory(&data, ABGR, (4, 2), 16, false)
            .expect("the texture is taken");
        let changed = Rectangle::<i32, Buffer>::new((3, 0).into(), (1, 1).into());
        for transform in [
            Transform::Normal,
            Transform::_90,
            Transform::_180,
            Transform::_270,
            Transform::Flipped,
            Transform::Flipped90,
            Transform::Flipped180,
            Transform::Flipped270,
        ] {
            let sampled = Sampled {
                image: image.clone(),
                src: Rectangle::from_size(Size::from((4.0, 2.0))),
                transform,
                content: None,
            };
            let turned = transform.transform_size(Size::<i32, Physical>::from((4, 2)));
            let geometry = Rectangle::new((10, 10).into(), turned);
            let damage = crate::scene::buffer_to_output(&sampled, geometry, changed, 0)
                .expect("the texel lands on the geometry");
            let element = Element::new(Id::new(), geometry, Draw::Texture(sampled));
            let mut tracker = Tracker::default();
            gpu.frame(&mut tracker, &[element], 0);
            let pixels = gpu.pixels();
            let white: Vec<(i32, i32)> = (0..SIZE.1)
                .flat_map(|y| (0..SIZE.0).map(move |x| (x, y)))
                .filter(|&(x, y)| at(&pixels, x, y) == [255, 255, 255, 255])
                .collect();
            assert_eq!(white.len(), 1, "{transform:?}: {white:?}");
            let (x, y) = white[0];
            assert_eq!(damage, rect(x, y, 1, 1), "{transform:?}");
        }
    }

    #[test]
    fn an_effect_draws_its_shape_across_its_space() {
        let mut gpu = gpu();
        let mut tracker = Tracker::default();
        let params = rounded_rect::Params {
            color: [1.0, 1.0, 1.0, 1.0],
            bottom: [1.0, 1.0, 1.0, 1.0],
            shape_size: [32.0, 32.0],
            radii: [16.0; 4],
            ..rounded_rect::Params::default()
        };
        let mut block = vec![0; <rounded_rect::Params as meridian_vulkan::Params>::SIZE];
        params.write(&mut block);
        let element = Element::new(
            Id::new(),
            rect(16, 8, 32, 32),
            Draw::Effect {
                shader: &rounded_rect::SHADER,
                params: Rc::from(block),
                input: Input::Space {
                    src: Rectangle::from_size(Size::from((32.0, 32.0))),
                    size: Size::from((32, 32)),
                },
            },
        );
        gpu.frame(&mut tracker, &[element], 0);
        let pixels = gpu.pixels();
        assert_eq!(at(&pixels, 32, 24), [255, 255, 255, 255], "the middle");
        assert_eq!(at(&pixels, 17, 9), [0, 0, 0, 255], "a rounded corner");
    }
}
