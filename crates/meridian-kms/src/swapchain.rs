//! The buffers a display's primary plane scans out in turn: drawn into
//! while free, queued for a refresh, shown until the next one replaces it.

use std::os::fd::OwnedFd;

use drm::{
    buffer::{DrmFourcc, DrmModifier},
    control::{Device as _, FbCmd2Flags, framebuffer},
};
use gbm::{BufferObject, BufferObjectFlags};

use crate::{Device, Format, KmsError, MOD_INVALID, framebuffer::close};

const SLOTS: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Free,
    Queued,
    Shown,
}

/// A buffer of the swapchain and the framebuffer it is shown through.
#[derive(Debug)]
pub struct Slot {
    bo: BufferObject<()>,
    framebuffer: framebuffer::Handle,
    state: State,
    drawn: u64,
}

/// A plane of a buffer, as the renderer takes it in.
#[derive(Debug)]
pub struct Plane {
    pub fd: OwnedFd,
    pub offset: u32,
    pub stride: u32,
}

impl Slot {
    pub fn framebuffer(&self) -> framebuffer::Handle {
        self.framebuffer
    }

    /// Its planes, each with a descriptor of its own, to take the buffer in
    /// as a target to draw into.
    ///
    /// # Errors
    /// When the buffer cannot be exported.
    pub fn planes(&self) -> Result<Vec<Plane>, KmsError> {
        (0..self.bo.plane_count().cast_signed())
            .map(|plane| {
                Ok(Plane {
                    fd: self.bo.fd_for_plane(plane).map_err(|error| {
                        KmsError::Call("exporting a buffer", std::io::Error::other(error))
                    })?,
                    offset: self.bo.offset(plane),
                    stride: self.bo.stride_for_plane(plane),
                })
            })
            .collect()
    }
}

#[derive(Debug)]
pub struct Swapchain {
    device: Device,
    size: (u32, u32),
    format: Format,
    slots: Vec<Slot>,
    frames: u64,
}

