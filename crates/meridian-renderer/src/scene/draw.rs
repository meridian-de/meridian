//! A planned frame drawn on the GPU: each element over its rectangles,
//! bottom first, with the matrices the compositor's shaders were written
//! for, which the GLES renderer they come from gave them.

use glam::{Affine2, Mat3, Vec2, Vec3};
use meridian_vulkan::{
    self as vulkan, Ended, Params, Renderer, Shader, Standard, Texture, VulkanError,
};

use super::{Draw, Drawn, Element, Image, Input, Sampled, Tracker};
use crate::{
    geometry::{Buffer, Physical, Point, Rectangle, Size, Transform},
    gpu::programs::{rounded_rect, rounded_texture},
    rounded::{Radii, uncut_region},
};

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

fn draw_frame<'r>(
    renderer: &'r mut Renderer,
    target: &Texture,
    elements: Vec<Element<Texture>>,
    size: Size<i32, Physical>,
    transform: Transform,
    clear: [f32; 4],
) -> Result<vulkan::Frame<'r>, VulkanError> {
    let mut tracker = Tracker::default();
    let drawn = tracker.frame(elements, size, 0, clear);
    let mut frame = renderer.frame(target, target.size())?;
    draw(&mut frame, &drawn, size, transform, clear)?;
    Ok(frame)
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
    draw_frame(renderer, target, elements, size, transform, clear)?.finish()
}

/// Records `elements`, topmost first, into all of `target` from nothing, as
/// an output `size` large turned by `transform` shows them, cleared to
/// `clear` where no element covers it opaque, batched into the renderer's
/// open submission.
///
/// # Errors
/// When the GPU fails to take a draw.
pub fn record_into(
    renderer: &mut Renderer,
    target: &Texture,
    elements: Vec<Element<Texture>>,
    size: Size<i32, Physical>,
    transform: Transform,
    clear: [f32; 4],
) -> Result<(), VulkanError> {
    draw_frame(renderer, target, elements, size, transform, clear)?.record()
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
) -> Result<(), VulkanError> {
    let (width, height) = target.size();
    let whole = Rectangle::from_size(Size::from((width.cast_signed(), height.cast_signed())));
    pass_over(renderer, shader, params, from, target, &[whole])
}

