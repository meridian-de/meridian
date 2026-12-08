//! The buffers a display's primary plane scans out in turn: drawn into
//! while free, queued for a refresh, shown until the next one replaces it.

use std::os::fd::OwnedFd;

use drm::{
    buffer::{DrmFourcc, DrmModifier},
    control::{Device as _, FbCmd2Flags, dumbbuffer::DumbBuffer, framebuffer},
};
use gbm::{BufferObject, BufferObjectFlags};

use crate::{Device, Format, KmsError, MOD_INVALID, MOD_LINEAR, framebuffer::close};

/// How many buffers a display goes through: one shown, one queued for the
/// next refresh, and one drawn into meanwhile, which may wait drawn for
/// the refresh after.
const SLOTS: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Free,
    Ahead,
    Queued,
    Shown,
}

#[derive(Debug)]
enum Memory {
    Gpu(BufferObject<()>),
    Dumb(DumbBuffer),
}

/// A buffer of the swapchain and the framebuffer it is shown through.
#[derive(Debug)]
pub struct Slot {
    memory: Memory,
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
    /// When the buffer is in memory, or cannot be exported.
    pub fn planes(&self) -> Result<Vec<Plane>, KmsError> {
        let Memory::Gpu(bo) = &self.memory else {
            return Err(KmsError::Missing("planes of a buffer in memory"));
        };
        (0..bo.plane_count().cast_signed())
            .map(|plane| {
                Ok(Plane {
                    fd: bo.fd_for_plane(plane).map_err(|error| {
                        KmsError::Call("exporting a buffer", std::io::Error::other(error))
                    })?,
                    offset: bo.offset(plane),
                    stride: bo.stride_for_plane(plane),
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
        let gbm = device
            .allocator()
            .ok_or(KmsError::Missing("an allocator on the card"))?;
        Self::new_gpu_slots(device, size, fourcc, |_| {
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
            Ok(Slot {
                memory: Memory::Gpu(bo),
                framebuffer,
                state: State::Free,
                drawn: 0,
            })
        })
    }

    fn new_gpu_slots(
        device: &Device,
        size: (u32, u32),
        fourcc: u32,
        mut make_slot: impl FnMut(usize) -> Result<Slot, KmsError>,
    ) -> Result<Self, KmsError> {
        let mut swapchain = Self {
            device: device.clone(),
            size,
            format: Format {
                fourcc,
                modifier: MOD_INVALID,
            },
            slots: Vec::with_capacity(SLOTS),
            frames: 0,
        };
        for index in 0..SLOTS {
            swapchain.slots.push(make_slot(index)?);
        }
        if let Some(Memory::Gpu(bo)) = swapchain.slots.first().map(|slot| &slot.memory) {
            swapchain.format.modifier = u64::from(bo.modifier());
        }
        Ok(swapchain)
    }

    /// Dumb buffers of `size` in XRGB8888, which every card shows, for
    /// frames drawn in software to be copied into.
    ///
    /// # Errors
    /// When the buffers cannot be made, or framebuffers for them.
    pub fn in_memory(device: &Device, size: (u32, u32)) -> Result<Self, KmsError> {
        let mut swapchain = Self {
            device: device.clone(),
            size,
            format: Format {
                fourcc: DrmFourcc::Xrgb8888 as u32,
                modifier: MOD_LINEAR,
            },
            slots: Vec::with_capacity(SLOTS),
            frames: 0,
        };
        let card = device.card();
        for _ in 0..SLOTS {
            let dumb = card
                .create_dumb_buffer(size, DrmFourcc::Xrgb8888, 32)
                .map_err(|error| KmsError::Call("making a display buffer in memory", error))?;
            let framebuffer = match card.add_framebuffer(&dumb, 24, 32) {
                Ok(framebuffer) => framebuffer,
                Err(error) => {
                    let _ = card.destroy_dumb_buffer(dumb);
                    return Err(KmsError::Call("making a framebuffer", error));
                }
            };
            swapchain.slots.push(Slot {
                memory: Memory::Dumb(dumb),
                framebuffer,
                state: State::Free,
                drawn: 0,
            });
        }
        Ok(swapchain)
    }

    /// Whether its buffers reside in CPU memory (software-written).
    pub fn is_in_memory(&self) -> bool {
        self.slots
            .iter()
            .any(|slot| matches!(slot.memory, Memory::Dumb(_)))
    }

    /// Writes `pixels`, rows of XRGB8888 `width` pixels each, into buffer
    /// `index` at `(x, y)`, as far as they fit.
    ///
    /// # Errors
    /// When the buffer is not in memory, or cannot be mapped.
    pub fn write(
        &mut self,
        index: usize,
        (x, y): (u32, u32),
        width: u32,
        pixels: &[u8],
    ) -> Result<(), KmsError> {
        let Memory::Dumb(dumb) = &mut self.slots[index].memory else {
            return Err(KmsError::Missing("a buffer in memory"));
        };
        if x >= self.size.0 || y >= self.size.1 || width == 0 {
            return Ok(());
        }
        let pitch = drm::buffer::Buffer::pitch(dumb) as usize;
        let mut mapping = self
            .device
            .card()
            .map_dumb_buffer(dumb)
            .map_err(|error| KmsError::Call("mapping a display buffer", error))?;
        copy_rows(&mut mapping, self.size, pitch, (x, y), width, pixels);
        Ok(())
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

    /// The frame drawn into `index` waits for the one queued to be shown,
    /// to be queued then.
    pub fn ahead(&mut self, index: usize) {
        self.frames += 1;
        let slot = &mut self.slots[index];
        slot.drawn = self.frames;
        slot.state = State::Ahead;
    }

    /// The frame drawn ahead is queued.
    pub fn queue_ahead(&mut self) {
        for slot in &mut self.slots {
            if slot.state == State::Ahead {
                slot.state = State::Queued;
            }
        }
    }

    /// The frame drawn ahead will not be queued; what it holds is still
    /// drawn.
    pub fn forget_ahead(&mut self) {
        for slot in &mut self.slots {
            if slot.state == State::Ahead {
                slot.state = State::Free;
            }
        }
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
                State::Ahead => State::Ahead,
                State::Shown | State::Free => State::Free,
            };
        }
    }

    /// What was queued will not be shown, as after a refused commit or the
    /// display taken away: every buffer but the one shown is free.
    pub fn forget_queued(&mut self) {
        for slot in &mut self.slots {
            if matches!(slot.state, State::Queued | State::Ahead) {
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
        // The framebuffer holds the memory of a dumb buffer as long as it is
        // shown.
        if let Memory::Dumb(dumb) = slot.memory {
            let _ = self.device.card().destroy_dumb_buffer(dumb);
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

fn copy_rows(
    mapping: &mut [u8],
    size: (u32, u32),
    pitch: usize,
    (x, y): (u32, u32),
    width: u32,
    pixels: &[u8],
) {
    let columns = width.min(size.0.saturating_sub(x)) as usize;
    let rows = size.1.saturating_sub(y) as usize;
    if width == 0 || columns == 0 || rows == 0 {
        return;
    }
    let (Some(row_bytes), Some(copy_bytes), Some(x_bytes)) = (
        (width as usize).checked_mul(4),
        columns.checked_mul(4),
        (x as usize).checked_mul(4),
    ) else {
        return;
    };
    for (line, row) in pixels.chunks_exact(row_bytes).take(rows).enumerate() {
        let Some(dst) = (y as usize)
            .checked_add(line)
            .and_then(|dst_y| dst_y.checked_mul(pitch))
            .and_then(|row_at| row_at.checked_add(x_bytes))
            .and_then(|at| at.checked_add(copy_bytes).map(|end| at..end))
            .and_then(|range| mapping.get_mut(range))
        else {
            break;
        };
        dst.copy_from_slice(&row[..copy_bytes]);
    }
}

impl Drop for Swapchain {
    /// Takes the framebuffers away. Taking away the one shown turns its
    /// plane off, so a swapchain goes only once another's frame replaced
    /// it, or the display is being turned off anyway.
    fn drop(&mut self) {
        let card = self.device.card();
        for slot in self.slots.drain(..) {
            if let Err(error) = card.destroy_framebuffer(slot.framebuffer) {
                tracing::warn!("framebuffer {:?} stays: {error}", slot.framebuffer);
            }
            if let Memory::Dumb(dumb) = slot.memory
                && let Err(error) = card.destroy_dumb_buffer(dumb)
            {
                tracing::warn!("a display buffer in memory stays: {error}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{fs::File, os::fd::OwnedFd, path::PathBuf};

    use super::*;

    fn test_device() -> Option<Device> {
        let mut cards: Vec<PathBuf> = std::fs::read_dir("/dev/dri")
            .ok()?
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| {
                path.file_name().is_some_and(|name| {
                    let name = name.to_string_lossy();
                    name.starts_with("card") && name[4..].chars().all(|c| c.is_ascii_digit())
                })
            })
            .collect();
        cards.sort();
        let path = cards.into_iter().next()?;
        let file = File::options().read(true).write(true).open(path).ok()?;
        Device::new(OwnedFd::from(file)).ok()
    }

    #[test]
    fn partial_gpu_swapchain_failure_destroys_earlier_framebuffers() {
        let Some(device) = test_device() else {
            return;
        };
        let fourcc = DrmFourcc::Xrgb8888 as u32;
        let gbm = device.allocator().expect("card allocator");
        let mut first_fb = None;

        let result = Swapchain::new_gpu_slots(&device, (64, 64), fourcc, |index| {
            if index > 0 {
                return Err(KmsError::Missing("simulated slot allocation failure"));
            }
            let bo = gbm
                .create_buffer_object::<()>(
                    64,
                    64,
                    DrmFourcc::Xrgb8888,
                    BufferObjectFlags::SCANOUT | BufferObjectFlags::RENDERING,
                )
                .expect("slot 0 bo");
            let flags = match bo.modifier() {
                DrmModifier::Invalid => FbCmd2Flags::empty(),
                _ if device.caps().modifiers => FbCmd2Flags::MODIFIERS,
                _ => FbCmd2Flags::empty(),
            };
            let framebuffer = device
                .card()
                .add_planar_framebuffer(&bo, flags)
                .expect("slot 0 framebuffer");
            first_fb = Some(framebuffer);
            Ok(Slot {
                memory: Memory::Gpu(bo),
                framebuffer,
                state: State::Free,
                drawn: 0,
            })
        });

        assert!(result.is_err());
        let fb0 = first_fb.expect("slot 0 framebuffer was created");
        let leaked = device.card().get_framebuffer(fb0).is_ok();
        if leaked {
            let _ = device.card().destroy_framebuffer(fb0);
        }
        assert!(
            !leaked,
            "partial Swapchain::new failure leaked slot 0 DRM framebuffer"
        );
    }

    #[test]
    fn write_with_zero_width_returns_ok() {
        let Some(device) = test_device() else {
            return;
        };
        let mut swapchain = Swapchain::in_memory(&device, (64, 64)).expect("in-memory swapchain");
        swapchain
            .write(0, (0, 0), 0, &[])
            .expect("zero-width write is a no-op");
    }

    #[test]
    fn write_past_right_edge_returns_ok() {
        let Some(device) = test_device() else {
            return;
        };
        let mut swapchain = Swapchain::in_memory(&device, (64, 64)).expect("in-memory swapchain");
        swapchain
            .write(0, (10_000, 0), 4, &[0xAA; 16])
            .expect("out-of-bounds x write is a no-op");
    }

    #[test]
    fn copy_rows_handles_empty_out_of_bounds_and_clipped_writes() {
        let mut mapping = vec![0u8; 4 * 16];
        copy_rows(&mut mapping, (4, 4), 16, (0, 0), 0, &[]);
        copy_rows(&mut mapping, (4, 4), 16, (100, 0), 2, &[0xFF; 8]);
        copy_rows(&mut mapping, (4, 4), 16, (4, 3), 2, &[0xFF; 8]);
        copy_rows(&mut mapping, (4, 4), 16, (0, 4), 2, &[0xFF; 8]);
        assert!(mapping.iter().all(|&byte| byte == 0));

        let pixels = [
            1, 2, 3, 4, 5, 6, 7, 8, 9, 9, 9, 9, 11, 12, 13, 14, 15, 16, 17, 18, 9, 9, 9, 9,
        ];
        copy_rows(&mut mapping, (4, 4), 16, (2, 1), 3, &pixels);
        assert_eq!(&mapping[16 + 8..16 + 16], &[1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(&mapping[32 + 8..32 + 16], &[11, 12, 13, 14, 15, 16, 17, 18]);
        assert_eq!(&mapping[0..16], &[0; 16]);
        assert_eq!(&mapping[48..64], &[0; 16]);
    }
}
