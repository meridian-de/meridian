//! The kernel's sync objects behind clients' timelines, imported on the
//! device Meridian draws with, and the waits for their points.

use std::{
    io,
    os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd},
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use crate::{
    buffers::{DrawnAfter, fence_planes},
    compositor::{Blocker, BlockerState},
    dmabuf::Dmabuf,
};
use calloop::{
    EventSource, Interest, Mode, Poll, PostAction, Readiness, Token, TokenFactory, generic::Generic,
};
use rustix::event::{EventfdFlags, eventfd};
use tracing::warn;

#[cfg_attr(
    target_env = "musl",
    expect(
        clippy::cast_possible_wrap,
        reason = "musl takes the request as an int, of which the kernel reads the 32 bits"
    )
)]
const FD_TO_HANDLE: libc::Ioctl = 0xC018_64C2_u32 as libc::Ioctl;

/// Whether the kernel can tell when a point of a sync object on `device`
/// is signaled.
pub fn waits_on(device: BorrowedFd<'_>) -> bool {
    // Where the kernel has the call, it fails for want of the sync object.
    matches!(
        drm_ffi::syncobj::eventfd(device, 0, 0, device, false),
        Err(error) if error.kind() == io::ErrorKind::NotFound
    )
}

/// A sync object on the device, destroyed as it is dropped.
#[derive(Debug)]
pub struct Syncobj {
    device: Arc<OwnedFd>,
    handle: u32,
}

impl Syncobj {
    /// The sync object `fd` shares, as a client's timeline.
    pub fn import(device: &Arc<OwnedFd>, fd: BorrowedFd<'_>) -> io::Result<Self> {
        let handle = drm_ffi::syncobj::fd_to_handle(device.as_fd(), fd, false)?.handle;
        Ok(Self {
            device: Arc::clone(device),
            handle,
        })
    }

    fn create(device: &Arc<OwnedFd>) -> io::Result<Self> {
        let handle = drm_ffi::syncobj::create(device.as_fd(), false)?.handle;
        Ok(Self {
            device: Arc::clone(device),
            handle,
        })
    }

    #[expect(unsafe_code, reason = "the sync file is imported by ioctl")]
    fn import_sync_file(&self, sync_file: BorrowedFd<'_>) -> io::Result<()> {
        let mut importing = drm_ffi::drm_syncobj_handle {
            handle: self.handle,
            flags: drm_ffi::DRM_SYNCOBJ_FD_TO_HANDLE_FLAGS_IMPORT_SYNC_FILE,
            fd: sync_file.as_raw_fd(),
            pad: 0,
            point: 0,
        };
        // SAFETY: FD_TO_HANDLE reads and writes a `struct drm_syncobj_handle`
        // at `importing`, on a descriptor open for the device the sync
        // object is on.
        let imported =
            unsafe { libc::ioctl(self.device.as_raw_fd(), FD_TO_HANDLE, &raw mut importing) };
        if imported < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

impl Drop for Syncobj {
    fn drop(&mut self) {
        if let Err(error) = drm_ffi::syncobj::destroy(self.device.as_fd(), self.handle) {
            warn!("sync object {} is kept: {error}", self.handle);
        }
    }
}

/// A point on a client's timeline.
#[derive(Debug, Clone)]
pub struct Point {
    timeline: Arc<Syncobj>,
    value: u64,
}

impl Point {
    pub fn new(timeline: Arc<Syncobj>, value: u64) -> Self {
        Self { timeline, value }
    }

    /// Whether `release`, given with this as the acquire point of the same
    /// buffer, comes no later on the same timeline.
    pub fn conflicts_with(&self, release: &Self) -> bool {
        Arc::ptr_eq(&self.timeline, &release.timeline) && release.value <= self.value
    }

    /// A wait for the point to be signaled: for the work queued on the
    /// GPU before it to end, not only to be queued.
    pub fn wait(&self) -> io::Result<Signalled> {
        let fd = eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK)?;
        drm_ffi::syncobj::eventfd(
            self.timeline.device.as_fd(),
            self.timeline.handle,
            self.value,
            fd.as_fd(),
            false,
        )?;
        let fd = Arc::new(fd);
        Ok(Signalled {
            wakeup: Arc::downgrade(&fd),
            source: Generic::new(fd, Interest::READ, Mode::Level),
            signalled: Arc::default(),
            point: self.clone(),
        })
    }

    #[expect(unsafe_code, reason = "the sync file comes back as a raw descriptor")]
    fn fence(&self) -> io::Result<OwnedFd> {
        let device = self.timeline.device.as_fd();
        let carrier = Syncobj::create(&self.timeline.device)?;
        drm_ffi::syncobj::transfer(device, self.timeline.handle, carrier.handle, self.value, 0)?;
        let exported = drm_ffi::syncobj::handle_to_fd(device, carrier.handle, true)?;
        // SAFETY: on success the kernel made this descriptor for the
        // caller, and nothing else owns it.
        Ok(unsafe { OwnedFd::from_raw_fd(exported.fd) })
    }

    fn signal(&self) -> io::Result<()> {
        drm_ffi::syncobj::timeline_signal(
            self.timeline.device.as_fd(),
            &[self.timeline.handle],
            &[self.value],
        )?;
        Ok(())
    }

    fn signal_after(&self, fence: BorrowedFd<'_>) -> io::Result<()> {
        let carrier = Syncobj::create(&self.timeline.device)?;
        carrier.import_sync_file(fence)?;
        drm_ffi::syncobj::transfer(
            self.timeline.device.as_fd(),
            carrier.handle,
            self.timeline.handle,
            0,
            self.value,
        )?;
        Ok(())
    }
}

/// The release point of a buffer a commit attached, signaled as it is
/// dropped: once the last run reading the buffer ends, or at once if none
/// did.
#[derive(Debug)]
pub struct Release {
    point: Point,
    fence: Option<OwnedFd>,
}

impl Release {
    pub fn new(point: Point) -> Self {
        Self { point, fence: None }
    }