/// The same pass drawing only `rects` of `target`, the rest of it kept.
/// Recorded into the open run so offscreen blur and filter chains batch
/// with the frame that submits next.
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
) -> Result<(), VulkanError> {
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
    frame.record()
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
        if let Some((color, blend_solid)) = solid_color(&element.draw, element.alpha, blend) {
            let quads = instances(&rects, size, (0, 0));
            frame.solid(affine(projection), &quads, color, blend_solid);
            continue;
        }
        let target = DrawTarget {
            projection,
            matrix: projection
                * Mat3::from_translation(Vec2::new(dst.loc.x as f32, dst.loc.y as f32)),
            size,
            dst,
            alpha: element.alpha,
        };
        draw_textured_or_effect(frame, target, &element.draw, &rects, blend)?;
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct DrawTarget {
    projection: Mat3,
    matrix: Mat3,
    size: Size<i32, Physical>,
    dst: Rectangle<i32, Physical>,
    alpha: f32,
}

fn solid_color(draw: &Draw<Texture>, alpha: f32, blend: bool) -> Option<([f32; 4], bool)> {
    match draw {
        Draw::Solid(color) => {
            let color = color.map(|channel| channel * alpha);
            Some((color, blend && color[3] < 1.0))
        }
        Draw::Effect {
            shader,
            params,
            input: Input::Space { .. },
        } if !blend => {
            let color = solid_rounded_rect(shader, params)?.map(|channel| channel * alpha);
            Some((color, false))
        }
        _ => None,
    }
}

fn local_quads(rects: &[Rectangle<i32, Physical>], dst: Rectangle<i32, Physical>) -> Vec<[f32; 4]> {
    let local: Vec<_> = rects
        .iter()
        .map(|rect| Rectangle::new(rect.loc - dst.loc, rect.size))
        .collect();
    instances(&local, dst.size, (0, 0))
}

fn draw_plain_texture(
    frame: &mut vulkan::Frame<'_>,
    target: DrawTarget,
    sampled: &Sampled<Texture>,
    rects: &[Rectangle<i32, Physical>],
    blend: bool,
) -> Result<(), VulkanError> {
    let quads = local_quads(rects, target.dst);
    if !quads.is_empty() {
        let standard = standard(
            target.matrix,
            sampling_matrix(sampled, target.dst.size),
            target.alpha,
        );
        frame.texture(&sampled.image, standard, &quads, blend)?;
    }
    Ok(())
}

fn draw_effect(
    frame: &mut vulkan::Frame<'_>,
    target: DrawTarget,
    (shader, params, input): (&'static Shader, &[u8], &Input<Texture>),
    rects: &[Rectangle<i32, Physical>],
    blend: bool,
) -> Result<(), VulkanError> {
    if !blend
        && let Input::Texture(sampled) = input
        && plain_rounded_texture(shader, params)
    {
        return draw_plain_texture(frame, target, sampled, rects, false);
    }
    if blend
        && let Input::Texture(sampled) = input
        && let Some(uncut) = rounded_texture_uncut(shader, params, sampled, target.dst)
    {
        return draw_split_rounded_texture(frame, target, shader, params, sampled, rects, uncut);
    }
    if blend
        && let Input::Space { src, size: space } = input
        && let Some(split) = rounded_rect_uncut(shader, params, *src, *space, target.dst)
    {
        return draw_split_rounded_rect(
            frame,
            target,
            split,
            (shader, params),
            (*src, *space),
            rects,
        );
    }
    let quads = local_quads(rects, target.dst);
    if quads.is_empty() {
        return Ok(());
    }
    let (texture, tex_matrix) = match input {
        Input::Texture(sampled) => (
            Some(&sampled.image),
            sampling_matrix(sampled, target.dst.size),
        ),
        Input::Space { src, size } => (
            None,
            texture_matrix(*src, target.dst, *size, Transform::Normal),
        ),
    };
    let standard = standard(target.matrix, tex_matrix, target.alpha);
    frame.effect_block(shader, params, texture, standard, &quads, blend)
}

fn draw_textured_or_effect(
    frame: &mut vulkan::Frame<'_>,
    target: DrawTarget,
    draw: &Draw<Texture>,
    rects: &[Rectangle<i32, Physical>],
    blend: bool,
) -> Result<(), VulkanError> {
    match draw {
        Draw::Solid(_) => unreachable!("drawn above"),
        Draw::Texture(sampled) => draw_plain_texture(frame, target, sampled, rects, blend),
        Draw::Effect {
            shader,
            params,
            input,
        } => draw_effect(frame, target, (shader, params, input), rects, blend),
    }
}

fn draw_split_rounded_texture(
    frame: &mut vulkan::Frame<'_>,
    target: DrawTarget,
    shader: &'static Shader,
    params: &[u8],
    sampled: &Sampled<Texture>,
    rects: &[Rectangle<i32, Physical>],
    uncut: Vec<Rectangle<i32, Physical>>,
) -> Result<(), VulkanError> {
    let shaped = Rectangle::subtract_rects_many(rects.iter().copied(), uncut);
    let plain = Rectangle::subtract_rects_many(rects.iter().copied(), shaped.iter().copied());
    let standard = standard(
        target.matrix,
        sampling_matrix(sampled, target.dst.size),
        target.alpha,
    );
    let plain_quads = local_quads(&plain, target.dst);
    if !plain_quads.is_empty() {
        frame.texture(&sampled.image, standard, &plain_quads, true)?;
    }
    let shaped_quads = local_quads(&shaped, target.dst);
    if !shaped_quads.is_empty() {
        frame.effect_block(
            shader,
            params,
            Some(&sampled.image),
            standard,
            &shaped_quads,
            true,
        )?;
    }
    Ok(())
}

struct SolidSplit {
    color: [f32; 4],
    uncut: Vec<Rectangle<i32, Physical>>,
}

fn draw_split_rounded_rect(
    frame: &mut vulkan::Frame<'_>,
    target: DrawTarget,
    split: SolidSplit,
    (shader, params): (&'static Shader, &[u8]),
    (src, space): (Rectangle<f64, Buffer>, Size<i32, Buffer>),
    rects: &[Rectangle<i32, Physical>],
) -> Result<(), VulkanError> {
    let shaped = Rectangle::subtract_rects_many(rects.iter().copied(), split.uncut);
    let plain = Rectangle::subtract_rects_many(rects.iter().copied(), shaped.iter().copied());
    if !plain.is_empty() {
        let color = split.color.map(|channel| channel * target.alpha);
        let quads = instances(&plain, target.size, (0, 0));
        frame.solid(affine(target.projection), &quads, color, color[3] < 1.0);
    }
    let shaped_quads = local_quads(&shaped, target.dst);
    if !shaped_quads.is_empty() {
        let tex_matrix = texture_matrix(src, target.dst, space, Transform::Normal);
        let standard = standard(target.matrix, tex_matrix, target.alpha);
        frame.effect_block(shader, params, None, standard, &shaped_quads, true)?;
    }
    Ok(())
}

fn read_f32(block: &[u8], offset: usize) -> f32 {
    f32::from_ne_bytes([
        block[offset],
        block[offset + 1],
        block[offset + 2],
        block[offset + 3],
    ])
}

fn read_vec4(block: &[u8], offset: usize) -> [f32; 4] {
    [
        read_f32(block, offset),
        read_f32(block, offset + 4),
        read_f32(block, offset + 8),
        read_f32(block, offset + 12),
    ]
}

fn read_mat3(block: &[u8], offset: usize) -> Mat3 {
    let col = |at| {
        Vec3::new(
            read_f32(block, at),
            read_f32(block, at + 4),
            read_f32(block, at + 8),
        )
    };
    Mat3::from_cols(col(offset), col(offset + 16), col(offset + 32))
}

fn plain_rounded_texture(shader: &Shader, params: &[u8]) -> bool {
    if shader.name != rounded_texture::SHADER.name || params.len() < rounded_texture::Params::SIZE {
        return false;
    }
    read_vec4(params, 80).iter().all(|&width| width <= 0.0)
}

/// Output pixels where a plain SDR `rounded_texture` effect evaluates to full
/// coverage (`1.0`) and full fade (`1.0`), so translucent interior tiles can
/// draw directly through `frame.texture` without running the SDF shader.
fn rounded_texture_uncut(
    shader: &Shader,
    params: &[u8],
    sampled: &Sampled<Texture>,
    dst: Rectangle<i32, Physical>,
) -> Option<Vec<Rectangle<i32, Physical>>> {
    // Snap edges within f32 roundoff of an integer so integer-aligned shapes
    // keep whole boundaries; inset genuinely fractional edges conservatively.
    const SNAP: f64 = 1e-4;
    const EPS: f64 = 1e-3;
    if shader.name != rounded_texture::SHADER.name || params.len() < rounded_texture::Params::SIZE {
        return None;
    }
    let shape_w = f64::from(read_f32(params, 48));
    let shape_h = f64::from(read_f32(params, 52));
    if !shape_w.is_finite() || !shape_h.is_finite() || shape_w <= 0.0 || shape_h <= 0.0 {
        return None;
    }
    let m = read_mat3(params, 0) * sampling_matrix(sampled, dst.size);
    let pure_translation = (m.x_axis - Vec3::X).length() < 1e-3
        && (m.y_axis - Vec3::Y).length() < 1e-3
        && (m.z_axis.z - 1.0).abs() < 1e-3;
    if !pure_translation {
        return None;
    }
    let edge = |value: f64, inset: f64| {
        let rounded = value.round();
        if (value - rounded).abs() < SNAP {
            rounded
        } else {
            value + inset
        }
    };
    let x = f64::from(dst.loc.x) - f64::from(m.z_axis.x);
    let y = f64::from(dst.loc.y) - f64::from(m.z_axis.y);
    let left = edge(x, EPS);
    let top = edge(y, EPS);
    let right = edge(x + shape_w, -EPS);
    let bottom = edge(y + shape_h, -EPS);
    if right <= left || bottom <= top {
        return None;
    }
    let shape = Rectangle::new((left, top).into(), (right - left, bottom - top).into());
    let radii = Radii::from_params(read_vec4(params, 64));
    let fade = read_vec4(params, 80);
    let uncut = uncut_region(shape, radii, fade);
    (!uncut.is_empty()).then_some(uncut)
}

fn rounded_rect_uncut(
    shader: &Shader,
    params: &[u8],
    src: Rectangle<f64, Buffer>,
    space: Size<i32, Buffer>,
    dst: Rectangle<i32, Physical>,
) -> Option<SolidSplit> {
    let color = solid_rounded_rect(shader, params)?;
    if src != Rectangle::from_size(space.to_f64()) {
        return None;
    }
    let shape_w = f64::from(read_f32(params, 40));
    let shape_h = f64::from(read_f32(params, 44));
    if (shape_w - f64::from(dst.size.w)).abs() > 1e-3
        || (shape_h - f64::from(dst.size.h)).abs() > 1e-3
    {
        return None;
    }
    let radii = Radii::from_params(read_vec4(params, 48));
    let uncut = uncut_region(dst.to_f64(), radii, [0.0; 4]);
    (!uncut.is_empty()).then_some(SolidSplit { color, uncut })
}

fn solid_rounded_rect(shader: &Shader, params: &[u8]) -> Option<[f32; 4]> {
    if shader.name != rounded_rect::SHADER.name || params.len() < rounded_rect::Params::SIZE {
        return None;
    }
    if read_f32(params, 64) > 0.5 {
        return None;
    }
    let color = read_vec4(params, 0);
    let bottom = read_vec4(params, 16);
    (color.map(f32::to_bits) == bottom.map(f32::to_bits)).then_some(color)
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
        for pixel in data.as_chunks_mut::<4>().0 {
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

    #[test]
    fn opaque_rounded_rect_fast_path_matches_shader() {
        let rect_params = |bottom, hollow| {
            let params = rounded_rect::Params {
                color: [0.2, 0.4, 0.6, 1.0],
                bottom,
                hollow,
                ..rounded_rect::Params::default()
            };
            let mut block = vec![0; <rounded_rect::Params as meridian_vulkan::Params>::SIZE];
            params.write(&mut block);
            block
        };
        assert_eq!(
            solid_rounded_rect(
                &rounded_rect::SHADER,
                &rect_params([0.2, 0.4, 0.6, 1.0], 0.0),
            ),
            Some([0.2, 0.4, 0.6, 1.0])
        );
        assert_eq!(
            solid_rounded_rect(
                &rounded_rect::SHADER,
                &rect_params([0.8, 0.4, 0.6, 1.0], 0.0),
            ),
            None
        );
        assert_eq!(
            solid_rounded_rect(
                &rounded_rect::SHADER,
                &rect_params([0.2, 0.4, 0.6, 1.0], 1.0),
            ),
            None
        );

        let mut gpu = gpu();
        let mut tracker = Tracker::default();
        let shape = Rectangle::new((4.0, 4.0).into(), (40.0, 32.0).into());
        let with_opaque = crate::rounded::RoundedRect::new(
            Id::new(),
            shape,
            [0.25, 0.5, 0.75, 1.0],
            crate::rounded::Radii::all(8.0),
            1.0,
        )
        .element(crate::geometry::Scale::from(1.0));
        assert!(!with_opaque.opaque.is_empty());
        let mut without_opaque = with_opaque.clone();
        without_opaque.opaque.clear();

        gpu.frame(&mut tracker, &[with_opaque], 0);
        let fast = gpu.pixels();
        let mut tracker_ref = Tracker::default();
        gpu.frame(&mut tracker_ref, &[without_opaque], 0);
        let full = gpu.pixels();
        assert_eq!(fast.len(), full.len());
        let width = SIZE.0.cast_unsigned() as usize;
        for (index, (&a, &b)) in fast.iter().zip(&full).enumerate() {
            let x = (index / 4) % width;
            let y = (index / 4) / width;
            // Straight boundary pixels sit at edge_distance = -0.5 where pow(x^3, 1/3)
            // in coverage.glsl can lose 1 ULP on half-integer colors (127 vs 128).
            assert!(
                a.abs_diff(b) <= 1,
                "pixel ({x}, {y}) channel {}: fast={a} full={b}",
                index % 4
            );
            if (5..43).contains(&x) && (5..35).contains(&y) {
                assert_eq!(a, b, "interior pixel ({x}, {y}) channel {}", index % 4);
            }
        }
    }

    #[test]
    fn opaque_rounded_texture_fast_path_matches_shader() {
        let rounded_params = |fade| {
            let params = rounded_texture::Params {
                fade,
                ..rounded_texture::Params::default()
            };
            let mut block = vec![0; <rounded_texture::Params as meridian_vulkan::Params>::SIZE];
            params.write(&mut block);
            block
        };
        assert!(plain_rounded_texture(
            &rounded_texture::SHADER,
            &rounded_params([0.0; 4]),
        ));
        assert!(!plain_rounded_texture(
            &rounded_texture::SHADER,
            &rounded_params([4.0, 0.0, 0.0, 0.0]),
        ));
        assert!(!plain_rounded_texture(
            &crate::gpu::programs::rounded_texture_converted::SHADER,
            &rounded_params([0.0; 4]),
        ));

        let mut gpu = gpu();
        gpu.renderer
            .register(&rounded_texture::SHADER)
            .expect("rounded_texture registered");
        let mut tex_data = vec![0u8; 40 * 32 * 4];
        for (i, px) in tex_data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            px.copy_from_slice(&[(i % 251) as u8, ((i * 7) % 251) as u8, 200, 255]);
        }
        let image = gpu
            .renderer
            .import_memory(&tex_data, ABGR, (40, 32), 40 * 4, false)
            .expect("texture imported");
        let dst = rect(4, 4, 40, 32);
        let mut tex_fast = Element::new(
            Id::new(),
            dst,
            Draw::Texture(Sampled {
                image,
                src: Rectangle::from_size(Size::from((40.0, 32.0))),
                transform: Transform::Normal,
                content: None,
            }),
        );
        tex_fast.opaque = vec![dst];
        let tex_fast = crate::rounded::rounded_surface(
            tex_fast,
            dst.to_f64(),
            crate::rounded::Radii::all(8.0),
            true,
            false,
            None,
        );
        assert!(!tex_fast.opaque.is_empty());
        let mut tex_full = tex_fast.clone();
        tex_full.opaque.clear();
        let mut t1 = Tracker::default();
        let mut t2 = Tracker::default();
        gpu.frame(&mut t1, &[tex_fast], 0);
        let fast_tex = gpu.pixels();
        gpu.frame(&mut t2, &[tex_full], 0);
        let full_tex = gpu.pixels();
        assert_eq!(fast_tex.len(), full_tex.len());
        for (index, (&a, &b)) in fast_tex.iter().zip(&full_tex).enumerate() {
            assert!(
                a.abs_diff(b) <= 1,
                "rounded_texture mismatch at byte {index}: fast={a} full={b}"
            );
        }
    }

    #[test]
    fn translucent_rounded_texture_split_matches_shader() {
        let mut gpu = gpu();
        gpu.renderer
            .register(&rounded_texture::SHADER)
            .expect("rounded_texture registered");
        let mut tex_data = vec![0u8; 40 * 32 * 4];
        for (i, px) in tex_data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            px.copy_from_slice(&[((i * 3) % 128) as u8, ((i * 5) % 128) as u8, 100, 160]);
        }
        let image = gpu
            .renderer
            .import_memory(&tex_data, ABGR, (40, 32), 40 * 4, false)
            .expect("texture imported");
        let dst = rect(4, 4, 40, 32);
        let shape = Rectangle::new((4.25, 4.0).into(), (39.5, 32.0).into());
        let sampled = Sampled {
            image,
            src: Rectangle::from_size(Size::from((40.0, 32.0))),
            transform: Transform::Normal,
            content: None,
        };
        let draw = crate::rounded::faded(
            sampled.clone(),
            dst,
            Some((shape, Radii::all(6.0))),
            [0.0, 0.0, 4.0, 0.0],
            None,
        );
        let Draw::Effect {
            shader,
            params,
            input: Input::Texture(_),
        } = &draw
        else {
            panic!("expected rounded_texture effect for corner+fade element");
        };
        let uncut = rounded_texture_uncut(shader, params, &sampled, dst)
            .expect("translucent rounded_texture must expose an uncut interior");
        assert!(!uncut.is_empty());

        let bg = Element::new(
            Id::new(),
            rect(0, 0, SIZE.0, SIZE.1),
            Draw::Solid([0.1, 0.2, 0.3, 1.0]),
        );
        let mut elem = Element::new(Id::new(), dst, draw.clone());
        elem.alpha = 0.85;
        let mut t1 = Tracker::default();
        gpu.frame(&mut t1, &[elem.clone(), bg], 0);
        let split_pixels = gpu.pixels();

        let mut frame = gpu
            .renderer
            .frame(
                &gpu.target,
                (SIZE.0.cast_unsigned(), SIZE.1.cast_unsigned()),
            )
            .expect("ref frame");
        let proj = projection(Size::from(SIZE), Transform::Normal);
        let bg_quad = instances(&[rect(0, 0, SIZE.0, SIZE.1)], Size::from(SIZE), (0, 0));
        frame.solid(affine(proj), &bg_quad, [0.1, 0.2, 0.3, 1.0], false);
        let matrix = proj * Mat3::from_translation(Vec2::new(dst.loc.x as f32, dst.loc.y as f32));
        let full_quad = local_quads(&[dst], dst);
        let std_params = standard(matrix, sampling_matrix(&sampled, dst.size), elem.alpha);
        frame
            .effect_block(
                shader,
                params,
                Some(&sampled.image),
                std_params,
                &full_quad,
                true,
            )
            .expect("ref effect");
        frame.finish().expect("ref finish");
        let ref_pixels = gpu.pixels();
        assert_eq!(split_pixels.len(), ref_pixels.len());
        for (index, (&a, &b)) in split_pixels.iter().zip(&ref_pixels).enumerate() {
            assert!(
                a.abs_diff(b) <= 1,
                "translucent rounded_texture mismatch at byte {index}: split={a} ref={b}"
            );
        }
    }

    #[test]
    fn translucent_rounded_rect_split_matches_shader() {
        let mut gpu = gpu();
        let bg = Element::new(
            Id::new(),
            rect(0, 0, SIZE.0, SIZE.1),
            Draw::Solid([0.1, 0.2, 0.3, 1.0]),
        );
        let rect_elem = crate::rounded::RoundedRect::new(
            Id::new(),
            Rectangle::new((6.0, 6.0).into(), (36.0, 28.0).into()),
            [0.2, 0.3, 0.4, 0.6],
            Radii::all(6.0),
            0.8,
        )
        .element(crate::geometry::Scale::from(1.0));
        assert!(rect_elem.opaque.is_empty());
        let mut t2 = Tracker::default();
        gpu.frame(&mut t2, &[rect_elem.clone(), bg], 0);
        let split_rect = gpu.pixels();
        let Draw::Effect {
            shader: rect_shader,
            params: rect_params,
            input: Input::Space { src, size: space },
        } = &rect_elem.draw
        else {
            panic!("expected rounded_rect effect");
        };
        let proj = projection(Size::from(SIZE), Transform::Normal);
        let bg_quad = instances(&[rect(0, 0, SIZE.0, SIZE.1)], Size::from(SIZE), (0, 0));
        let mut frame = gpu
            .renderer
            .frame(
                &gpu.target,
                (SIZE.0.cast_unsigned(), SIZE.1.cast_unsigned()),
            )
            .expect("rect ref frame");
        frame.solid(affine(proj), &bg_quad, [0.1, 0.2, 0.3, 1.0], false);
        let rdst = rect_elem.geometry;
        let rmat = proj * Mat3::from_translation(Vec2::new(rdst.loc.x as f32, rdst.loc.y as f32));
        let rstd = standard(
            rmat,
            texture_matrix(*src, rdst, *space, Transform::Normal),
            rect_elem.alpha,
        );
        frame
            .effect_block(
                rect_shader,
                rect_params,
                None,
                rstd,
                &local_quads(&[rdst], rdst),
                true,
            )
            .expect("rect ref effect");
        frame.finish().expect("rect ref finish");
        let ref_rect = gpu.pixels();
        assert_eq!(split_rect.len(), ref_rect.len());
        for (index, (&a, &b)) in split_rect.iter().zip(&ref_rect).enumerate() {
            assert!(
                a.abs_diff(b) <= 1,
                "translucent rounded_rect mismatch at byte {index}: split={a} ref={b}"
            );
        }
    }

    #[test]
    fn integer_rounded_texture_uncut_keeps_straight_edges_and_rounded_rect_guards_space() {
        let mut gpu = gpu();
        let image = gpu
            .renderer
            .create_texture(ABGR, (40, 32), "tex")
            .expect("tex");
        let dst = rect(4, 4, 40, 32);
        let sampled = Sampled {
            image,
            src: Rectangle::from_size(Size::from((40.0, 32.0))),
            transform: Transform::Normal,
            content: None,
        };
        let draw = crate::rounded::faded(
            sampled.clone(),
            dst,
            Some((dst.to_f64(), Radii::all(6.0))),
            [0.0; 4],
            None,
        );
        let Draw::Effect { shader, params, .. } = &draw else {
            panic!("expected rounded_texture effect");
        };
        let uncut = rounded_texture_uncut(shader, params, &sampled, dst).expect("uncut");
        // Straight edges between corners reach the full integer dst boundaries (x=4..44, y=4..36).
        assert_eq!(uncut.iter().map(|r| r.loc.x).min(), Some(4));
        assert_eq!(uncut.iter().map(|r| r.loc.x + r.size.w).max(), Some(44));
        assert_eq!(uncut.iter().map(|r| r.loc.y).min(), Some(4));
        assert_eq!(uncut.iter().map(|r| r.loc.y + r.size.h).max(), Some(36));

        // Mismatched shape_size or sub-rect Input::Space must refuse the solid split.
        let params = rounded_rect::Params {
            color: [0.2, 0.3, 0.4, 0.6],
            bottom: [0.2, 0.3, 0.4, 0.6],
            shape_size: [20.0, 20.0],
            radii: [4.0; 4],
            ..rounded_rect::Params::default()
        };
        let mut block = vec![0; <rounded_rect::Params as meridian_vulkan::Params>::SIZE];
        params.write(&mut block);
        let unit = Size::from((1, 1));
        let whole = Rectangle::from_size(Size::from((1.0, 1.0)));
        assert!(rounded_rect_uncut(&rounded_rect::SHADER, &block, whole, unit, dst).is_none());
        let matching = rect(0, 0, 20, 20);
        let cropped = Rectangle::new((0.25, 0.0).into(), (0.75, 1.0).into());
        assert!(
            rounded_rect_uncut(&rounded_rect::SHADER, &block, cropped, unit, matching).is_none()
        );
        assert!(rounded_rect_uncut(&rounded_rect::SHADER, &block, whole, unit, matching).is_some());
    }

    #[test]
    fn record_into_matches_draw_into_when_flushed() {
        let mut gpu = gpu();
        let size = Size::from((32, 24));
        let drawn_target = gpu
            .renderer
            .create_texture(ABGR, (32, 24), "draw-into")
            .expect("target");
        let recorded_target = gpu
            .renderer
            .create_texture(ABGR, (32, 24), "record-into")
            .expect("target");
        let elements = vec![Element::new(
            Id::new(),
            rect(4, 4, 20, 12),
            Draw::Solid([0.8, 0.2, 0.4, 1.0]),
        )];
        let clear = [0.1, 0.2, 0.3, 1.0];
        draw_into(
            &mut gpu.renderer,
            &drawn_target,
            elements.clone(),
            size,
            Transform::Normal,
            clear,
        )
        .expect("draw_into");
        record_into(
            &mut gpu.renderer,
            &recorded_target,
            elements,
            size,
            Transform::Normal,
            clear,
        )
        .expect("record_into");
        gpu.renderer.flush().expect("flush");
        let region = Region {
            x: 0,
            y: 0,
            width: 32,
            height: 24,
        };
        let expected = gpu
            .renderer
            .read(&drawn_target, region)
            .expect("read drawn")
            .rgba()
            .expect("drawn copy ends");
        let actual = gpu
            .renderer
            .read(&recorded_target, region)
            .expect("read recorded")
            .rgba()
            .expect("recorded copy ends");
        assert_eq!(actual, expected);
    }
}
