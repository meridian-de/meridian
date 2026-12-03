//! Explicit sync over linux-drm-syncobj: a buffer is handed over at a
//! point the kernel signals once the GPU has drawn it, and given back at a
//! point of a timeline of its own, as the compositor may give buffers back
//! out of order.

#[cfg(feature = "own-drawing")]
use std::cell::Cell;
use std::{
    io,
    os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd},
    path::Path,
    rc::Rc,
};

use rustix::{
    event::{EventfdFlags, eventfd},
    fs::{FileType, Mode, OFlags},
    ioctl::{Updater, ioctl, opcode},
};
#[cfg(feature = "own-drawing")]
use wayland_client::{QueueHandle, protocol::wl_surface::WlSurface};
#[cfg(feature = "own-drawing")]
use wayland_protocols::wp::linux_drm_syncobj::v1::client::{
    wp_linux_drm_syncobj_manager_v1::WpLinuxDrmSyncobjManagerV1,
    wp_linux_drm_syncobj_surface_v1::WpLinuxDrmSyncobjSurfaceV1,
    wp_linux_drm_syncobj_timeline_v1::WpLinuxDrmSyncobjTimelineV1,
};

#[cfg(feature = "own-drawing")]
use crate::display::Heard;

const FD_TO_HANDLE: rustix::ioctl::Opcode =
    opcode::read_write::<drm_ffi::drm_syncobj_handle>(b'd', 0xC2);

#[cfg(feature = "own-drawing")]
pub(crate) struct Explicit {
    device: Rc<OwnedFd>,
    manager: WpLinuxDrmSyncobjManagerV1,
    acquire: Timeline,
    acquired: Cell<u64>,
}

#[cfg(feature = "own-drawing")]
impl Explicit {
    /// Explicit sync on the render node `node`.
    ///
    /// # Errors
    /// When the node does not open, or its kernel has no timelines.
    pub(crate) fn new(
        manager: WpLinuxDrmSyncobjManagerV1,
        node: u64,
        handle: &QueueHandle<Heard>,
    ) -> io::Result<Self> {
        let device = Rc::new(open_node(node)?);
        let timelines =
            drm_ffi::get_capability(device.as_fd(), u64::from(drm_ffi::DRM_CAP_SYNCOBJ_TIMELINE))?;
        if timelines.value == 0 {
            return Err(io::Error::from(io::ErrorKind::Unsupported));
        }
        let acquire = Timeline::new(&device, &manager, handle)?;
        Ok(Self {
            device,
            manager,
            acquire,
            acquired: Cell::new(0),
        })
    }

    pub(crate) fn release(&self, handle: &QueueHandle<Heard>) -> io::Result<Release> {
        Ok(Release {
            timeline: Timeline::new(&self.device, &self.manager, handle)?,
            point: 0,
        })
    }

    pub(crate) fn surface(
        &self,
        surface: &WlSurface,
        handle: &QueueHandle<Heard>,
    ) -> WpLinuxDrmSyncobjSurfaceV1 {
        self.manager.get_surface(surface, handle, ())
    }

    /// Gives the commit attaching the buffer of `release` its points: the
    /// next acquire point, signaled once `fence` signals or now without
    /// one, and the buffer's next release point.
    ///
    /// # Errors
    /// When the kernel does not take the fence in.
    pub(crate) fn sync(
        &self,
        synced: &WpLinuxDrmSyncobjSurfaceV1,
        release: &mut Release,
        fence: Option<BorrowedFd<'_>>,
    ) -> io::Result<()> {
        let point = self.acquired.get() + 1;
        match fence {
            Some(fence) => self.acquire.syncobj.signal_after(point, fence)?,
            None => self.acquire.syncobj.signal(point)?,
        }
        self.acquired.set(point);
        release.point += 1;
        let split = |point: u64| ((point >> 32) as u32, point as u32);
        let (high, low) = split(point);
        synced.set_acquire_point(&self.acquire.proxy, high, low);
        let (high, low) = split(release.point);
        synced.set_release_point(&release.timeline.proxy, high, low);
        Ok(())
    }
}

#[cfg(feature = "own-drawing")]
pub(crate) struct Release {
    timeline: Timeline,
    point: u64,
}

#[cfg(feature = "own-drawing")]
impl Release {
    pub(crate) fn given_back(&self) -> bool {
        self.timeline
            .syncobj
            .reached(self.point)
            .unwrap_or_else(|error| {
                // Kept for good, a buffer would be made each draw.
                tracing::warn!("a buffer is taken as given back: {error}");
                true
            })
    }
}

#[cfg(feature = "own-drawing")]
struct Timeline {
    syncobj: Syncobj,
    proxy: WpLinuxDrmSyncobjTimelineV1,
}

