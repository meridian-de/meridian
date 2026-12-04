//! Turning encoded H.264 and H.265 pictures back into buffers a surface or
//! widget shows, with whichever backend the machine offers (V4L2 M2M, Vulkan
//! Video, or CPU via openh264 / libde265).

pub mod cpu;
pub mod v4l2;
mod vulkan;

use std::{
    io,
    os::fd::{AsFd, BorrowedFd, OwnedFd},
};

use crate::{
    avcodec::AvcodecError,
    cpu::CpuError,
    dav1d::Dav1dError,
    de265::De265Error,
    gpu::{GpuError, Planes},
    nal::Codec,
    vpx::VpxError,
};

/// Video codecs supported by playback containers and realtime call streams.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VideoCodec {
    H264,
    H265,
    Vp8,
    Vp9,
    Av1,
}

impl VideoCodec {
    /// Returns the NAL-based [`Codec`] for H.264 and H.265, or `None` for VP8/VP9/AV1.
    #[must_use]
    pub const fn as_nal_codec(self) -> Option<Codec> {
        match self {
            Self::H264 => Some(Codec::H264),
            Self::H265 => Some(Codec::H265),
            Self::Vp8 | Self::Vp9 | Self::Av1 => None,
        }
    }
}

impl From<Codec> for VideoCodec {
    fn from(codec: Codec) -> Self {
        match codec {
            Codec::H264 => Self::H264,
            Codec::H265 => Self::H265,
        }
    }
}

/// A shared-memory XRGB8888 (BGRX in memory) buffer holding a decoded picture.
pub struct ShmBuffer {
    pub fd: OwnedFd,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
}

impl ShmBuffer {
    /// Reads the buffer's XRGB8888 rows starting at offset 0 into `dst`.
    ///
    /// # Errors
    /// When `dst` is shorter than `stride * height` or `pread` fails.
    pub fn read_into(&self, dst: &mut [u8]) -> io::Result<()> {
        let total = (self.stride as usize)
            .checked_mul(self.height as usize)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "buffer size overflow"))?;
        if dst.len() < total {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "destination slice smaller than decoded frame",
            ));
        }
        let mut offset = 0usize;
        while offset < total {
            let read = rustix::io::pread(self.fd.as_fd(), &mut dst[offset..total], offset as u64)
                .map_err(io::Error::from)?;
            if read == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "short read from decoded shm buffer",
                ));
            }
            offset += read;
        }
        Ok(())
    }
}

/// The buffers a decoder decodes into.
#[derive(Clone, Copy)]
pub enum DecodeBuffers<'a> {
    Dmabuf(&'a [Planes]),
    Shm(&'a [ShmBuffer]),
}

#[derive(Debug, thiserror::Error)]
pub enum DecodeError {
    #[error("no decoder here takes this stream")]
    NoDecoder,
    #[error(transparent)]
    Gpu(#[from] GpuError),
    #[error(transparent)]
    Cpu(#[from] CpuError),
    #[error(transparent)]
    Avcodec(#[from] AvcodecError),
    #[error(transparent)]
    De265(#[from] De265Error),
    #[error(transparent)]
    Dav1d(#[from] Dav1dError),
    #[error(transparent)]
    Vpx(#[from] VpxError),
    #[error("{what} on {device}: {error}")]
    Device {
        what: &'static str,
        device: String,
        error: io::Error,
    },
    #[error("a picture of {0} bytes does not fit the decoder's {1}")]
    TooLarge(usize, usize),
    #[error("the stream changed size, which a decoder here cannot follow yet")]
    SizeChanged,
}

/// What happened when a picture was fed to a [`Decoder`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fed {
    /// Accepted into the decoder; its number will come back from [`Decoder::take`].
    Accepted,
    /// Dropped without producing output (e.g. awaiting a keyframe after loss).
    Skipped,
    /// Input queue is full; caller should retry after taking decoded output.
    Full,
}

/// What decodes a stream's pictures one at a time, each into one of a set of
/// buffers it keeps for that.
pub trait Decoder {
    /// What polls as ready when there is more to take.
    fn ready_on(&self) -> Option<BorrowedFd<'_>>;

    /// What to poll it for.
    fn ready_for(&self) -> rustix::event::PollFlags;

    /// Decodes picture `number`, with the parameter sets before it if any.
    ///
    /// # Errors
    /// When the decoder fails.
    fn feed(&mut self, number: u64, picture: &[u8]) -> Result<Fed, DecodeError>;

    /// The buffers pictures come in, once it knows: until then, nothing is
    /// taken.
    fn buffers(&self) -> DecodeBuffers<'_>;

    /// The next buffer holding a decoded picture and its picture number, if
    /// there is one.
    ///
    /// # Errors
    /// When the decoder fails.
    fn take(&mut self) -> Result<Option<(usize, u64)>, DecodeError>;

    /// Lets a buffer taken be decoded into again.
    ///
    /// # Errors
    /// When the decoder fails.
    fn give_back(&mut self, buffer: usize) -> Result<(), DecodeError>;

    /// Signals end of input so buffered reordered pictures can be drained via
    /// [`Decoder::take`].
    ///
    /// # Errors
    /// When the decoder refuses the drain request.
    fn flush(&mut self) -> Result<(), DecodeError> {
        Ok(())
    }
}
