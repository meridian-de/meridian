//! The GPU through Vulkan: the device a DRM node names, the buffers other
//! processes hand over as dmabufs taken in as images, and the commands
//! that draw and copy on it.

mod commands;
mod device;
mod format;
mod image;
mod sync;

pub use commands::{Commands, Semaphore};
pub use device::{Device, Queue};
pub use format::{Format, format_of};
pub use image::{Dmabuf, Image, Imported, Plane, Readable, color_range, importable, modifiers};
pub use sync::{Access, export_sync_file, import_sync_file};

use ash::vk;

#[derive(Debug, thiserror::Error)]
pub enum VulkanError {
    #[error("there is no Vulkan: {0}")]
    NoVulkan(String),
    #[error("Vulkan has no device for DRM node {0:#x}")]
    NoDevice(u64),
    #[error("the GPU lacks {0}")]
    Missing(&'static str),
    #[error("{0} failed: {1}")]
    Call(&'static str, vk::Result),
    #[error("the GPU has no memory for {0}")]
    NoMemory(&'static str),
    #[error("the format {0:#010x} is not one Meridian draws")]
    Format(u32),
    #[error("the GPU does not take a {0:#010x} buffer with modifier {1:#x}")]
    Unimportable(u32, u64),
    #[error("a dmabuf with {0} planes")]
    Planes(usize),
    #[error("the GPU cannot make a {0}x{1} image")]
    Size(u32, u32),
}

pub(crate) trait Called<T> {
    fn called(self, what: &'static str) -> Result<T, VulkanError>;
}

impl<T> Called<T> for Result<T, vk::Result> {
    fn called(self, what: &'static str) -> Result<T, VulkanError> {
        self.map_err(|error| VulkanError::Call(what, error))
    }
}
