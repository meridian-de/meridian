//! Frames of the compositor on the GPU: taken in from dmabufs, converted to
//! NV12 by a compute shader and encoded through Vulkan Video.

#[cfg(feature = "audio")]
pub mod audio;
#[cfg(any(feature = "video", feature = "audio"))]
pub mod avcodec;
pub mod clock;
pub mod container;
#[cfg(feature = "video")]
pub mod convert;
#[cfg(feature = "video")]
pub mod cpu;
#[cfg(feature = "video")]
pub mod dav1d;
#[cfg(feature = "video")]
pub mod de265;
#[cfg(feature = "video")]
pub mod decode;
#[cfg(feature = "video")]
pub mod gpu;
#[cfg(feature = "video")]
pub mod h264;
#[cfg(feature = "video")]
pub mod h265;
#[cfg(feature = "video")]
pub mod live;
pub mod mkv;
pub mod mp4;
pub mod nal;
#[cfg(feature = "video")]
pub mod place;
#[cfg(feature = "video")]
pub mod planes;
#[cfg(feature = "video")]
mod quantization;
#[cfg(feature = "streaming")]
pub mod stream;
pub mod subtitles;
#[cfg(feature = "video")]
pub mod video;
#[cfg(feature = "video")]
pub mod video_decode;
#[cfg(feature = "video")]
pub mod vpx;

/// How much is spent on a picture's detail.
#[cfg(feature = "video")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quality {
    High,
    Standard,
}

/// An encoded picture as an MP4 sample.
#[cfg(feature = "video")]
pub struct Encoded {
    pub sample: Vec<u8>,
    pub key: bool,
}