impl Swapchain {
    /// Buffers of `size` in `fourcc`, laid out in one of `modifiers`, or
    /// as the driver likes without them.
    ///
    /// # Errors
    /// When the buffers cannot be made, or framebuffers for them.
    pub fn new(
        device: &Device,
        size: (u32, u32),
        fourcc: u32,
        modifiers: Option<&[u64]>,
    ) -> Result<Self, KmsError> {
        let code = DrmFourcc::try_from(fourcc)
            .map_err(|_| KmsError::Missing("a fourcc the allocator knows"))?;
        let usage = BufferObjectFlags::SCANOUT | BufferObjectFlags::RENDERING;
        let gbm = device.allocator();
        let mut slots = Vec::with_capacity(SLOTS);
        for _ in 0..SLOTS {
            let bo = match modifiers {
                Some(modifiers) => gbm.create_buffer_object_with_modifiers2::<()>(
                    size.0,
                    size.1,
                    code,
                    modifiers
                        .iter()
                        .map(|&modifier| DrmModifier::from(modifier)),
                    usage,
                ),
                None => gbm.create_buffer_object::<()>(size.0, size.1, code, usage),
            }
            .map_err(|error| KmsError::Call("allocating a display buffer", error))?;
            let flags = match bo.modifier() {
                DrmModifier::Invalid => FbCmd2Flags::empty(),
                _ if device.caps().modifiers => FbCmd2Flags::MODIFIERS,
                _ => return Err(KmsError::Missing("framebuffers with modifiers")),
            };
            let framebuffer = device
                .card()
                .add_planar_framebuffer(&bo, flags)
                .map_err(|error| KmsError::Call("making a framebuffer", error))?;
            slots.push(Slot {
                bo,
                framebuffer,
                state: State::Free,
                drawn: 0,
            });
        }
        let modifier = slots
            .first()
            .map_or(MOD_INVALID, |slot| u64::from(slot.bo.modifier()));
        Ok(Self {
            device: device.clone(),
            size,
            format: Format { fourcc, modifier },
            slots,
            frames: 0,
        })
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// The fourcc of its buffers, and the modifier the allocator gave them.
    pub fn format(&self) -> Format {
        self.format
    }

    pub fn slot(&self, index: usize) -> &Slot {
        &self.slots[index]
    }

    pub fn len(&self) -> usize {
        self.slots.len()
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    /// A free buffer to draw the next frame into, the one holding the most
    /// recent frame so that the least is redrawn, and how many frames old
    /// what it holds is: 1 for the last frame, 0 for nothing to build on.
    pub fn acquire(&self) -> Option<(usize, usize)> {
        let index = (0..self.slots.len())
            .filter(|&index| self.slots[index].state == State::Free)
            .max_by_key(|&index| self.slots[index].drawn)?;
        let drawn = self.slots[index].drawn;
        let age = if drawn == 0 {
            0
        } else {
            usize::try_from(self.frames + 1 - drawn).unwrap_or(0)
        };
        Some((index, age))
    }

    /// The frame drawn into `index` is queued for the next refresh.
    pub fn queue(&mut self, index: usize) {
        self.frames += 1;
        let slot = &mut self.slots[index];
        slot.drawn = self.frames;
        slot.state = State::Queued;
    }

    /// `index` is queued again as it is, still holding the frame it held.
    pub fn queue_kept(&mut self, index: usize) {
        self.slots[index].state = State::Queued;
    }

    /// The frame drawn into `index` was not queued after all; what it holds
    /// is still drawn, a frame on.
    pub fn drawn(&mut self, index: usize) {
        self.frames += 1;
        self.slots[index].drawn = self.frames;
    }

    /// The display shows what was queued: the buffer shown before is free.
    /// A flip that queued none of its buffers leaves the one shown.
    pub fn shown(&mut self) {
        if !self.slots.iter().any(|slot| slot.state == State::Queued) {
            return;
        }
        for slot in &mut self.slots {
            slot.state = match slot.state {
                State::Queued => State::Shown,
                State::Shown | State::Free => State::Free,
            };
        }
    }

    /// What was queued will not be shown, as after a refused commit or the
    /// display taken away: every buffer but the one shown is free.
    pub fn forget_queued(&mut self) {
        for slot in &mut self.slots {
            if slot.state == State::Queued {
                slot.state = State::Free;
            }
        }
    }

    /// What the buffers hold is not to be built on, as when what is drawn
    /// changes color.
    pub fn forget_contents(&mut self) {
        for slot in &mut self.slots {
            slot.drawn = 0;
        }
    }

    /// Another's frames replaced every one of its own on the display, as
    /// after the session was away: every buffer is free.
    pub fn released(&mut self) {
        for slot in &mut self.slots {
            slot.state = State::Free;
        }
    }

    /// Lets go of the framebuffer shown without taking it off the display,
    /// as removing it would, so that what is shown stays for whoever takes
    /// the display next. The rest go as the swapchain does.
    pub fn leave_shown(&mut self) {
        let Some(index) = self
            .slots
            .iter()
            .position(|slot| slot.state == State::Shown)
        else {
            return;
        };
        let slot = self.slots.remove(index);
        if let Err(error) = close(self.device.card(), slot.framebuffer) {
            tracing::warn!("the frame shown goes with Meridian: {error}");
        }
    }

    /// The framebuffer shown now, if any of the swapchain's.
    pub fn shown_framebuffer(&self) -> Option<framebuffer::Handle> {
        self.slots
            .iter()
            .find(|slot| slot.state == State::Shown)
            .map(|slot| slot.framebuffer)
    }
}

impl Drop for Swapchain {
    /// Takes the framebuffers away. Taking away the one shown turns its
    /// plane off, so a swapchain goes only once another's frame replaced
    /// it, or the display is being turned off anyway.
    fn drop(&mut self) {
        for slot in &self.slots {
            if let Err(error) = self.device.card().destroy_framebuffer(slot.framebuffer) {
                tracing::warn!("framebuffer {:?} stays: {error}", slot.framebuffer);
            }
        }
    }
}