    /// Signals the point only once `fence`, of a run reading the buffer,
    /// signals, preserving any fence already recorded from another reader.
    pub fn after(&mut self, fence: OwnedFd) {
        self.fence = match self.fence.take() {
            Some(existing) => {
                match meridian_vulkan::merge_sync_files(existing.as_fd(), fence.as_fd()) {
                    Ok(merged) => Some(merged),
                    Err(error) => {
                        warn!("a buffer's release fences could not be merged: {error}");
                        Some(fence)
                    }
                }
            }
            None => Some(fence),
        };
    }
}

impl Drop for Release {
    fn drop(&mut self) {
        // Signaled early, the buffer may be drawn over while the GPU reads
        // it, but never signaled, its client may wait for it for good.
        let signalled = match &self.fence {
            Some(fence) => self.point.signal_after(fence.as_fd()).or_else(|error| {
                warn!("a buffer's release point does not wait for the GPU: {error}");
                self.point.signal()
            }),
            None => self.point.signal(),
        };
        if let Err(error) = signalled {
            warn!("a buffer's release point was not signalled: {error}");
        }
    }
}

/// Fires once an acquire point is signaled.
#[derive(Debug)]
pub struct Signalled {
    source: Generic<Arc<OwnedFd>>,
    signalled: Arc<AtomicBool>,
    wakeup: Weak<OwnedFd>,
    point: Point,
}

impl Signalled {
    /// What holds the commit of `dmabuf` back until then.
    pub fn blocker(&self, dmabuf: Dmabuf, drawn_after: Arc<DrawnAfter>) -> Drawn {
        Drawn {
            signalled: Arc::clone(&self.signalled),
            acquire: self.point.clone(),
            dmabuf,
            drawn_after,
            handed: AtomicBool::new(false),
        }
    }

    /// What holds a canvas slot commit back until its acquire point signals.
    pub fn slot_blocker(&self) -> SlotDrawn {
        SlotDrawn {
            signalled: Arc::clone(&self.signalled),
        }
    }

    pub fn wakeup(&self) -> Wakeup {
        Wakeup(Weak::clone(&self.wakeup))
    }
}

/// Holds a canvas slot commit back until its acquire point is signaled.
#[derive(Debug)]
pub struct SlotDrawn {
    signalled: Arc<AtomicBool>,
}

impl Blocker for SlotDrawn {
    fn state(&self) -> BlockerState {
        if self.signalled.load(Ordering::Acquire) {
            BlockerState::Released
        } else {
            BlockerState::Pending
        }
    }
}

impl EventSource for Signalled {
    type Event = ();
    type Metadata = ();
    type Ret = io::Result<()>;
    type Error = io::Error;

