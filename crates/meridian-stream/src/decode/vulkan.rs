//! Decoding on the GPU through Vulkan Video, which nearly every desktop GPU
//! offers. Waited for as it is fed, so nothing has to be polled for.

use std::os::fd::BorrowedFd;

use meridian_video::{gpu::Planes, video_decode::VideoDecoder};
use rustix::event::PollFlags;

use super::{DecodeError, Decoder};

impl Decoder for VideoDecoder {
    fn ready_on(&self) -> Option<BorrowedFd<'_>> {
        None
    }

    fn ready_for(&self) -> PollFlags {
        PollFlags::empty()
    }

    fn feed(&mut self, picture: &[u8]) -> Result<bool, DecodeError> {
        Ok(self.decode(picture)?)
    }

    fn buffers(&self) -> &[Planes] {
        VideoDecoder::buffers(self)
    }

    fn take(&mut self) -> Result<Option<usize>, DecodeError> {
        Ok(VideoDecoder::take(self))
    }

    fn give_back(&mut self, buffer: usize) -> Result<(), DecodeError> {
        VideoDecoder::give_back(self, buffer);
        Ok(())
    }
}
