//! The renderer outputs are drawn with, the compositor's own shaders on
//! it, and the client buffers it takes in.

use std::os::fd::AsFd;

use meridian_kms::Format;
use meridian_vulkan::{self as vulkan, Region, Renderer, Texture, VulkanError, vk};

pub use meridian_renderer::gpu::{texture, texture_of};

use crate::{
    control::Image,
    dmabuf::Dmabuf,
    geometry::{Physical, Rectangle},
};

/// The renderer's shaders and the compositor's own, put together and
/// compiled by build.rs.
pub mod programs {
    pub use meridian_renderer::gpu::programs::*;

    include!(concat!(env!("OUT_DIR"), "/shaders/programs.rs"));
}

/// Opens the GPU with render node `node`, or the software device, its
/// work ahead of apps' where the kernel grants it, and makes the
/// renderer's shaders and the compositor's known to it, checked by the
/// validation layers when `validate`.
///
/// # Errors
/// When neither has Vulkan 1.3 Meridian can draw with, or one refuses a
/// shader.
pub fn open(node: Option<u64>, validate: bool) -> Result<Renderer, VulkanError> {
    let device = meridian_realtime::capabilities::with_sys_nice(|| {
        vulkan::Device::open(node, vulkan::Priority::High, validate)
    })?;
    let renderer = meridian_renderer::gpu::renderer_on(&device)?;
    for shader in programs::ALL {
        renderer.register(shader)?;
    }
    Ok(renderer)
}

/// The formats and modifiers of dmabufs the GPU draws from, or with
/// `drawn` into.
pub fn dmabuf_formats(renderer: &Renderer, drawn: bool) -> Vec<Format> {
    let usage = if drawn {
        vk::ImageUsageFlags::COLOR_ATTACHMENT
    } else {
        vk::ImageUsageFlags::SAMPLED
    };
    renderer
        .dmabuf_formats(usage)
        .into_iter()
        .map(|format| Format {
            fourcc: format.fourcc,
            modifier: format.modifier,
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
    import_encoded(renderer, dmabuf, target, vulkan::Encoding::default())
}

/// As [`import_dmabuf`], for a buffer that says how its colors are held.
///
/// # Errors
/// When the GPU does not take the buffer.
pub fn import_encoded(
    renderer: &mut Renderer,
    dmabuf: &Dmabuf,
    target: bool,
    encoding: vulkan::Encoding,
) -> Result<Texture, VulkanError> {
    let planes: Vec<vulkan::Plane<'_>> = dmabuf
        .planes()
        .iter()
        .map(|plane| vulkan::Plane {
            fd: plane.fd.as_fd(),
            offset: plane.offset,
            stride: plane.stride,
        })
        .collect();
    let format = dmabuf.format();
    let size = dmabuf.size();
    renderer.import_dmabuf(
        &vulkan::Dmabuf {
            width: size.w.max(0).cast_unsigned(),
            height: size.h.max(0).cast_unsigned(),
            fourcc: format.fourcc,
            modifier: format.modifier,
            planes: &planes,
            encoding,
        },
        dmabuf.y_inverted(),
        target,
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