    fn process_events<C>(
        &mut self,
        readiness: Readiness,
        token: Token,
        mut callback: C,
    ) -> io::Result<PostAction>
    where
        C: FnMut((), &mut ()) -> io::Result<()>,
    {
        let signalled = &self.signalled;
        self.source.process_events(readiness, token, |_, _| {
            signalled.store(true, Ordering::Release);
            callback((), &mut ())?;
            Ok(PostAction::Remove)
        })
    }

    fn register(
        &mut self,
        poll: &mut Poll,
        token_factory: &mut TokenFactory,
    ) -> calloop::Result<()> {
        self.source.register(poll, token_factory)
    }

    fn reregister(
        &mut self,
        poll: &mut Poll,
        token_factory: &mut TokenFactory,
    ) -> calloop::Result<()> {
        self.source.reregister(poll, token_factory)
    }

    fn unregister(&mut self, poll: &mut Poll) -> calloop::Result<()> {
        self.source.unregister(poll)
    }
}

/// Holds a commit back until its acquire point is signaled.
#[derive(Debug)]
pub struct Drawn {
    signalled: Arc<AtomicBool>,
    acquire: Point,
    dmabuf: Dmabuf,
    drawn_after: Arc<DrawnAfter>,
    handed: AtomicBool,
}

impl Blocker for Drawn {
    fn state(&self) -> BlockerState {
        if self.signalled.load(Ordering::Acquire) {
            BlockerState::Released
        } else {
            BlockerState::Pending
        }
    }

    fn can_hand_to_gpu(&self, within: Duration) -> bool {
        self.handed.load(Ordering::Acquire) || self.drawn_after.within(within)
    }

    fn hand_to_gpu(&self, within: Duration) -> bool {
        if self.handed.load(Ordering::Acquire) {
            return true;
        }
        if !self.drawn_after.within(within) {
            return false;
        }
        let Ok(fence) = self.acquire.fence() else {
            return false;
        };
        let handed = fence_planes(&self.dmabuf, &fence);
        self.handed.store(handed, Ordering::Release);
        handed
    }
}

/// Ends a wait for an acquire point as if it were signaled.
#[derive(Debug)]
pub struct Wakeup(Weak<OwnedFd>);

impl Wakeup {
    pub fn is_waiting(&self) -> bool {
        self.0.strong_count() > 0
    }

    pub fn wake(&self) {
        if let Some(fd) = self.0.upgrade()
            && let Err(error) = rustix::io::write(&*fd, &1_u64.to_ne_bytes())
        {
            warn!("a wait for an acquire point does not end: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        fs::File,
        os::fd::{AsFd, BorrowedFd, OwnedFd},
        sync::Arc,
    };

    use meridian_kms::drm::{self, control::Device as _};

    use super::{Point, Syncobj};

    struct Card<'a>(BorrowedFd<'a>);

    impl AsFd for Card<'_> {
        fn as_fd(&self) -> BorrowedFd<'_> {
            self.0
        }
    }

    impl drm::Device for Card<'_> {}
    impl drm::control::Device for Card<'_> {}

    fn render_node() -> Option<Arc<OwnedFd>> {
        let node = crate::backend::gpu::test_node()?;
        let file = File::options()
            .read(true)
            .write(true)
            .open(node)
            .expect("the render node opens");
        Some(Arc::new(file.into()))
    }

    #[test]
    fn a_sync_object_dropped_is_gone_from_the_device() {
        let Some(device) = render_node() else { return };
        let syncobj = Syncobj::create(&device).expect("a sync object");
        let handle = syncobj.handle;
        drop(syncobj);
        assert!(drm_ffi::syncobj::destroy(device.as_fd(), handle).is_err());
    }

    #[test]
    fn a_point_signalled_after_a_fence_is_signalled_with_it() {
        let Some(device) = render_node() else { return };
        let card = Card(device.as_fd());
        let done = card.create_syncobj(true).expect("a signalled sync object");
        let fence = card.syncobj_to_fd(done, true).expect("its fence");
        let timeline = Arc::new(Syncobj::create(&device).expect("a timeline"));
        Point::new(Arc::clone(&timeline), 5)
            .signal_after(fence.as_fd())
            .expect("the fence carried over");
        let mut signalled = [0];
        drm_ffi::syncobj::query(device.as_fd(), &[timeline.handle], &mut signalled, false)
            .expect("the timeline");
        assert_eq!(signalled, [5]);
    }
}
