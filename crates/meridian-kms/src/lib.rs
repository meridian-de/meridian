//! The displays of a GPU through atomic kernel mode setting: its card's
//! connectors, CRTCs and planes, the buffers scanned out and the commits
//! that show them.

mod device;
mod formats;
mod framebuffer;
mod objects;
mod request;
mod swapchain;

pub use device::{Blob, Caps, Card, Device, Flip, Prop, Props};
pub use formats::{Format, MOD_INVALID, MOD_LINEAR, in_formats};
pub use framebuffer::{DmabufPlane, Framebuffer};
pub use objects::{Connector, Crtc, Objects, Plane};
pub use request::{Commit, Request, pair};
pub use swapchain::{Plane as BufferPlane, Slot, Swapchain};

pub use drm;

impl KmsError {
    /// The error number the kernel gave, where it gave one.
    pub fn os_error(&self) -> Option<i32> {
        match self {
            Self::Call(_, error) => error.raw_os_error(),
            Self::Missing(_) | Self::NoProperty(_) => None,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum KmsError {
    #[error("the GPU lacks {0}")]
    Missing(&'static str),
    #[error("the object has no property {0}")]
    NoProperty(String),
    #[error("{0} failed: {1}")]
    Call(&'static str, std::io::Error),
}
