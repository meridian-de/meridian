//! Decoding H.264 on the CPU through openh264 into shared-memory XRGB8888
//! buffers, for clients without hardware decode or linear dmabuf support.

#![expect(unsafe_code, reason = "memfd buffers are mapped with mmap")]

use std::{
    collections::VecDeque,
    io,
    os::fd::{AsRawFd, OwnedFd},
    ptr,
};

use meridian_video::cpu::{Decoded, Openh264Decoder};
use rustix::{
    event::PollFlags,
    fs::{MemfdFlags, ftruncate, memfd_create},
};

use super::{DecodeBuffers, DecodeError, Decoder, Fed, ShmBuffer};

const BUFFERS: usize = 4;

struct Mapped {
    at: *mut u8,
    length: usize,
}

impl Drop for Mapped {
    fn drop(&mut self) {
        // SAFETY: mapped with `self.length` in `CpuDecoder::new`.
        unsafe { libc::munmap(self.at.cast(), self.length) };
    }
}

pub struct CpuDecoder {
    decoder: Openh264Decoder,
    size: (u32, u32),
    buffers: Vec<ShmBuffer>,
    mapped: Vec<Mapped>,
    free: Vec<usize>,
    done: VecDeque<(usize, u64)>,
}

impl CpuDecoder {
    /// Creates an openh264 CPU decoder outputting `size` XRGB8888 shared-memory
    /// buffers.
    ///
    /// # Errors
    /// When openh264 or shared-memory allocation fails.
    pub fn new(size: (u32, u32)) -> Result<Self, DecodeError> {
        let decoder = Openh264Decoder::new()?;
        let stride = size.0.saturating_mul(4);
        let length = (stride as usize).saturating_mul(size.1 as usize).max(4);
        let mut buffers = Vec::with_capacity(BUFFERS);
        let mut mapped = Vec::with_capacity(BUFFERS);
        for _ in 0..BUFFERS {
            let fd: OwnedFd = memfd_create("meridian-stream-cpu", MemfdFlags::CLOEXEC)
                .map_err(|error| failed("creating a shared buffer", io::Error::from(error)))?;
            ftruncate(&fd, length as u64)
                .map_err(|error| failed("sizing a shared buffer", io::Error::from(error)))?;
            // SAFETY: mapping the freshly truncated memfd for `length` bytes.
            let at = unsafe {
                libc::mmap(
                    ptr::null_mut(),
                    length,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_SHARED,
                    fd.as_raw_fd(),
                    0,
                )
            };
            if at == libc::MAP_FAILED {
                return Err(failed(
                    "mapping a shared buffer",
                    io::Error::last_os_error(),
                ));
            }
            mapped.push(Mapped {
                at: at.cast(),
                length,
            });
            buffers.push(ShmBuffer {
                fd,
                width: size.0,
                height: size.1,
                stride,
            });
        }
        Ok(Self {
            decoder,
            size,
            buffers,
            mapped,
            free: (0..BUFFERS).rev().collect(),
            done: VecDeque::new(),
        })
    }
}

fn failed(what: &'static str, error: io::Error) -> DecodeError {
    DecodeError::Device {
        what,
        device: "openh264".to_owned(),
        error,
    }
}

impl Decoder for CpuDecoder {
    fn ready_on(&self) -> Option<std::os::fd::BorrowedFd<'_>> {
        None
    }

    fn ready_for(&self) -> PollFlags {
        PollFlags::empty()
    }

    fn feed(&mut self, number: u64, picture: &[u8]) -> Result<Fed, DecodeError> {
        let Some(index) = self.free.last().copied() else {
            return Ok(Fed::Full);
        };
        let mapped = &self.mapped[index];
        // SAFETY: buffer is in `self.free`, so the compositor is not reading it,
        // and the mapping covers `mapped.length` bytes.
        let target = unsafe { std::slice::from_raw_parts_mut(mapped.at, mapped.length) };
        match self.decoder.decode_bgrx(picture, target, self.size)? {
            Decoded::Ready => {
                self.free.pop();
                self.done.push_back((index, number));
                Ok(Fed::Accepted)
            }
            Decoded::None => Ok(Fed::Skipped),
            Decoded::SizeChanged(..) => Err(DecodeError::SizeChanged),
        }
    }

    fn buffers(&self) -> DecodeBuffers<'_> {
        DecodeBuffers::Shm(&self.buffers)
    }

    fn take(&mut self) -> Result<Option<(usize, u64)>, DecodeError> {
        Ok(self.done.pop_front())
    }

    fn give_back(&mut self, buffer: usize) -> Result<(), DecodeError> {
        self.free.push(buffer);
        Ok(())
    }
}
