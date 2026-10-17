//! The buffers a window on the host is drawn into in turn, each shared
//! with the host from its commit until the host lets go of it.

use std::{fs::File, io};

use gbm::BufferObjectFlags;
use wayland_client::protocol::wl_buffer::WlBuffer;

use crate::dmabuf::Dmabuf;

const MOST: usize = 4;

/// What the buffers of every window are made as.
pub struct Allocation {
    pub device: gbm::Device<File>,
    pub fourcc: u32,
    /// The modifiers both the GPU draws and the host takes.
    pub modifiers: Vec<u64>,
}

impl Allocation {
    fn allocate(&self, size: (u32, u32)) -> io::Result<Dmabuf> {
        Dmabuf::allocate(
            &self.device,
            size,
            self.fourcc,
            &self.modifiers,
            BufferObjectFlags::RENDERING,
        )
    }
}

/// A buffer and the host's side of it, which goes with it.
pub struct Slot {
    pub dmabuf: Dmabuf,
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
        allocation: &Allocation,
        share: impl FnOnce(&Dmabuf) -> WlBuffer,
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
        let dmabuf = allocation.allocate(self.size)?;
        let buffer = share(&dmabuf);
        self.slots.push(Slot {
            dmabuf,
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
}
