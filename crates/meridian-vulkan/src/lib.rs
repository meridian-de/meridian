//! The GPU through Vulkan: the device a DRM node names, the buffers other
//! processes hand over as dmabufs taken in as images, and the commands
//! that draw and copy on it.

mod commands;
mod device;
mod format;
mod frame;
mod heap;
mod held;
mod image;
mod pipeline;
mod pixels;
mod renderer;
mod shader;
mod sync;

pub(crate) use commands::{Commands, Semaphore, Timeline};
pub use commands::{Pass, Took};
pub use device::{Device, Priority, Queue, VideoDecode, VideoEncode};
pub use format::{Encoding, FOURCCS, Format, Matrix, format_of};
pub use frame::{Affine, Frame};
pub use held::Holding;
pub use image::{Dmabuf, Exported, Plane, color_range, importable, modifiers};
pub(crate) use image::{Host, Image, Imported, Mapped, Views};
pub use pipeline::Standard;
pub use pixels::{Pixels, Row};
pub use renderer::{
    DmabufFormat, Ended, Fenced, Filter, Readback, Region, Renderer, Staged, Stager, Texture,
    UPLOADS, wait_for,
};
pub use shader::{Params, Shader, put, put_mat3};
pub use sync::{
    Access, export_sync_file, import_sync_file, merge_sync_files, set_deadline, signalled_at,
};

pub use ash::vk;

#[derive(Debug, thiserror::Error)]
pub enum VulkanError {
    #[error("there is no Vulkan: {0}")]
    NoVulkan(String),
    #[error("Vulkan has no device for DRM node {0:#x}")]
    NoDevice(u64),
    #[error("Vulkan has no software device")]
    NoSoftware,
    #[error("the GPU lacks {0}")]
    Missing(&'static str),
    #[error("{0} failed: {1}")]
    Call(&'static str, vk::Result),
    #[error("{0} failed: {1}")]
    System(&'static str, std::io::Error),
    #[error("the GPU has no memory for {0}")]
    NoMemory(&'static str),
    #[error("the format {0:#010x} is not one Meridian draws")]
    Format(u32),
    #[error("the GPU does not take a {0:#010x} buffer with modifier {1:#x}")]
    Unimportable(u32, u64),
    #[error("the GPU shares no {0:#010x} image in the modifiers asked for")]
    Unshareable(u32),
    #[error("a dmabuf with {0} planes")]
    Planes(usize),
    #[error("the shader {0} was never registered")]
    UnknownShader(&'static str),
    #[error("{0}")]
    Misuse(&'static str),
    #[error("the pixels cannot be read: {0}")]
    Unreadable(std::io::Error),
    #[error("the GPU cannot make a {0}x{1} image")]
    Size(u32, u32),
}

impl VulkanError {
    /// Whether the Vulkan logical device has been lost.
    pub fn is_device_lost(&self) -> bool {
        matches!(self, Self::Call(_, vk::Result::ERROR_DEVICE_LOST))
    }
}

pub(crate) trait Called<T> {
    fn called(self, what: &'static str) -> Result<T, VulkanError>;
    fn called_on(self, device: &Device, what: &'static str) -> Result<T, VulkanError>;
}

impl<T> Called<T> for Result<T, vk::Result> {
    fn called(self, what: &'static str) -> Result<T, VulkanError> {
        self.map_err(|error| VulkanError::Call(what, error))
    }

    fn called_on(self, device: &Device, what: &'static str) -> Result<T, VulkanError> {
        self.map_err(|error| {
            if error == vk::Result::ERROR_DEVICE_LOST {
                device.mark_lost();
            }
            VulkanError::Call(what, error)
        })
    }
}
