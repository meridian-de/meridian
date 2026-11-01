//! Frames of the compositor on the GPU: taken in from dmabufs, converted to
//! NV12 by a compute shader and encoded through Vulkan Video.

pub mod convert;
pub mod gpu;
pub mod nal;
pub mod place;
pub mod video;

/// How much is spent on a picture's detail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quality {
    High,
    Standard,
}

/// An encoded picture as an MP4 sample.
pub struct Encoded {
    pub sample: Vec<u8>,
    pub key: bool,
}
