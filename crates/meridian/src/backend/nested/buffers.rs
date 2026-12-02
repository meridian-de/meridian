//! The buffers a window on the host is drawn into in turn, each shared
//! with the host from its commit until the host lets go of it.

use std::{fs::File, io, os::fd::OwnedFd};

use gbm::BufferObjectFlags;
use meridian_vulkan::Texture;
use rustix::fs::MemfdFlags;
use wayland_client::protocol::wl_buffer::WlBuffer;

use crate::{backend::gpu::Gpu, dmabuf::Dmabuf};

const MOST: usize = 4;

/// What the buffers of every window are made as.
pub enum Allocation {
    /// On the GPU, drawn into as they are.
    Gpu {
        device: gbm::Device<File>,
        fourcc: u32,
        /// The modifiers both the GPU draws and the host takes.
        modifiers: Vec<u64>,
    },
    /// In memory, as ARGB8888, a frame drawn in software copied in.
    Memory,
}

/// What a window's frame is drawn into and handed over in.
pub enum Picture {
    Dmabuf(Dmabuf),
    Memory(Shared),
}

/// Memory the host reads a frame from, and the texture it is drawn into
/// first; rows `4 * width` bytes apart.
pub struct Shared {
    pub file: OwnedFd,
    pub texture: Texture,
}

impl Allocation {
    fn allocate(&self, gpu: &mut Gpu, (width, height): (u32, u32)) -> io::Result<Picture> {
        match self {
            Self::Gpu {
                device,
                fourcc,
                modifiers,
            } => Dmabuf::allocate(
                device,
                (width, height),
                *fourcc,
                modifiers,
                BufferObjectFlags::RENDERING,
            )
            .map(Picture::Dmabuf),
            Self::Memory => {
                let file = rustix::fs::memfd_create(c"meridian-window", MemfdFlags::CLOEXEC)?;
                rustix::fs::ftruncate(&file, u64::from(width) * u64::from(height) * 4)?;
                let texture = gpu
                    .renderer
                    .create_texture(MEMORY_FOURCC, (width, height), "window on the host")
                    .map_err(io::Error::other)?;
                Ok(Picture::Memory(Shared { file, texture }))
            }
        }
    }
}

/// The format of windows drawn in software: the one every host takes.
pub const MEMORY_FOURCC: u32 = meridian_kms::drm::buffer::DrmFourcc::Argb8888 as u32;

/// A buffer and the host's side of it, which goes with it.
pub struct Slot {
    pub picture: Picture,
    pub buffer: WlBuffer,
    held: bool,
    drawn: u64,
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.buffer.destroy();
    }
}

#[derive(Default)]
pub struct Buffers {
    size: (u32, u32),
    slots: Vec<Slot>,
    retired: Vec<Slot>,
    frames: u64,
}

impl Buffers {
    pub fn new(size: (u32, u32)) -> Self {
        Self {
            size,
            ..Self::default()
        }
    }

    /// A buffer the host does not hold to draw the next frame into, made
    /// with `share` when there is none, and how many frames old what it
    /// holds is: 1 for the last frame, 0 for nothing to build on. The one
    /// holding the most recent frame is taken, so that the least is drawn
    /// again. None when the host holds them all.
    ///
    /// # Errors
    /// When a buffer cannot be made.
    pub fn acquire(
        &mut self,
        gpu: &mut Gpu,
        allocation: &Allocation,
        share: impl FnOnce(&Picture) -> WlBuffer,
    ) -> io::Result<Option<(usize, usize)>> {
        let free = (0..self.slots.len())
            .filter(|&index| !self.slots[index].held)
            .max_by_key(|&index| self.slots[index].drawn);
        if let Some(index) = free {
            let drawn = self.slots[index].drawn;
            let age = if drawn == 0 {
                0
            } else {
                usize::try_from(self.frames + 1 - drawn).unwrap_or(0)
            };
            return Ok(Some((index, age)));
        }
        if self.slots.len() == MOST {
            return Ok(None);
        }
        let picture = allocation.allocate(gpu, self.size)?;
        let buffer = share(&picture);
        self.slots.push(Slot {
            picture,
            buffer,
            held: false,
            drawn: 0,
        });
        Ok(Some((self.slots.len() - 1, 0)))
    }

    pub fn slot(&self, index: usize) -> &Slot {
        &self.slots[index]
    }

    /// The frame drawn into `index` is committed: the host holds it.
    pub fn committed(&mut self, index: usize) {
        self.frames += 1;
        let slot = &mut self.slots[index];
        slot.drawn = self.frames;
        slot.held = true;
    }

    /// The host let go of `buffer`.
    pub fn released(&mut self, buffer: &WlBuffer) {
        if let Some(slot) = self.slots.iter_mut().find(|slot| slot.buffer == *buffer) {
            slot.held = false;
        }
        self.retired.retain(|slot| slot.buffer != *buffer);
    }

    /// Buffers of `size` from now on; those the host holds go once it lets
    /// go of them.
    pub fn resize(&mut self, size: (u32, u32)) {
        if size == self.size {
            return;
        }
        self.size = size;
        let slots = std::mem::take(&mut self.slots);
        self.retired
            .extend(slots.into_iter().filter(|slot| slot.held));
    }

    /// Releases every slot holding textures or dmabufs tied to a lost GPU device.
    pub fn drop_gpu_caches(&mut self) {
        self.slots.clear();
        self.retired.clear();
        self.frames = 0;
    }
}
