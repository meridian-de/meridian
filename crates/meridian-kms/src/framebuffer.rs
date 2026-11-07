//! Framebuffers of buffers made elsewhere, as a client's dmabuf put on a
//! plane as it is.

use std::{
    cell::Cell,
    os::fd::{AsFd, AsRawFd, BorrowedFd},
    sync::Arc,
};

use drm::{
    buffer::{self, DrmFourcc, DrmModifier, PlanarBuffer},
    control::{Device as _, FbCmd2Flags, framebuffer},
};

use crate::{Card, Device, KmsError, MOD_INVALID};

/// A plane of a dmabuf: its descriptor, and where its pixels are in it.
#[derive(Debug, Clone, Copy)]
pub struct DmabufPlane<'a> {
    pub fd: BorrowedFd<'a>,
    pub offset: u32,
    pub stride: u32,
}

#[cfg_attr(
    target_env = "musl",
    expect(
        clippy::cast_possible_wrap,
        reason = "musl takes the request as an int, of which the kernel reads the 32 bits"
    )
)]
const CLOSEFB: libc::Ioctl = 0xC008_64D0_u32 as libc::Ioctl;

#[expect(unsafe_code, reason = "the framebuffer is closed by ioctl")]
pub(crate) fn close(card: &Card, handle: framebuffer::Handle) -> std::io::Result<()> {
    let mut closing = drm_ffi::drm_sys::drm_mode_closefb {
        fb_id: u32::from(handle),
        pad: 0,
    };
    // SAFETY: CLOSEFB reads a `struct drm_mode_closefb` from `closing`, on
    // a descriptor open for the card the framebuffer was made on.
    let closed = unsafe { libc::ioctl(card.as_fd().as_raw_fd(), CLOSEFB, &raw mut closing) };
    if closed < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// A framebuffer of Meridian's, taken away once dropped. Taking away one
/// shown turns its plane off, so it goes only once another replaced it, or
/// is let go of as it is shown.
#[derive(Debug)]
pub struct Framebuffer {
    card: Arc<Card>,
    handle: framebuffer::Handle,
    left: Cell<bool>,
}

impl Framebuffer {
    pub fn handle(&self) -> framebuffer::Handle {
        self.handle
    }

    /// Lets go of it without taking it off the plane showing it, for
    /// whoever takes the display next to find it shown.
    pub fn leave(&self) {
        if self.left.replace(true) {
            return;
        }
        if let Err(error) = close(&self.card, self.handle) {
            tracing::warn!("the buffer shown goes with Meridian: {error}");
        }
    }
}

impl Drop for Framebuffer {
    fn drop(&mut self) {
        if self.left.get() {
            return;
        }
        if let Err(error) = self.card.destroy_framebuffer(self.handle) {
            tracing::warn!("framebuffer {:?} stays: {error}", self.handle);
        }
    }
}

struct Described {
    size: (u32, u32),
    format: DrmFourcc,
    modifier: Option<DrmModifier>,
    pitches: [u32; 4],
    handles: [Option<buffer::Handle>; 4],
    offsets: [u32; 4],
}

impl PlanarBuffer for Described {
    fn size(&self) -> (u32, u32) {
        self.size
    }

    fn format(&self) -> DrmFourcc {
        self.format
    }

    fn modifier(&self) -> Option<DrmModifier> {
        self.modifier
    }

    fn pitches(&self) -> [u32; 4] {
        self.pitches
    }

    fn handles(&self) -> [Option<buffer::Handle>; 4] {
        self.handles
    }

    fn offsets(&self) -> [u32; 4] {
        self.offsets
    }
}

impl Device {
    /// A framebuffer of a dmabuf of `size`, `fourcc` and `modifier` laid
    /// out in `planes`.
    ///
    /// # Errors
    /// When the card cannot take the buffer in, or show it.
    pub fn framebuffer(
        &self,
        size: (u32, u32),
        fourcc: u32,
        modifier: u64,
        planes: &[DmabufPlane<'_>],
    ) -> Result<Framebuffer, KmsError> {
        if planes.is_empty() || planes.len() > 4 {
            return Err(KmsError::Missing("a buffer of one to four planes"));
        }
        let format = DrmFourcc::try_from(fourcc)
            .map_err(|_| KmsError::Missing("a fourcc the card knows"))?;
        let card = self.importing()?;
        let mut described = Described {
            size,
            format,
            modifier: (modifier != MOD_INVALID).then(|| DrmModifier::from(modifier)),
            pitches: [0; 4],
            handles: [None; 4],
            offsets: [0; 4],
        };
        let flags = match described.modifier {
            None => FbCmd2Flags::empty(),
            Some(_) if self.caps().modifiers => FbCmd2Flags::MODIFIERS,
            Some(_) => return Err(KmsError::Missing("framebuffers with modifiers")),
        };
        let mut handles = Vec::with_capacity(planes.len());
        let mut imported = Ok(());
        for (index, plane) in planes.iter().enumerate() {
            match card.prime_fd_to_buffer(plane.fd) {
                Ok(handle) => {
                    // Planes in one descriptor share a handle, closed once.
                    if !handles.contains(&handle) {
                        handles.push(handle);
                    }
                    described.handles[index] = Some(handle);
                    described.pitches[index] = plane.stride;
                    described.offsets[index] = plane.offset;
                }
                Err(error) => {
                    imported = Err(KmsError::Call("taking a dmabuf in", error));
                    break;
                }
            }
        }
        let made = imported.and_then(|()| {
            card.add_planar_framebuffer(&described, flags)
                .map_err(|error| KmsError::Call("making a framebuffer", error))
        });
        // The framebuffer holds the buffer itself.
        for handle in handles {
            if let Err(error) = card.close_buffer(handle) {
                tracing::warn!("a dmabuf's handle stays open: {error}");
            }
        }
        Ok(Framebuffer {
            card: Arc::clone(card),
            handle: made?,
            left: Cell::new(false),
        })
    }
}
