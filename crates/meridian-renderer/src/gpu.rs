//! Opening the GPU with the renderer's shaders, and the textures and
//! pictures it draws into.

use drm_fourcc::DrmFourcc;
use meridian_vulkan::{self as vulkan, Renderer, Texture, VulkanError};

/// The renderer's shaders, put together and compiled by build.rs.
pub mod programs {
    include!(concat!(env!("OUT_DIR"), "/shaders/programs.rs"));
}

/// Opens the GPU with render node `node`, or the software device, and
/// makes the renderer's shaders known to it, checked by the validation
/// layers when `validate`.
///
/// # Errors
/// When neither has Vulkan 1.3 Meridian can draw with, or one refuses a
/// shader.
pub fn open(node: Option<u64>, validate: bool) -> Result<Renderer, VulkanError> {
    let device = vulkan::Device::open(node, validate)?;
    let renderer = Renderer::new(&device)?;
    for shader in programs::ALL {
        renderer.register(shader)?;
    }
    Ok(renderer)
}

/// A texture of the GPU's own for `what`, `size` large, in 8-bit RGBA.
///
/// # Errors
/// When the GPU has no memory for it.
pub fn texture(
    renderer: &mut Renderer,
    what: &'static str,
    (width, height): (i32, i32),
) -> Result<Texture, VulkanError> {
    texture_of(renderer, what, DrmFourcc::Abgr8888, (width, height))
}

/// A texture of the GPU's own for `what`, `size` large, in `fourcc`.
///
/// # Errors
/// When the GPU has no memory for it.
pub fn texture_of(
    renderer: &mut Renderer,
    what: &'static str,
    fourcc: DrmFourcc,
    (width, height): (i32, i32),
) -> Result<Texture, VulkanError> {
    renderer.create_texture(
        fourcc as u32,
        (width.max(1).cast_unsigned(), height.max(1).cast_unsigned()),
        what,
    )
}

/// A picture as [`picture_of`] makes, in 8-bit RGBA.
///
/// # Errors
/// When the GPU has no memory for it.
pub fn picture(
    renderer: &mut Renderer,
    what: &'static str,
    (width, height): (i32, i32),
) -> Result<Texture, VulkanError> {
    picture_of(renderer, what, DrmFourcc::Abgr8888, (width, height))
}

/// A texture as [`texture_of`] makes, for a picture of what is shown that
/// comes and goes with it, in memory kept for the pictures after it.
///
/// # Errors
/// When the GPU has no memory for it.
pub fn picture_of(
    renderer: &mut Renderer,
    what: &'static str,
    fourcc: DrmFourcc,
    (width, height): (i32, i32),
) -> Result<Texture, VulkanError> {
    renderer.create_picture(
        fourcc as u32,
        (width.max(1).cast_unsigned(), height.max(1).cast_unsigned()),
        what,
    )
}

/// What tests draw with.
#[cfg(test)]
pub mod testing {
    use std::path::PathBuf;

    use meridian_vulkan::{Region, Renderer, Texture, VulkanError};

    use crate::geometry::{Physical, Rectangle};

    /// Pixels read back, rows top first, four bytes each.
    pub struct Image {
        pub width: u32,
        pub height: u32,
        pub pixels: Vec<u8>,
    }

    /// The pixels of `region` of `texture` once the GPU has drawn it.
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

    /// The GPU tests draw on.
    pub struct Gpu {
        pub renderer: Renderer,
    }

    impl Gpu {
        /// The GPU whose render node comes first by name, in software
        /// without one, with the shaders known to it and checked by the
        /// validation layers when `MERIDIAN_VULKAN_VALIDATION` is set.
        ///
        /// # Errors
        /// When neither has Vulkan 1.3, or one refuses a shader.
        pub fn any() -> Result<Self, VulkanError> {
            let validate = std::env::var_os("MERIDIAN_VULKAN_VALIDATION").is_some();
            let node = first_render_node().map(|(_, device)| device);
            Ok(Self {
                renderer: super::open(node, validate)?,
            })
        }
    }

    /// The render node tests run on. Where `MERIDIAN_TESTS_WITHOUT_GPU` is
    /// set and there is none, none: they draw in software, and what only a
    /// GPU does goes untested. Elsewhere a missing one fails the test.
    ///
    /// # Panics
    /// Where there is no render node and the tests are not told to run
    /// without one.
    pub fn test_node() -> Option<PathBuf> {
        let node = first_render_node().map(|(path, _)| path);
        assert!(
            node.is_some() || std::env::var_os("MERIDIAN_TESTS_WITHOUT_GPU").is_some(),
            "no render node; MERIDIAN_TESTS_WITHOUT_GPU=1 runs the tests in software"
        );
        node
    }

    fn first_render_node() -> Option<(PathBuf, u64)> {
        let mut paths: Vec<_> = std::fs::read_dir("/dev/dri")
            .ok()?
            .filter_map(|entry| Some(entry.ok()?.path()))
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("renderD"))
            })
            .collect();
        paths.sort();
        paths.into_iter().find_map(|path| {
            let stat = rustix::fs::stat(&path).ok()?;
            (rustix::fs::FileType::from_raw_mode(stat.st_mode)
                == rustix::fs::FileType::CharacterDevice)
                .then_some((path, stat.st_rdev))
        })
    }
}