#[cfg(feature = "own-drawing")]
impl Timeline {
    fn new(
        device: &Rc<OwnedFd>,
        manager: &WpLinuxDrmSyncobjManagerV1,
        handle: &QueueHandle<Heard>,
    ) -> io::Result<Self> {
        let syncobj = Syncobj::create(device)?;
        let shared = syncobj.share()?;
        let proxy = manager.import_timeline(shared.as_fd(), handle, ());
        Ok(Self { syncobj, proxy })
    }
}

#[cfg(feature = "own-drawing")]
impl Drop for Timeline {
    fn drop(&mut self) {
        self.proxy.destroy();
    }
}

pub(crate) struct Syncobj {
    device: Rc<OwnedFd>,
    handle: u32,
}

impl Syncobj {
    pub(crate) fn create(device: &Rc<OwnedFd>) -> io::Result<Self> {
        let handle = drm_ffi::syncobj::create(device.as_fd(), false)?.handle;
        Ok(Self {
            device: Rc::clone(device),
            handle,
        })
    }

    #[expect(unsafe_code, reason = "the descriptor comes back raw")]
    pub(crate) fn share(&self) -> io::Result<OwnedFd> {
        let shared = drm_ffi::syncobj::handle_to_fd(self.device.as_fd(), self.handle, false)?;
        // SAFETY: on success the kernel made this descriptor for the
        // caller, and nothing else owns it.
        Ok(unsafe { OwnedFd::from_raw_fd(shared.fd) })
    }

    #[cfg(feature = "own-drawing")]
    pub(crate) fn signal(&self, point: u64) -> io::Result<()> {
        drm_ffi::syncobj::timeline_signal(self.device.as_fd(), &[self.handle], &[point])?;
        Ok(())
    }

    #[expect(unsafe_code, reason = "the sync file is put in by ioctl")]
    pub(crate) fn signal_after(&self, point: u64, fence: BorrowedFd<'_>) -> io::Result<()> {
        let carrier = Self::create(&self.device)?;
        let mut importing = drm_ffi::drm_syncobj_handle {
            handle: carrier.handle,
            flags: drm_ffi::DRM_SYNCOBJ_FD_TO_HANDLE_FLAGS_IMPORT_SYNC_FILE,
            fd: fence.as_raw_fd(),
            pad: 0,
            point: 0,
        };
        // SAFETY: FD_TO_HANDLE reads and writes a `struct
        // drm_syncobj_handle`, on a descriptor of the device the sync
        // object is on.
        unsafe {
            ioctl(
                self.device.as_fd(),
                Updater::<FD_TO_HANDLE, _>::new(&mut importing),
            )
        }?;
        drm_ffi::syncobj::transfer(self.device.as_fd(), carrier.handle, self.handle, 0, point)?;
        Ok(())
    }

    pub(crate) fn eventfd(&self, point: u64) -> io::Result<OwnedFd> {
        let fd = eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK)?;
        drm_ffi::syncobj::eventfd(self.device.as_fd(), self.handle, point, fd.as_fd(), false)?;
        Ok(fd)
    }

    #[cfg(feature = "own-drawing")]
    fn reached(&self, point: u64) -> io::Result<bool> {
        let mut signalled = [0];
        drm_ffi::syncobj::query(self.device.as_fd(), &[self.handle], &mut signalled, false)?;
        Ok(signalled[0] >= point)
    }
}

impl Drop for Syncobj {
    fn drop(&mut self) {
        if let Err(error) = drm_ffi::syncobj::destroy(self.device.as_fd(), self.handle) {
            tracing::warn!("sync object {} is kept: {error}", self.handle);
        }
    }
}

pub(crate) fn open_node(node: u64) -> io::Result<OwnedFd> {
    let directory = Path::new("/dev/dri");
    for entry in std::fs::read_dir(directory)? {
        let path = entry?.path();
        let Ok(stat) = rustix::fs::stat(&path) else {
            continue;
        };
        if FileType::from_raw_mode(stat.st_mode) == FileType::CharacterDevice
            && stat.st_rdev == node
        {
            return Ok(rustix::fs::open(
                &path,
                OFlags::RDWR | OFlags::CLOEXEC,
                Mode::empty(),
            )?);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        format!("no node {node:#x} in {}", directory.display()),
    ))
}

#[cfg(feature = "own-drawing")]
wayland_client::delegate_noop!(Heard: ignore WpLinuxDrmSyncobjManagerV1);
#[cfg(feature = "own-drawing")]
wayland_client::delegate_noop!(Heard: ignore WpLinuxDrmSyncobjSurfaceV1);
#[cfg(feature = "own-drawing")]
wayland_client::delegate_noop!(Heard: ignore WpLinuxDrmSyncobjTimelineV1);
