//! The renderer outputs are drawn with, Vulkan, and the compositor's
//! shaders on it.

use meridian_vulkan::{self as vulkan, Region, Renderer, Texture, VulkanError, vk};
use smithay::{
    backend::allocator::{
        Buffer as _, Format, Fourcc, Modifier, dmabuf::Dmabuf, format::FormatSet,
    },
    utils::{Physical, Rectangle},
};

use crate::control::Image;

/// The compositor's shaders, put together and compiled by build.rs.
pub mod programs {
    include!(concat!(env!("OUT_DIR"), "/shaders/programs.rs"));
}

/// Opens the GPU with render node `node` and makes the compositor's shaders
/// known to it, checked by the validation layers when `validate`.
///
/// # Errors
/// When the GPU has no Vulkan 1.3 Meridian can draw with, or refuses a
/// shader.
pub fn open(node: u64, validate: bool) -> Result<Renderer, VulkanError> {
    let device = vulkan::Device::open(node, validate)?;
    let renderer = Renderer::new(&device)?;
    for shader in programs::ALL {
        renderer.register(shader)?;
    }
    Ok(renderer)
}

/// The formats and modifiers of dmabufs the GPU draws from, or with
/// `drawn` into.
pub fn dmabuf_formats(renderer: &Renderer, drawn: bool) -> FormatSet {
    let usage = if drawn {
        vk::ImageUsageFlags::COLOR_ATTACHMENT
    } else {
        vk::ImageUsageFlags::SAMPLED
    };
    renderer
        .dmabuf_formats(usage)
        .into_iter()
        .filter_map(|format| {
            Some(Format {
                code: Fourcc::try_from(format.fourcc).ok()?,
                modifier: Modifier::from(format.modifier),
            })
        })
        .collect()
}

/// Takes a dmabuf in, to draw from or, with `target`, into.
///
/// # Errors
/// When the GPU does not take it.
pub fn import_dmabuf(
    renderer: &mut Renderer,
    dmabuf: &Dmabuf,
    target: bool,
) -> Result<Texture, VulkanError> {
    let planes: Vec<vulkan::Plane<'_>> = dmabuf
        .handles()
        .zip(dmabuf.offsets())
        .zip(dmabuf.strides())
        .map(|((fd, offset), stride)| vulkan::Plane { fd, offset, stride })
        .collect();
    let format = dmabuf.format();
    let size = dmabuf.size();
    renderer.import_dmabuf(
        &vulkan::Dmabuf {
            width: size.w.max(0).cast_unsigned(),
            height: size.h.max(0).cast_unsigned(),
            fourcc: format.code as u32,
            modifier: format.modifier.into(),
            planes: &planes,
        },
        dmabuf.y_inverted(),
        target,
    )
}

/// A texture of the GPU's own, `size` large, in 8-bit RGBA.
///
/// # Errors
/// When the GPU has no memory for it.
pub fn texture(
    renderer: &mut Renderer,
    (width, height): (i32, i32),
) -> Result<Texture, VulkanError> {
    texture_of(renderer, Fourcc::Abgr8888, (width, height))
}

/// A texture of the GPU's own, `size` large, in `fourcc`.
///
/// # Errors
/// When the GPU has no memory for it.
pub fn texture_of(
    renderer: &mut Renderer,
    fourcc: Fourcc,
    (width, height): (i32, i32),
) -> Result<Texture, VulkanError> {
    renderer.create_texture(
        fourcc as u32,
        (width.max(1).cast_unsigned(), height.max(1).cast_unsigned()),
    )
}

/// The pixels of `region` of `texture`, rows top first, once the GPU has
/// drawn it.
///
/// # Errors
/// When the texture cannot be read back, or the GPU fails.
pub fn read(
    renderer: &mut Renderer,
    texture: &Texture,
    region: Rectangle<i32, Physical>,
) -> Result<Image, VulkanError> {
    let readback = renderer.read(
        texture,
        Region {
            x: region.loc.x.max(0).cast_unsigned(),
            y: region.loc.y.max(0).cast_unsigned(),
            width: region.size.w.max(0).cast_unsigned(),
            height: region.size.h.max(0).cast_unsigned(),
        },
    )?;
    let (width, height) = readback.size();
    Ok(Image {
        width,
        height,
        pixels: readback.rgba()?,
    })
}
