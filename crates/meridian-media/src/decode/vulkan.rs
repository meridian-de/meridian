//! Decoding on the GPU through Vulkan Video, which nearly every desktop GPU
//! offers. Waited for as it is fed, so nothing has to be polled for.

use std::os::fd::BorrowedFd;

use rustix::event::PollFlags;

use crate::video_decode::{DecodeStatus, VideoDecoder};

use super::{DecodeBuffers, DecodeError, Decoder, Fed};

impl Decoder for VideoDecoder {
    fn ready_on(&self) -> Option<BorrowedFd<'_>> {
        None
    }

    fn ready_for(&self) -> PollFlags {
        PollFlags::empty()
    }

    fn feed(&mut self, number: u64, picture: &[u8]) -> Result<Fed, DecodeError> {
        Ok(match self.decode(number, picture)? {
            DecodeStatus::Accepted => Fed::Accepted,
            DecodeStatus::Skipped => Fed::Skipped,
            DecodeStatus::Full => Fed::Full,
        })
    }

    fn buffers(&self) -> DecodeBuffers<'_> {
        DecodeBuffers::Dmabuf(VideoDecoder::buffers(self))
    }

    fn take(&mut self) -> Result<Option<(usize, u64)>, DecodeError> {
        Ok(VideoDecoder::take(self))
    }

    fn give_back(&mut self, buffer: usize) -> Result<(), DecodeError> {
        VideoDecoder::give_back(self, buffer);
        Ok(())
    }

    fn flush(&mut self) -> Result<(), DecodeError> {
        VideoDecoder::flush(self);
        Ok(())
    }
}
