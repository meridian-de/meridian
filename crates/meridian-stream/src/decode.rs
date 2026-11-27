//! Turning a stream's pictures back into buffers a surface shows, with
//! whatever the machine decodes on.

pub mod cpu;
pub mod v4l2;
mod vulkan;

use std::os::fd::{BorrowedFd, OwnedFd};

use meridian_video::{
    cpu::CpuError,
    gpu::{GpuError, Planes},
};

/// A shared-memory XRGB8888 buffer holding a decoded picture.
pub struct ShmBuffer {
    pub fd: OwnedFd,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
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
    #[error("{what} on {device}: {error}")]
    Device {
        what: &'static str,
        device: String,
        error: std::io::Error,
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
}
