//! Frames of the compositor on the GPU: taken in from dmabufs, converted to
//! NV12 by a compute shader and encoded through Vulkan Video.

#[cfg(feature = "audio")]
pub mod audio;
pub mod avcodec;
pub mod container;
pub mod convert;
pub mod cpu;
pub mod dav1d;
pub mod de265;
pub mod decode;
pub mod gpu;
pub mod h264;
pub mod h265;
pub mod live;
pub mod mkv;
pub mod mp4;
pub mod nal;
pub mod place;
pub mod planes;
mod quantization;
pub mod video;
pub mod video_decode;
pub mod vpx;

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
