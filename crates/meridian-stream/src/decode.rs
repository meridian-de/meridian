//! Turning a stream's pictures back into buffers a surface shows, with
//! whatever the machine decodes on.

pub mod v4l2;
mod vulkan;

use std::os::fd::BorrowedFd;

use meridian_video::gpu::{GpuError, Planes};

#[derive(Debug, thiserror::Error)]
pub enum DecodeError {
    #[error("no decoder here takes H.265")]
    NoDecoder,
    #[error(transparent)]
    Gpu(#[from] GpuError),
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

/// What decodes a stream's pictures one at a time, each into one of a set of
/// buffers it keeps for that.
pub trait Decoder {
    /// What polls as ready when there is more to take.
    fn ready_on(&self) -> Option<BorrowedFd<'_>>;

    /// What to poll it for.
    fn ready_for(&self) -> rustix::event::PollFlags;

    /// Decodes a picture, with the parameter sets before it if any. Whether
    /// it took it: it may have no room until a picture has been taken.
    ///
    /// # Errors
    /// When the decoder fails.
    fn feed(&mut self, picture: &[u8]) -> Result<bool, DecodeError>;

    /// The buffers pictures come in, once it knows: until then, nothing is
    /// taken.
    fn buffers(&self) -> &[Planes];

    /// The next buffer holding a decoded picture, if there is one.
    ///
    /// # Errors
    /// When the decoder fails.
    fn take(&mut self) -> Result<Option<usize>, DecodeError>;

    /// Lets a buffer taken be decoded into again.
    ///
    /// # Errors
    /// When the decoder fails.
    fn give_back(&mut self, buffer: usize) -> Result<(), DecodeError>;
}
