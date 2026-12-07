//! Pictures the program holds: pixels in memory, copied to the compositor
//! once, or a buffer on the GPU, which the compositor reads in place. Any
//! canvas of the connection draws one while a view shows it, for as long
//! as the program holds it.

#[cfg(feature = "own-drawing")]
use std::any::Any;
use std::{
    cell::RefCell,
    collections::HashMap,
    fmt,
    fs::File,
    io,
    os::{
        fd::{AsFd, BorrowedFd, OwnedFd},
        unix::fs::FileExt,
    },
    rc::{Rc, Weak},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

use meridian_canvas::ImageId;
#[cfg(feature = "own-drawing")]
use meridian_renderer::{
    geometry::{Buffer, Rectangle},
    scene,
};
#[cfg(feature = "own-drawing")]
use meridian_vulkan::{Fenced, Texture, vk};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle,
    protocol::{
        wl_buffer::{self, WlBuffer},
        wl_shm,
        wl_surface::WlSurface,
    },
};
use wayland_protocols::wp::linux_dmabuf::zv1::client::{
    zwp_linux_buffer_params_v1::{self, ZwpLinuxBufferParamsV1},
    zwp_linux_dmabuf_v1::{self, ZwpLinuxDmabufV1},
};

#[cfg(feature = "own-drawing")]
use crate::drawing::OwnDrawing;
use crate::{
    display::{Canvases, Display, Heard},
    picture::Picturing,
    protocol::{
        meridian_canvas_image_v1::{self, MeridianCanvasImageV1},
        meridian_canvas_manager_v1::MeridianCanvasManagerV1,
        meridian_canvas_timeline_v1::MeridianCanvasTimelineV1,
        meridian_canvas_v1::MeridianCanvasV1,
    },
    syncobj,
};

/// A picture held for views to show; let go of as the last clone of it
/// goes.
#[derive(Clone)]
pub struct Image(Rc<Held>);

struct Held {
    id: ImageId,
    size: (u32, u32),
    object: Handed,
    connection: Connection,
}

pub(crate) enum Handed {
    Compositor(MeridianCanvasImageV1),
    #[cfg(feature = "own-drawing")]
    Own {
        id: u32,
        drawing: Weak<OwnDrawing>,
        released: RefCell<Option<Box<dyn FnOnce()>>>,
    },
}

impl Handed {
    pub(crate) fn destroy(&self) {
        match self {
            Self::Compositor(object) => object.destroy(),
            #[cfg(feature = "own-drawing")]
            Self::Own {
                id,
                drawing,
                released,
            } => {
                if let Some(drawing) = drawing.upgrade() {
                    drawing.let_go_of_image(*id);
                }
                if let Some(released) = released.take() {
                    released();
                }
            }
        }
    }
}

impl Image {
    /// Its size in pixels.
    pub fn size(&self) -> (u32, u32) {
        self.0.size
    }

    pub(crate) fn id(&self) -> ImageId {
        self.0.id
    }
}

impl PartialEq for Image {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl fmt::Debug for Image {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Image")
            .field("id", &self.0.id)
            .field("size", &self.0.size)
            .finish()
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        self.object.destroy();
        let _ = self.connection.flush();
    }
}

/// Rectangle in buffer pixel coordinates describing a damaged region.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DamageRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// Errors returned when importing or presenting frames into a [`FrameSink`].
#[derive(Debug, thiserror::Error)]
pub enum FrameError {
    #[cfg(feature = "own-drawing")]
    #[error(transparent)]
    Gpu(#[from] meridian_vulkan::VulkanError),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("{0}")]
    Unsupported(&'static str),
}

/// Pre-imported buffer slot that can be presented into a [`FrameSink`] without
/// per-frame allocation or kernel import overhead.
pub struct FrameSlot(FrameSlotInner);

enum FrameSlotInner {
    Compositor {
        id: ImageId,
        size: (u32, u32),
        object: MeridianCanvasImageV1,
        buffer: Option<WlBuffer>,
        release: Rc<RefCell<Option<CompositorTimeline>>>,
        connection: Connection,
    },
    #[cfg(feature = "own-drawing")]
    Own { size: (u32, u32), texture: Texture },
}

impl FrameSlot {
    pub fn size(&self) -> (u32, u32) {
        match &self.0 {
            FrameSlotInner::Compositor { size, .. } => *size,
            #[cfg(feature = "own-drawing")]
            FrameSlotInner::Own { size, .. } => *size,
        }
    }
}

impl Drop for FrameSlot {
    fn drop(&mut self) {
        #[cfg_attr(
            not(feature = "own-drawing"),
            expect(
                irrefutable_let_patterns,
                reason = "only Compositor exists without own-drawing"
            )
        )]
        if let FrameSlotInner::Compositor {
            object,
            buffer,
            release,
            connection,
            ..
        } = &mut self.0
        {
            *release.borrow_mut() = None;
            object.destroy();
            if let Some(buffer) = buffer.take() {
                buffer.destroy();
            }
            let _ = connection.flush();
        }
    }
}

#[cfg(feature = "own-drawing")]
struct OwnRelease {
    released: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    last_fence: Mutex<Option<OwnedFd>>,
}

#[cfg(feature = "own-drawing")]
impl OwnRelease {
    fn new(released: Box<dyn FnOnce() + Send>) -> Self {
        Self {
            released: Mutex::new(Some(released)),
            last_fence: Mutex::new(None),
        }
    }
}

#[cfg(feature = "own-drawing")]
impl Fenced for OwnRelease {
    fn fenced(&self, sync_file: BorrowedFd<'_>) -> bool {
        let Ok(fd) = sync_file.try_clone_to_owned() else {
            return false;
        };
        if let Ok(mut last) = self.last_fence.lock() {
            *last = Some(fd);
            true
        } else {
            false
        }
    }
}

#[cfg(feature = "own-drawing")]
impl Drop for OwnRelease {
    fn drop(&mut self) {
        let cb = self.released.lock().ok().and_then(|mut guard| guard.take());
        let fence = self.last_fence.lock().ok().and_then(|mut last| last.take());
        let Some(cb) = cb else {
            return;
        };
        if let Some(fd) = fence {
            let slot = Arc::new(Mutex::new(Some(cb)));
            let watch_slot = Arc::clone(&slot);
            if let Ok(source) = meridian_loop::readable(fd, move || {
                if let Ok(mut guard) = watch_slot.lock()
                    && let Some(cb) = guard.take()
                {
                    cb();
                }
                false
            }) {
                source.keep();
                return;
            }
            if let Ok(mut guard) = slot.lock()
                && let Some(cb) = guard.take()
            {
                cb();
            }
        } else {
            cb();
        }
    }
}

struct CompositorTimeline {
    syncobj: syncobj::Syncobj,
    proxy: MeridianCanvasTimelineV1,
    next_point: u64,
}

impl CompositorTimeline {
    fn new(
        device: &Rc<OwnedFd>,
        manager: &MeridianCanvasManagerV1,
        handle: &QueueHandle<Heard>,
    ) -> Option<Self> {
        let syncobj = syncobj::Syncobj::create(device).ok()?;
        let shared = syncobj.share().ok()?;
        let proxy = manager.import_timeline(shared.as_fd(), handle, ());
        Some(Self {
            syncobj,
            proxy,
            next_point: 0,
        })
    }
}

impl Drop for CompositorTimeline {
    fn drop(&mut self) {
        self.proxy.destroy();
    }
}

/// Live frame sink that replaces GPU dmabuf or pixel frames in place without
/// rebuilding the component's view tree.
#[derive(Clone)]
pub struct FrameSink(Rc<RefCell<LiveFrame>>);

#[cfg(feature = "own-drawing")]
type OwnLive = (ImageId, Weak<OwnDrawing>);

type ReleaseCallback = Box<dyn FnOnce() + Send + 'static>;

const MAX_SHM_STAGING_SLOTS: usize = 2;
/// Cap on accumulated damage rectangles per idle staging slot before collapsing
/// to a full-buffer write.
const MAX_PENDING_DAMAGE_RECTS: usize = 64;

struct ShmSlot {
    file: File,
    buffer: WlBuffer,
    busy: Arc<AtomicBool>,
    pending_damage: Option<Vec<DamageRect>>,
}

impl Drop for ShmSlot {
    fn drop(&mut self) {
        self.buffer.destroy();
    }
}

struct ShmStaging {
    width: u32,
    height: u32,
    stride: u32,
    slots: Vec<ShmSlot>,
    /// Most recent `MeridianCanvasImageV1` uploaded for v9 `present_image`,
    /// kept alive until replaced or dropped.
    presented_image: Option<MeridianCanvasImageV1>,
}

impl Drop for ShmStaging {
    fn drop(&mut self) {
        if let Some(image) = self.presented_image.take() {
            image.destroy();
        }
    }
}

const MAX_DMABUF_PLANES: usize = 4;
const MAX_PUSHED_DMABUF_SLOTS: usize = 16;

/// YUV-to-RGB color matrix used when sampling multi-plane YUV dmabufs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum YuvMatrix {
    #[default]
    Bt709,
    Bt601,
    Bt2020,
}

impl YuvMatrix {
    const fn wire(self) -> u32 {
        match self {
            Self::Bt709 => 0,
            Self::Bt601 => 1,
            Self::Bt2020 => 2,
        }
    }
}

/// Color matrix and range for sampling YUV dmabufs (ignored for RGB formats).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct ColorEncoding {
    pub matrix: YuvMatrix,
    pub full_range: bool,
}

impl ColorEncoding {
    /// Limited-range BT.709 (standard HD video recordings).
    pub const LIMITED_BT709: Self = Self {
        matrix: YuvMatrix::Bt709,
        full_range: false,
    };
    /// Full-range BT.601 (typical JPEG / camera sensor YUV output).
    pub const FULL_BT601: Self = Self {
        matrix: YuvMatrix::Bt601,
        full_range: true,
    };
    /// Full-range BT.709 (full-range camera / capture YUV output).
    pub const FULL_BT709: Self = Self {
        matrix: YuvMatrix::Bt709,
        full_range: true,
    };
    /// Limited-range BT.2020 (HDR / 10-bit video).
    pub const LIMITED_BT2020: Self = Self {
        matrix: YuvMatrix::Bt2020,
        full_range: false,
    };
}

/// One plane of a borrowed [`Dmabuf`].
#[derive(Debug, Clone, Copy)]
pub struct DmabufPlane<'a> {
    pub fd: BorrowedFd<'a>,
    pub offset: u32,
    pub stride: u32,
}

/// One plane of an owned [`OwnedDmabuf`] sent across threads via [`FramePusher`].
#[derive(Debug)]
pub struct OwnedDmabufPlane {
    pub fd: OwnedFd,
    pub offset: u32,
    pub stride: u32,
}

/// Owned multi-plane GPU dmabuf (`1..=4` planes) that can be sent from
/// background capture or decode threads to a [`FrameSink`] via [`FramePusher`].
#[derive(Debug)]
pub struct OwnedDmabuf {
    pub width: u32,
    pub height: u32,
    pub fourcc: u32,
    pub modifier: u64,
    pub planes: Vec<OwnedDmabufPlane>,
    pub encoding: ColorEncoding,
}

impl OwnedDmabuf {
    fn borrowed_planes(&self) -> Vec<DmabufPlane<'_>> {
        self.planes
            .iter()
            .map(|plane| DmabufPlane {
                fd: plane.fd.as_fd(),
                offset: plane.offset,
                stride: plane.stride,
            })
            .collect()
    }
}

struct PendingDmabuf {
    slot_key: Option<u64>,
    dmabuf: OwnedDmabuf,
    acquire_sync_file: Option<OwnedFd>,
    released: Option<ReleaseCallback>,
}

impl Drop for PendingDmabuf {
    fn drop(&mut self) {
        if let Some(released) = self.released.take() {
            released();
        }
    }
}

enum PendingFrame {
    Pixels {
        width: u32,
        height: u32,
        stride: u32,
        pixels: Vec<u8>,
        damage: Vec<DamageRect>,
    },
    Dmabuf(PendingDmabuf),
    Clear,
}

/// Thread-safe handle that delivers pixel or dmabuf frames to a [`FrameSink`]
/// on the main loop without sending component messages or rebuilding the view tree.
///
/// Only the latest undelivered frame is retained per sink so producers faster
/// than the display coalesce automatically without unbounded queueing.
#[derive(Clone)]
pub struct FramePusher {
    slot: Arc<Mutex<Option<PendingFrame>>>,
    slot_epoch: Arc<AtomicU64>,
    wake: async_channel::Sender<()>,
}

impl fmt::Debug for FramePusher {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("FramePusher")
            .field("connected", &self.is_connected())
            .finish()
    }
}

impl FramePusher {
    /// Queues a full premultiplied ARGB8888 frame for main-loop upload,
    /// replacing any undelivered frame. Returns `false` if the sink was dropped.
    pub fn push_pixels(&self, width: u32, height: u32, stride: u32, pixels: Vec<u8>) -> bool {
        self.push_pixels_damaged(width, height, stride, pixels, Vec::new())
    }

    /// Queues a premultiplied ARGB8888 frame with optional `damage` regions
    /// for main-loop upload. Returns `false` if the sink was dropped.
    pub fn push_pixels_damaged(
        &self,
        width: u32,
        height: u32,
        stride: u32,
        pixels: Vec<u8>,
        damage: Vec<DamageRect>,
    ) -> bool {
        if self.wake.is_closed() {
            return false;
        }
        let Ok(mut slot) = self.slot.lock() else {
            return false;
        };
        // Merge partial damage rects up to MAX_PENDING_DAMAGE_RECTS when frame
        // dimensions match; otherwise collapse to a full upload so coalesced
        // frames never leave stale regions behind.
        let merged_damage = match slot.as_ref() {
            Some(PendingFrame::Pixels {
                width: prev_w,
                height: prev_h,
                damage: prev_damage,
                ..
            }) if *prev_w == width
                && *prev_h == height
                && !prev_damage.is_empty()
                && !damage.is_empty()
                && prev_damage.len() + damage.len() <= MAX_PENDING_DAMAGE_RECTS =>
            {
                let mut combined = prev_damage.clone();
                combined.extend(damage);
                combined
            }
            Some(_) => Vec::new(),
            None if damage.len() > MAX_PENDING_DAMAGE_RECTS => Vec::new(),
            None => damage,
        };
        *slot = Some(PendingFrame::Pixels {
            width,
            height,
            stride,
            pixels,
            damage: merged_damage,
        });
        drop(slot);
        self.notify_main()
    }

    /// Queues a multi-plane GPU [`OwnedDmabuf`] frame for main-loop presentation.
    ///
    /// `released` always runs once the frame is superseded, dropped, or no
    /// longer read by the GPU/compositor. Returns `false` if the sink was dropped.
    pub fn push_dmabuf(
        &self,
        dmabuf: OwnedDmabuf,
        acquire_sync_file: Option<OwnedFd>,
        released: impl FnOnce() + Send + 'static,
    ) -> bool {
        self.queue_dmabuf(None, dmabuf, acquire_sync_file, Box::new(released))
    }

    /// Queues a pooled multi-plane GPU [`OwnedDmabuf`] identified by `slot_key`
    /// (for example a camera or V4L2 ring-buffer index).
    ///
    /// The sink caches the imported [`FrameSlot`] per `slot_key` across frames
    /// to avoid per-frame dmabuf import overhead. `released` always runs once
    /// the frame is superseded, dropped, or no longer read.
    pub fn push_dmabuf_slot(
        &self,
        slot_key: u64,
        dmabuf: OwnedDmabuf,
        acquire_sync_file: Option<OwnedFd>,
        released: impl FnOnce() + Send + 'static,
    ) -> bool {
        self.queue_dmabuf(
            Some(slot_key),
            dmabuf,
            acquire_sync_file,
            Box::new(released),
        )
    }

    fn queue_dmabuf(
        &self,
        slot_key: Option<u64>,
        dmabuf: OwnedDmabuf,
        acquire_sync_file: Option<OwnedFd>,
        released: ReleaseCallback,
    ) -> bool {
        let pending = PendingDmabuf {
            slot_key,
            dmabuf,
            acquire_sync_file,
            released: Some(released),
        };
        if self.wake.is_closed() {
            return false;
        }
        let Ok(mut slot) = self.slot.lock() else {
            return false;
        };
        *slot = Some(PendingFrame::Dmabuf(pending));
        drop(slot);
        self.notify_main()
    }

    /// Clears cached pre-imported dmabuf slots on the next main-loop delivery
    /// (for example when a decoder or capture ring buffer reallocates its pool).
    pub fn invalidate_slots(&self) {
        self.slot_epoch.fetch_add(1, Ordering::Release);
        let _ = self.notify_main();
    }

    /// Clears the sink's current frame on the main loop. Returns `false` if
    /// the sink was dropped.
    pub fn clear(&self) -> bool {
        if self.wake.is_closed() {
            return false;
        }
        let Ok(mut slot) = self.slot.lock() else {
            return false;
        };
        *slot = Some(PendingFrame::Clear);
        drop(slot);
        self.notify_main()
    }

    fn notify_main(&self) -> bool {
        match self.wake.try_send(()) {
            Ok(()) | Err(async_channel::TrySendError::Full(())) => true,
            Err(async_channel::TrySendError::Closed(())) => false,
        }
    }

    /// Whether the target [`FrameSink`] is still alive.
    #[must_use]
    pub fn is_connected(&self) -> bool {
        !self.wake.is_closed()
    }
}

struct PusherRelay {
    pusher: FramePusher,
    _task: meridian_loop::Task,
}

struct PendingLegacyWatch {
    _source: meridian_loop::Source,
    released: Arc<Mutex<Option<ReleaseCallback>>>,
}

struct CachedPushedSlot {
    width: u32,
    height: u32,
    fourcc: u32,
    modifier: u64,
    encoding: ColorEncoding,
    plane_ids: Vec<(u64, u64)>,
    slot: FrameSlot,
    last_used: u64,
    in_flight: Option<Arc<AtomicBool>>,
}

impl CachedPushedSlot {
    fn is_in_flight(&self) -> bool {
        self.in_flight
            .as_ref()
            .is_some_and(|done| !done.load(Ordering::Acquire))
    }
}

struct PendingV9Present {
    source_id: ImageId,
    size: (u32, u32),
    slot_release: Rc<RefCell<Option<CompositorTimeline>>>,
    damage: Vec<DamageRect>,
    acquire_sync_file: Option<OwnedFd>,
    released: Option<ReleaseCallback>,
}

enum AcquireSync {
    None,
    Timeline(MeridianCanvasTimelineV1, u64),
    WaitFd(OwnedFd),
}

fn wrap_release(released: ReleaseCallback) -> (Arc<AtomicBool>, ReleaseCallback) {
    let done = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&done);
    let wrapped: ReleaseCallback = Box::new(move || {
        flag.store(true, Ordering::Release);
        released();
    });
    (done, wrapped)
}

fn dmabuf_plane_ids(dmabuf: &OwnedDmabuf) -> Option<Vec<(u64, u64)>> {
    dmabuf
        .planes
        .iter()
        .map(|plane| {
            rustix::fs::fstat(&plane.fd)
                .ok()
                .map(|stat| (stat.st_dev, stat.st_ino))
        })
        .collect()
}

struct ReleaseGuard(Option<ReleaseCallback>);

impl ReleaseGuard {
    fn new(cb: Option<ReleaseCallback>) -> Self {
        Self(cb)
    }

    fn take(&mut self) -> Option<ReleaseCallback> {
        self.0.take()
    }
}

impl Drop for ReleaseGuard {
    fn drop(&mut self) {
        if let Some(cb) = self.0.take() {
            cb();
        }
    }
}

struct LiveFrame {
    display: Option<Display>,
    #[cfg(feature = "own-drawing")]
    own: Option<OwnLive>,
    compositor: Option<Image>,
    compositor_slot: Option<(ImageId, MeridianCanvasImageV1)>,
    pending_v9: Option<PendingV9Present>,
    v9_generation: u64,
    pending_v9_acquire: Option<PendingLegacyWatch>,
    v9_fallback_release: Option<ReleaseCallback>,
    legacy_present: Option<(ImageId, Option<ReleaseCallback>)>,
    legacy_generation: u64,
    pending_legacy_watch: Option<PendingLegacyWatch>,
    shm_staging: Option<ShmStaging>,
    pushed_slots: HashMap<u64, CachedPushedSlot>,
    pushed_slot_use: u64,
    active_pushed_slot: Option<u64>,
    pushed_slot_epoch: u64,
    retired_slots: Vec<(Arc<AtomicBool>, FrameSlot)>,
    drm_device: Option<Rc<OwnedFd>>,
    compositor_acquire: Option<CompositorTimeline>,
    surface: Option<wayland_client::backend::ObjectId>,
    size: Option<(u32, u32)>,
    pusher: Option<PusherRelay>,
}

impl LiveFrame {
    fn display(&self) -> Result<&Display, FrameError> {
        self.display
            .as_ref()
            .ok_or(FrameError::Unsupported("no display connection"))
    }

    fn drm_device(&mut self) -> Option<Rc<OwnedFd>> {
        if let Some(dev) = &self.drm_device {
            return Some(Rc::clone(dev));
        }
        let feedback = self.display.as_ref()?.dmabuf_feedback()?;
        let dev = Rc::new(syncobj::open_node(feedback.main_device).ok()?);
        self.drm_device = Some(Rc::clone(&dev));
        Some(dev)
    }

    fn queue_pending_v9(&mut self, pending: PendingV9Present) -> Vec<ReleaseCallback> {
        let canceled = self.cancel_pending_v9();
        self.size = Some(pending.size);
        self.pending_v9 = Some(pending);
        canceled
    }

    fn cancel_pending_v9(&mut self) -> Vec<ReleaseCallback> {
        self.v9_generation = self.v9_generation.wrapping_add(1);
        let mut callbacks = Vec::new();
        if let Some(cb) = self.pending_v9.take().and_then(|pending| pending.released) {
            callbacks.push(cb);
        }
        if let Some(watch) = self.pending_v9_acquire.take()
            && let Some(cb) = watch.released.lock().ok().and_then(|mut g| g.take())
        {
            callbacks.push(cb);
        }
        callbacks
    }

    fn cancel_v9(&mut self) -> Vec<ReleaseCallback> {
        let mut callbacks = self.cancel_pending_v9();
        if let Some(cb) = self.v9_fallback_release.take() {
            callbacks.push(cb);
        }
        callbacks
    }

    fn cancel_legacy(&mut self) -> Vec<ReleaseCallback> {
        self.legacy_generation = self.legacy_generation.wrapping_add(1);
        let mut callbacks = Vec::new();
        if let Some(watch) = self.pending_legacy_watch.take()
            && let Some(cb) = watch.released.lock().ok().and_then(|mut g| g.take())
        {
            callbacks.push(cb);
        }
        if let Some((_, Some(cb))) = self.legacy_present.take() {
            callbacks.push(cb);
        }
        callbacks
    }

    fn cancel_all(&mut self) -> Vec<ReleaseCallback> {
        let mut callbacks = self.cancel_v9();
        callbacks.extend(self.cancel_legacy());
        callbacks
    }

    fn prune_retired_slots(&mut self) {
        self.retired_slots
            .retain(|(done, _)| !done.load(Ordering::Acquire));
    }

    fn retire_slot(&mut self, done: Arc<AtomicBool>, slot: FrameSlot) {
        self.prune_retired_slots();
        if !done.load(Ordering::Acquire) {
            self.retired_slots.push((done, slot));
        }
    }

    fn retire_cached_slot(&mut self, cached: CachedPushedSlot) {
        if let Some(done) = cached.in_flight
            && !done.load(Ordering::Acquire)
        {
            self.retired_slots.push((done, cached.slot));
        }
    }

    fn retire_all_pushed_slots(&mut self) {
        self.active_pushed_slot = None;
        let slots = std::mem::take(&mut self.pushed_slots);
        for (_, cached) in slots {
            self.retire_cached_slot(cached);
        }
    }

    fn evict_lru_pushed_slot(&mut self) {
        let active = self.active_pushed_slot;
        let victim = self
            .pushed_slots
            .iter()
            .filter(|(key, cached)| Some(**key) != active && !cached.is_in_flight())
            .min_by_key(|(_, cached)| cached.last_used)
            .or_else(|| {
                self.pushed_slots
                    .iter()
                    .filter(|(key, _)| Some(**key) != active)
                    .min_by_key(|(_, cached)| cached.last_used)
            })
            .map(|(key, _)| *key);
        if let Some(key) = victim
            && let Some(evicted) = self.pushed_slots.remove(&key)
        {
            self.retire_cached_slot(evicted);
        }
    }

    fn insert_pushed_slot(&mut self, slot_key: u64, cached: CachedPushedSlot) {
        self.prune_retired_slots();
        if let Some(old) = self.pushed_slots.remove(&slot_key) {
            self.retire_cached_slot(old);
        } else if self.pushed_slots.len() >= MAX_PUSHED_DMABUF_SLOTS {
            self.evict_lru_pushed_slot();
        }
        self.pushed_slots.insert(slot_key, cached);
    }
}

fn fire_callbacks(callbacks: Vec<ReleaseCallback>) {
    for cb in callbacks {
        cb();
    }
}

impl Drop for LiveFrame {
    fn drop(&mut self) {
        #[cfg(feature = "own-drawing")]
        if let Some((id, drawing)) = self.own.take()
            && let Some(drawing) = drawing.upgrade()
        {
            drawing.let_go_of_image(id.0);
        }
        if let Some((_, object)) = self.compositor_slot.take() {
            object.destroy();
        }
        let callbacks = self.cancel_all();
        self.shm_staging = None;
        self.pushed_slots.clear();
        self.active_pushed_slot = None;
        self.retired_slots.clear();
        self.compositor_acquire = None;
        self.drm_device = None;
        fire_callbacks(callbacks);
    }
}

impl PartialEq for FrameSink {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl fmt::Debug for FrameSink {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("FrameSink")
            .field("size", &self.0.borrow().size)
            .finish()
    }
}

impl FrameSink {
    pub(crate) fn headless() -> Self {
        Self(Rc::new(RefCell::new(LiveFrame {
            display: None,
            #[cfg(feature = "own-drawing")]
            own: None,
            compositor: None,
            compositor_slot: None,
            pending_v9: None,
            v9_generation: 0,
            pending_v9_acquire: None,
            v9_fallback_release: None,
            legacy_present: None,
            legacy_generation: 0,
            pending_legacy_watch: None,
            shm_staging: None,
            pushed_slots: HashMap::new(),
            pushed_slot_use: 0,
            active_pushed_slot: None,
            pushed_slot_epoch: 0,
            retired_slots: Vec::new(),
            drm_device: None,
            compositor_acquire: None,
            surface: None,
            size: None,
            pusher: None,
        })))
    }

    /// Size in pixels of the frame currently held, if any.
    pub fn size(&self) -> Option<(u32, u32)> {
        self.0.borrow().size
    }

    /// Returns a `Send + Sync + Clone` handle for pushing pixel frames from
    /// background decode threads directly to this sink on the main loop
    /// without rebuilding the app's view tree.
    pub fn pusher(&self) -> FramePusher {
        let mut live = self.0.borrow_mut();
        if let Some(relay) = &live.pusher {
            return relay.pusher.clone();
        }
        let slot: Arc<Mutex<Option<PendingFrame>>> = Arc::new(Mutex::new(None));
        let slot_epoch = Arc::new(AtomicU64::new(0));
        let (wake, woken) = async_channel::bounded::<()>(1);
        let pusher = FramePusher {
            slot: Arc::clone(&slot),
            slot_epoch: Arc::clone(&slot_epoch),
            wake,
        };
        let weak = Rc::downgrade(&self.0);
        let task = meridian_loop::Task::start(async move {
            while woken.recv().await.is_ok() {
                let Some(rc) = weak.upgrade() else {
                    break;
                };
                let epoch = slot_epoch.load(Ordering::Acquire);
                {
                    let mut live = rc.borrow_mut();
                    if live.pushed_slot_epoch != epoch {
                        live.retire_all_pushed_slots();
                        live.prune_retired_slots();
                        live.pushed_slot_epoch = epoch;
                    }
                }
                let frame = slot.lock().ok().and_then(|mut guard| guard.take());
                let Some(frame) = frame else {
                    continue;
                };
                let sink = FrameSink(rc);
                match frame {
                    PendingFrame::Clear => sink.clear(),
                    PendingFrame::Pixels {
                        width,
                        height,
                        stride,
                        pixels,
                        damage,
                    } => {
                        sink.update_pixels_damaged(width, height, stride, &pixels, &damage);
                    }
                    PendingFrame::Dmabuf(pending) => {
                        sink.deliver_pushed_dmabuf(pending);
                    }
                }
            }
        });
        live.pusher = Some(PusherRelay {
            pusher: pusher.clone(),
            _task: task,
        });
        pusher
    }

    fn deliver_pushed_dmabuf(&self, mut pending: PendingDmabuf) {
        let Some(released) = pending.released.take() else {
            return;
        };
        let dmabuf = &pending.dmabuf;
        if dmabuf.width == 0
            || dmabuf.height == 0
            || dmabuf.planes.is_empty()
            || dmabuf.planes.len() > MAX_DMABUF_PLANES
        {
            released();
            return;
        }
        if self.0.borrow().display.is_none() {
            self.0.borrow_mut().size = Some((dmabuf.width, dmabuf.height));
            released();
            return;
        }
        let acquire = pending.acquire_sync_file.take();
        if let Some(slot_key) = pending.slot_key {
            self.deliver_pushed_dmabuf_slot(slot_key, dmabuf, acquire, released);
            return;
        }
        let borrowed = dmabuf.borrowed_planes();
        let desc = Dmabuf {
            width: dmabuf.width,
            height: dmabuf.height,
            fourcc: dmabuf.fourcc,
            modifier: dmabuf.modifier,
            planes: &borrowed,
            encoding: dmabuf.encoding,
        };
        if acquire.is_some() {
            match self.import_dmabuf(desc) {
                Ok(slot) => {
                    let (done, wrapped) = wrap_release(released);
                    if let Err(error) = self.present(&slot, &[], acquire, Some(wrapped)) {
                        tracing::warn!("cannot present pushed dmabuf: {error}");
                    } else {
                        let mut live = self.0.borrow_mut();
                        live.active_pushed_slot = None;
                        live.retire_slot(done, slot);
                    }
                }
                Err(error) => {
                    tracing::warn!("cannot import pushed dmabuf: {error}");
                    released();
                }
            }
            return;
        }
        {
            let mut live = self.0.borrow_mut();
            live.active_pushed_slot = None;
            live.prune_retired_slots();
        }
        if !self.update_dmabuf(desc, released) {
            tracing::warn!("cannot update frame sink from pushed dmabuf");
        }
        self.0.borrow_mut().prune_retired_slots();
    }

    fn deliver_pushed_dmabuf_slot(
        &self,
        slot_key: u64,
        dmabuf: &OwnedDmabuf,
        acquire: Option<OwnedFd>,
        released: ReleaseCallback,
    ) {
        let plane_ids = dmabuf_plane_ids(dmabuf);
        let matches_cache = plane_ids.as_ref().is_some_and(|ids| {
            self.0
                .borrow()
                .pushed_slots
                .get(&slot_key)
                .is_some_and(|c| {
                    c.width == dmabuf.width
                        && c.height == dmabuf.height
                        && c.fourcc == dmabuf.fourcc
                        && c.modifier == dmabuf.modifier
                        && c.encoding == dmabuf.encoding
                        && c.plane_ids == *ids
                })
        });
        if !matches_cache {
            let borrowed = dmabuf.borrowed_planes();
            let desc = Dmabuf {
                width: dmabuf.width,
                height: dmabuf.height,
                fourcc: dmabuf.fourcc,
                modifier: dmabuf.modifier,
                planes: &borrowed,
                encoding: dmabuf.encoding,
            };
            match self.import_dmabuf(desc) {
                Ok(imported) => {
                    self.0.borrow_mut().insert_pushed_slot(
                        slot_key,
                        CachedPushedSlot {
                            width: dmabuf.width,
                            height: dmabuf.height,
                            fourcc: dmabuf.fourcc,
                            modifier: dmabuf.modifier,
                            encoding: dmabuf.encoding,
                            plane_ids: plane_ids.unwrap_or_default(),
                            slot: imported,
                            last_used: 0,
                            in_flight: None,
                        },
                    );
                }
                Err(error) => {
                    tracing::warn!("cannot import pushed dmabuf slot {slot_key}: {error}");
                    released();
                    return;
                }
            }
        }
        // Temporarily extract the cached slot to avoid holding a `RefCell`
        // borrow across `FrameSink::present`.
        let cached = self.0.borrow_mut().pushed_slots.remove(&slot_key);
        if let Some(mut cached) = cached {
            let (done, wrapped) = wrap_release(released);
            let result = self.present(&cached.slot, &[], acquire, Some(wrapped));
            let mut live = self.0.borrow_mut();
            live.prune_retired_slots();
            live.pushed_slot_use = live.pushed_slot_use.wrapping_add(1);
            cached.last_used = live.pushed_slot_use;
            if result.is_ok() {
                cached.in_flight = (!done.load(Ordering::Acquire)).then_some(done);
                live.active_pushed_slot = Some(slot_key);
            }
            live.pushed_slots.insert(slot_key, cached);
            if let Err(error) = result {
                tracing::warn!("cannot present pushed dmabuf slot {slot_key}: {error}");
            }
        } else {
            released();
        }
    }

    /// Pre-imports a 1..=4 plane GPU dmabuf for zero-overhead presentation via
    /// [`Self::present`].
    ///
    /// # Errors
    /// Returns [`FrameError`] if dmabuf import or Wayland buffer creation fails.
    pub fn import_dmabuf(&self, dmabuf: Dmabuf<'_>) -> Result<FrameSlot, FrameError> {
        validate_dmabuf_planes(dmabuf)?;
        let live = self.0.borrow();
        let display = live.display()?;
        #[cfg(feature = "own-drawing")]
        if let Canvases::Own(drawing) = &display.0.globals.canvases {
            let texture = drawing.import_dmabuf_texture(dmabuf)?;
            return Ok(FrameSlot(FrameSlotInner::Own {
                size: (dmabuf.width, dmabuf.height),
                texture,
            }));
        }
        let mut pictures = display.0.pictures.borrow_mut();
        #[cfg_attr(
            not(feature = "own-drawing"),
            expect(
                irrefutable_let_patterns,
                reason = "only Compositor variant exists without own-drawing"
            )
        )]
        let Canvases::Compositor(manager) = pictures.canvases.clone() else {
            return Err(FrameError::Unsupported("compositor draws no canvases"));
        };
        let dmabuf_global = pictures
            .dmabuf
            .as_ref()
            .ok_or(FrameError::Unsupported("no zwp_linux_dmabuf_v1"))?;
        let released: Released = Arc::new(Mutex::new(None));
        let buffer = create_dmabuf_wl_buffer(dmabuf_global, &pictures.handle, dmabuf, released)?;
        let id = match pictures.next_handle() {
            Ok(id) => id,
            Err(error) => {
                buffer.destroy();
                let _ = display.0.connection.flush();
                return Err(io::Error::other(error).into());
            }
        };
        let object = create_canvas_image(
            &manager,
            id.0,
            &buffer,
            dmabuf.encoding,
            &pictures.handle,
            (dmabuf.width, dmabuf.height),
        );
        let connection = display.0.connection.clone();
        let _ = connection.flush();
        Ok(FrameSlot(FrameSlotInner::Compositor {
            id,
            size: (dmabuf.width, dmabuf.height),
            object,
            buffer: Some(buffer),
            release: Rc::new(RefCell::new(None)),
            connection,
        }))
    }

    /// Pre-imports an external `vk::Image` and `vk::ImageView` created on
    /// [`Display::shared_vulkan`]. Fails when running on the compositor canvas.
    ///
    /// # Errors
    /// Returns [`FrameError::Unsupported`] when not running under `OwnDrawing`.
    #[cfg(feature = "own-drawing")]
    #[expect(
        clippy::too_many_arguments,
        reason = "external Vulkan image import takes raw handles and metadata"
    )]
    pub fn import_shared_texture(
        &self,
        image: vk::Image,
        view: vk::ImageView,
        format: meridian_vulkan::Format,
        size: (u32, u32),
        layout: vk::ImageLayout,
        y_inverted: bool,
        owner: Arc<dyn Any + Send + Sync>,
    ) -> Result<FrameSlot, FrameError> {
        let live = self.0.borrow();
        let display = live.display()?;
        let Canvases::Own(drawing) = &display.0.globals.canvases else {
            return Err(FrameError::Unsupported(
                "shared Vulkan textures require OwnDrawing",
            ));
        };
        let texture =
            drawing.import_external_image(image, view, format, size, layout, y_inverted, owner);
        Ok(FrameSlot(FrameSlotInner::Own { size, texture }))
    }

    pub(crate) fn attach_surface(&self, surface_id: &wayland_client::backend::ObjectId) {
        let ready = {
            let mut live = self.0.borrow_mut();
            live.surface = Some(surface_id.clone());
            let Some(slot_id) = live.compositor_slot.as_ref().map(|(id, _)| *id) else {
                return;
            };
            let Some(display) = live.display.clone() else {
                return;
            };
            #[cfg_attr(
                not(feature = "own-drawing"),
                expect(
                    irrefutable_let_patterns,
                    reason = "only Compositor variant exists without own-drawing"
                )
            )]
            let Canvases::Compositor(manager) = display.0.globals.canvases.clone() else {
                return;
            };
            let Some((wl_surface, canvas)) = display
                .canvas_for(surface_id)
                .filter(|(_, c)| c.version() >= 9)
            else {
                return;
            };
            let Some(pending) = live.pending_v9.take() else {
                return;
            };
            (slot_id, display, manager, wl_surface, canvas, pending)
        };
        let (slot_id, display, manager, wl_surface, canvas, mut pending) = ready;
        let mut released = ReleaseGuard::new(pending.released.take());
        if let Err(error) = submit_v9_present(
            &self.0,
            self.0.borrow_mut(),
            &display,
            &manager,
            &wl_surface,
            &canvas,
            slot_id,
            pending,
            &mut released,
            false,
            false,
        ) {
            tracing::warn!("cannot present pending frame: {error}");
        }
    }

    /// Presents a pre-imported [`FrameSlot`] with optional partial `damage`
    /// and explicit `acquire_sync_file` / `released` completion callback.
    ///
    /// `released` runs once a subsequent frame or [`Self::clear`] replaces this
    /// slot and all GPU passes reading it have completed (or once superseded
    /// before a surface attaches). Callers should keep at least two slots in
    /// flight.
    ///
    /// # Errors
    /// Returns [`FrameError`] if the slot belongs to another backend or the
    /// compositor canvas protocol does not support image slots.
    pub fn present(
        &self,
        slot: &FrameSlot,
        damage: &[DamageRect],
        acquire_sync_file: Option<OwnedFd>,
        released: Option<Box<dyn FnOnce() + Send + 'static>>,
    ) -> Result<(), FrameError> {
        let mut released = ReleaseGuard::new(released);
        let live = self.0.borrow_mut();
        let backend = live.display()?.0.globals.canvases.clone();
        match (backend, &slot.0) {
            #[cfg(feature = "own-drawing")]
            (Canvases::Own(drawing), FrameSlotInner::Own { size, texture }) => present_own(
                live,
                &drawing,
                *size,
                texture,
                damage,
                acquire_sync_file,
                &mut released,
            ),
            (
                Canvases::Compositor(manager),
                FrameSlotInner::Compositor {
                    id: source_id,
                    size,
                    release: slot_release,
                    ..
                },
            ) => {
                if manager.version() < 9 {
                    present_compositor_legacy(
                        &self.0,
                        live,
                        *source_id,
                        *size,
                        acquire_sync_file,
                        released.take(),
                    );
                    return Ok(());
                }
                present_compositor(
                    &self.0,
                    live,
                    &manager,
                    *source_id,
                    *size,
                    slot_release,
                    damage,
                    acquire_sync_file,
                    &mut released,
                )
            }
            #[cfg(feature = "own-drawing")]
            _ => Err(FrameError::Unsupported(
                "frame slot does not match display backend",
            )),
        }
    }

    /// Replaces the frame with a 1..=4 plane GPU dmabuf without rebuilding the
    /// view tree. Invokes `released` once the previous or replaced buffer is no
    /// longer in use.
    pub fn update_dmabuf(
        &self,
        dmabuf: Dmabuf<'_>,
        released: impl FnOnce() + Send + 'static,
    ) -> bool {
        if validate_dmabuf_planes(dmabuf).is_err() {
            released();
            return false;
        }
        #[cfg_attr(
            not(feature = "own-drawing"),
            expect(unused_mut, reason = "mut needed only by own-drawing")
        )]
        let mut live = self.0.borrow_mut();
        let Some(display) = live.display.clone() else {
            drop(live);
            released();
            return false;
        };
        #[cfg(feature = "own-drawing")]
        if let Canvases::Own(drawing) = &display.0.globals.canvases {
            let drawing = Rc::clone(drawing);
            let mut released = ReleaseGuard::new(Some(Box::new(released)));
            let Ok(id) = populate_own_slot(&live, &display.0.pictures, &drawing, |id| {
                let texture = drawing.import_dmabuf_texture(dmabuf)?;
                let held = released
                    .take()
                    .map(|cb| scene::Held::new(OwnRelease::new(cb)));
                drawing.update_slot_texture(id.0, texture, held, Vec::new());
                Ok::<(), meridian_vulkan::VulkanError>(())
            }) else {
                drop(live);
                return false;
            };
            live.own = Some((id, Rc::downgrade(&drawing)));
            live.size = Some((dmabuf.width, dmabuf.height));
            drawing.all_due();
            display.0.heard.borrow_mut().changed = true;
            drop(live);
            display.tell();
            return true;
        }
        drop(live);
        let Some(image) = display.image_from_dmabuf(dmabuf, released) else {
            return false;
        };
        let mut live = self.0.borrow_mut();
        if let Some((_, object)) = live.compositor_slot.take() {
            object.destroy();
        }
        let callbacks = live.cancel_all();
        live.active_pushed_slot = None;
        live.shm_staging = None;
        live.size = Some(image.size());
        live.compositor = Some(image);
        display.0.heard.borrow_mut().changed = true;
        drop(live);
        fire_callbacks(callbacks);
        self.0.borrow_mut().prune_retired_slots();
        display.flush();
        display.tell();
        true
    }

    /// Replaces the frame with premultiplied ARGB8888 pixels without
    /// rebuilding the view tree.
    pub fn update_pixels(&self, width: u32, height: u32, stride: u32, pixels: &[u8]) -> bool {
        self.update_pixels_damaged(width, height, stride, pixels, &[])
    }

    /// Uploads premultiplied ARGB8888 pixels with optional partial `damage`
    /// regions, reusing the underlying texture under `OwnDrawing` when sizes match.
    pub fn update_pixels_damaged(
        &self,
        width: u32,
        height: u32,
        stride: u32,
        pixels: &[u8],
        damage: &[DamageRect],
    ) -> bool {
        let mut live = self.0.borrow_mut();
        #[cfg_attr(
            not(feature = "own-drawing"),
            expect(unused_variables, reason = "display used directly only by own-drawing")
        )]
        let Some(display) = live.display.clone() else {
            if validate_shm_geometry(width, height, stride).is_err()
                || pixels.len() < (stride as usize).saturating_mul(height as usize)
            {
                return false;
            }
            live.size = Some((width, height));
            return true;
        };
        #[cfg(feature = "own-drawing")]
        if let Canvases::Own(drawing) = &display.0.globals.canvases {
            let drawing = Rc::clone(drawing);
            let id = match populate_own_slot(&live, &display.0.pictures, &drawing, |id| {
                drawing.upload_slot_pixels(id.0, (width, height), stride, pixels, damage)
            }) {
                Ok(id) => id,
                Err(Some(error)) => {
                    tracing::warn!("cannot update live pixel frame: {error}");
                    return false;
                }
                Err(None) => return false,
            };
            live.own = Some((id, Rc::downgrade(&drawing)));
            live.size = Some((width, height));
            drawing.all_due();
            display.0.heard.borrow_mut().changed = true;
            drop(live);
            display.tell();
            return true;
        }
        update_compositor_pixels_damaged(&self.0, live, width, height, stride, pixels, damage)
    }

    /// Clears the current frame so views showing this sink draw nothing until
    /// another frame arrives.
    pub fn clear(&self) {
        let mut live = self.0.borrow_mut();
        #[cfg(feature = "own-drawing")]
        if let Some((id, drawing)) = live.own.take()
            && let Some(drawing) = drawing.upgrade()
        {
            drawing.let_go_of_image(id.0);
            drawing.all_due();
        }
        if let Some((_, object)) = live.compositor_slot.take() {
            object.destroy();
        }
        let callbacks = live.cancel_all();
        live.shm_staging = None;
        live.retire_all_pushed_slots();
        live.compositor = None;
        live.size = None;
        let display = live.display.clone();
        if let Some(display) = &display {
            display.0.heard.borrow_mut().changed = true;
        }
        drop(live);
        fire_callbacks(callbacks);
        self.0.borrow_mut().prune_retired_slots();
        if let Some(display) = display {
            display.flush();
            display.tell();
        }
    }

    pub(crate) fn current(&self) -> Option<(ImageId, (u32, u32))> {
        let live = self.0.borrow();
        let size = live.size?;
        #[cfg(feature = "own-drawing")]
        if let Some((id, _)) = &live.own {
            return Some((*id, size));
        }
        if let Some((id, _)) = &live.compositor_slot {
            return Some((*id, size));
        }
        if let Some((id, _)) = &live.legacy_present {
            return Some((*id, size));
        }
        live.compositor.as_ref().map(|img| (img.id(), img.size()))
    }
}

fn copy_damaged_rows(
    dst: &File,
    src: &[u8],
    (width, height, stride): (u32, u32, u32),
    damage: &[DamageRect],
) -> io::Result<usize> {
    let total_len = usize::try_from(u64::from(stride) * u64::from(height))
        .map_err(|_| io::Error::other("pixel buffer length overflow"))?;
    let available = src.len().min(total_len);
    if damage.is_empty() {
        dst.write_all_at(&src[..available], 0)?;
        return Ok(available);
    }
    let stride_usize = usize::try_from(stride).map_err(|_| io::Error::other("stride overflow"))?;
    let mut written = 0_usize;
    for rect in damage {
        let x0 = rect.x.max(0).min(i32::try_from(width).unwrap_or(i32::MAX)) as u32;
        let y0 = rect.y.max(0).min(i32::try_from(height).unwrap_or(i32::MAX)) as u32;
        let x1 = rect
            .x
            .saturating_add(rect.width)
            .max(0)
            .min(i32::try_from(width).unwrap_or(i32::MAX)) as u32;
        let y1 = rect
            .y
            .saturating_add(rect.height)
            .max(0)
            .min(i32::try_from(height).unwrap_or(i32::MAX)) as u32;
        if x1 <= x0 || y1 <= y0 {
            continue;
        }
        let byte_x0 = (x0 as usize).saturating_mul(4).min(stride_usize);
        let byte_x1 = (x1 as usize).saturating_mul(4).min(stride_usize);
        if byte_x1 <= byte_x0 {
            continue;
        }
        for row in y0..y1 {
            let row_offset = (row as usize).saturating_mul(stride_usize);
            let start = row_offset + byte_x0;
            let end = (row_offset + byte_x1).min(available);
            if start < end {
                dst.write_all_at(&src[start..end], start as u64)?;
                written += end - start;
            }
        }
    }
    Ok(written)
}

fn validate_shm_geometry(width: u32, height: u32, stride: u32) -> io::Result<(i32, i32, i32, i32)> {
    if width == 0 || height == 0 || stride == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("empty pixel buffer {width}x{height} stride {stride}"),
        ));
    }
    let min_stride = u64::from(width) * 4;
    if u64::from(stride) < min_stride {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("stride {stride} smaller than row bytes {min_stride}"),
        ));
    }
    let too_large = || io::Error::other(format!("{width}x{height} is too large"));
    let length = i32::try_from(u64::from(stride) * u64::from(height)).map_err(|_| too_large())?;
    let w = i32::try_from(width).map_err(|_| too_large())?;
    let h = i32::try_from(height).map_err(|_| too_large())?;
    let row = i32::try_from(stride).map_err(|_| too_large())?;
    Ok((w, h, row, length))
}

fn allocate_shm_slot(
    display: &Display,
    width: u32,
    height: u32,
    stride: u32,
) -> io::Result<ShmSlot> {
    let (w, h, row, length) = validate_shm_geometry(width, height, stride)?;
    let pictures = display.0.pictures.borrow();
    let shm = pictures
        .shm
        .as_ref()
        .ok_or_else(|| io::Error::other("no wl_shm"))?;
    let file = File::from(rustix::fs::memfd_create(
        "frame-sink",
        rustix::fs::MemfdFlags::CLOEXEC,
    )?);
    file.set_len(u64::from(length.unsigned_abs()))?;
    let busy = Arc::new(AtomicBool::new(false));
    let pool = shm.create_pool(file.as_fd(), length, &pictures.handle, ());
    let buffer = pool.create_buffer(
        0,
        w,
        h,
        row,
        wl_shm::Format::Argb8888,
        &pictures.handle,
        Arc::clone(&busy),
    );
    pool.destroy();
    Ok(ShmSlot {
        file,
        buffer,
        busy,
        pending_damage: None,
    })
}

fn accumulate_slot_damage(slot: &mut ShmSlot, damage: &[DamageRect]) {
    if damage.is_empty() {
        slot.pending_damage = None;
        return;
    }
    if let Some(pending) = &mut slot.pending_damage {
        if pending.len().saturating_add(damage.len()) > MAX_PENDING_DAMAGE_RECTS {
            slot.pending_damage = None;
        } else {
            pending.extend_from_slice(damage);
        }
    }
}

fn pick_and_write_shm_slot(
    display: &Display,
    staging: &mut ShmStaging,
    pixels: &[u8],
    damage: &[DamageRect],
) -> io::Result<(usize, bool)> {
    let geom = (staging.width, staging.height, staging.stride);
    let free = staging
        .slots
        .iter()
        .position(|slot| !slot.busy.load(Ordering::Acquire));
    let slot_idx = match free {
        Some(idx) => idx,
        None if staging.slots.len() < MAX_SHM_STAGING_SLOTS => {
            staging
                .slots
                .push(allocate_shm_slot(display, geom.0, geom.1, geom.2)?);
            staging.slots.len() - 1
        }
        None => return Ok((usize::MAX, false)),
    };
    let slot = &mut staging.slots[slot_idx];
    let full_copy = slot.pending_damage.is_none() || damage.is_empty();
    let mut merged = Vec::new();
    let write_damage: &[DamageRect] = if full_copy {
        &[]
    } else if let Some(pending) = &slot.pending_damage
        && !pending.is_empty()
    {
        merged.reserve(pending.len() + damage.len());
        merged.extend_from_slice(pending);
        merged.extend_from_slice(damage);
        &merged
    } else {
        damage
    };
    copy_damaged_rows(&slot.file, pixels, geom, write_damage)?;
    slot.pending_damage = Some(Vec::new());
    slot.busy.store(true, Ordering::Release);
    for (idx, other) in staging.slots.iter_mut().enumerate() {
        if idx != slot_idx {
            accumulate_slot_damage(other, damage);
        }
    }
    Ok((slot_idx, !full_copy))
}

#[expect(
    clippy::too_many_arguments,
    reason = "commits staged wl_shm frame across v9 and legacy compositor paths"
)]
fn commit_shm_image(
    cell: &Rc<RefCell<LiveFrame>>,
    mut live: std::cell::RefMut<'_, LiveFrame>,
    display: &Display,
    manager: &MeridianCanvasManagerV1,
    source_id: ImageId,
    image_object: MeridianCanvasImageV1,
    size: (u32, u32),
    damage: &[DamageRect],
) -> bool {
    live.active_pushed_slot = None;
    if manager.version() >= 9 {
        let callbacks = live.cancel_legacy();
        if let Some(staging) = &mut live.shm_staging
            && let Some(prev) = staging.presented_image.replace(image_object)
        {
            prev.destroy();
        }
        let dummy_release = Rc::new(RefCell::new(None));
        let mut no_release = ReleaseGuard::new(None);
        let ok = present_compositor(
            cell,
            live,
            manager,
            source_id,
            size,
            &dummy_release,
            damage,
            None,
            &mut no_release,
        )
        .is_ok();
        fire_callbacks(callbacks);
        cell.borrow_mut().prune_retired_slots();
        return ok;
    }
    let callbacks = live.cancel_all();
    let next_image = Image(Rc::new(Held {
        id: source_id,
        size,
        object: Handed::Compositor(image_object),
        connection: display.0.connection.clone(),
    }));
    if let Some((_, object)) = live.compositor_slot.take() {
        object.destroy();
    }
    live.size = Some(size);
    live.compositor = Some(next_image);
    display.0.heard.borrow_mut().changed = true;
    drop(live);
    fire_callbacks(callbacks);
    cell.borrow_mut().prune_retired_slots();
    display.flush();
    display.tell();
    true
}

fn update_compositor_pixels_damaged(
    cell: &Rc<RefCell<LiveFrame>>,
    mut live: std::cell::RefMut<'_, LiveFrame>,
    width: u32,
    height: u32,
    stride: u32,
    pixels: &[u8],
    damage: &[DamageRect],
) -> bool {
    if validate_shm_geometry(width, height, stride).is_err() {
        return false;
    }
    let Some(display) = live.display.clone() else {
        return false;
    };
    #[cfg_attr(
        not(feature = "own-drawing"),
        expect(
            irrefutable_let_patterns,
            reason = "only Compositor variant exists without own-drawing"
        )
    )]
    let Canvases::Compositor(manager) = display.0.globals.canvases.clone() else {
        return false;
    };
    let reuse = live
        .shm_staging
        .as_ref()
        .is_some_and(|s| s.width == width && s.height == height && s.stride == stride);
    if !reuse {
        live.shm_staging = Some(ShmStaging {
            width,
            height,
            stride,
            slots: Vec::new(),
            presented_image: None,
        });
    }
    let Ok((slot_idx, partial)) = pick_and_write_shm_slot(
        &display,
        live.shm_staging.as_mut().expect("staging"),
        pixels,
        damage,
    ) else {
        return false;
    };
    let effective_damage = if partial { damage } else { &[] };
    // Every persistent slot is still in flight; fall back to a one-shot wl_shm
    // upload to avoid mutating an unreleased buffer.
    if slot_idx == usize::MAX {
        drop(live);
        let Some(image) = display.image_from_pixels(width, height, stride, pixels) else {
            return false;
        };
        let mut live = cell.borrow_mut();
        let callbacks = live.cancel_all();
        live.active_pushed_slot = None;
        if let Some((_, object)) = live.compositor_slot.take() {
            object.destroy();
        }
        live.size = Some(image.size());
        live.compositor = Some(image);
        display.0.heard.borrow_mut().changed = true;
        drop(live);
        fire_callbacks(callbacks);
        cell.borrow_mut().prune_retired_slots();
        display.flush();
        display.tell();
        return true;
    }
    // Create the compositor image AFTER writing pixels into the memfd so
    // Meridian's synchronous wl_shm upload reads the updated frame on every call.
    let (source_id, image_object) = {
        let staging = live.shm_staging.as_ref().expect("staging");
        let mut pictures = display.0.pictures.borrow_mut();
        let Ok(id) = pictures.next_handle() else {
            return false;
        };
        let obj = manager.create_image(
            id.0,
            &staging.slots[slot_idx].buffer,
            &pictures.handle,
            (width, height),
        );
        (id, obj)
    };
    commit_shm_image(
        cell,
        live,
        &display,
        &manager,
        source_id,
        image_object,
        (width, height),
        effective_damage,
    )
}

fn present_compositor_legacy(
    cell: &Rc<RefCell<LiveFrame>>,
    mut live: std::cell::RefMut<'_, LiveFrame>,
    source_id: ImageId,
    size: (u32, u32),
    acquire_sync_file: Option<OwnedFd>,
    released: Option<ReleaseCallback>,
) {
    live.legacy_generation = live.legacy_generation.wrapping_add(1);
    let generation = live.legacy_generation;
    let cancelled = live
        .pending_legacy_watch
        .take()
        .and_then(|watch| watch.released.lock().ok().and_then(|mut g| g.take()));
    if let Some(fd) = acquire_sync_file {
        // Wait for the acquire fence asynchronously on the event loop so
        // presentation on pre-v9 compositors never blocks the UI thread.
        let weak = Rc::downgrade(cell);
        let cb_slot = Arc::new(Mutex::new(released));
        let watch_cb = Arc::clone(&cb_slot);
        let source = meridian_loop::readable(fd, move || {
            let cb = watch_cb.lock().ok().and_then(|mut g| g.take());
            if let Some(rc) = weak.upgrade() {
                let mut live = rc.borrow_mut();
                if live.legacy_generation != generation {
                    drop(live);
                    if let Some(cb) = cb {
                        cb();
                    }
                    return false;
                }
                live.pending_legacy_watch = None;
                commit_legacy_present(live, source_id, size, cb);
            } else if let Some(cb) = cb {
                cb();
            }
            false
        });
        if let Ok(source) = source {
            live.pending_legacy_watch = Some(PendingLegacyWatch {
                _source: source,
                released: cb_slot,
            });
            drop(live);
            if let Some(cb) = cancelled {
                cb();
            }
            return;
        }
        let cb = cb_slot.lock().ok().and_then(|mut g| g.take());
        commit_legacy_present(live, source_id, size, cb);
        if let Some(cb) = cancelled {
            cb();
        }
        return;
    }
    commit_legacy_present(live, source_id, size, released);
    if let Some(cb) = cancelled {
        cb();
    }
}

fn commit_legacy_present(
    mut live: std::cell::RefMut<'_, LiveFrame>,
    source_id: ImageId,
    size: (u32, u32),
    released: Option<ReleaseCallback>,
) {
    if let Some((_, object)) = live.compositor_slot.take() {
        object.destroy();
    }
    let mut callbacks = live.cancel_v9();
    if let Some(prev_cb) = live
        .legacy_present
        .replace((source_id, released))
        .and_then(|(_, cb)| cb)
    {
        callbacks.push(prev_cb);
    }
    live.compositor = None;
    live.size = Some(size);
    let display = live.display.clone();
    if let Some(display) = &display {
        display.0.heard.borrow_mut().changed = true;
    }
    drop(live);
    fire_callbacks(callbacks);
    if let Some(display) = display {
        display.flush();
        display.tell();
    }
}

#[cfg(feature = "own-drawing")]
fn present_own(
    mut live: std::cell::RefMut<'_, LiveFrame>,
    drawing: &Rc<OwnDrawing>,
    size: (u32, u32),
    texture: &Texture,
    damage: &[DamageRect],
    acquire_sync_file: Option<OwnedFd>,
    released: &mut ReleaseGuard,
) -> Result<(), FrameError> {
    let display = live.display()?.clone();
    let first_or_resized = live.own.is_none() || live.size != Some(size);
    let id = if let Some((id, _)) = &live.own {
        *id
    } else {
        let id = display
            .0
            .pictures
            .borrow_mut()
            .next_handle()
            .map_err(io::Error::other)?;
        drawing.create_image_slot(id.0);
        id
    };
    if let Some(acquire) = acquire_sync_file {
        drawing.wait_on_canvas(live.surface.as_ref(), acquire);
    }
    let held = released
        .take()
        .map(|cb| scene::Held::new(OwnRelease::new(cb)));
    let buf_damage = damage
        .iter()
        .filter(|r| r.width > 0 && r.height > 0)
        .map(|r| Rectangle::<i32, Buffer>::new((r.x, r.y).into(), (r.width, r.height).into()))
        .collect();
    drawing.update_slot_texture(id.0, texture.clone(), held, buf_damage);
    live.own = Some((id, Rc::downgrade(drawing)));
    live.size = Some(size);
    drawing.mark_due(live.surface.as_ref());
    if first_or_resized {
        display.0.heard.borrow_mut().changed = true;
    }
    drop(live);
    display.tell();
    Ok(())
}

#[expect(
    clippy::too_many_arguments,
    reason = "passes live frame, slot metadata, damage, and explicit sync handles"
)]
fn present_compositor(
    cell: &Rc<RefCell<LiveFrame>>,
    mut live: std::cell::RefMut<'_, LiveFrame>,
    manager: &MeridianCanvasManagerV1,
    source_id: ImageId,
    size: (u32, u32),
    slot_release: &Rc<RefCell<Option<CompositorTimeline>>>,
    damage: &[DamageRect],
    acquire_sync_file: Option<OwnedFd>,
    released: &mut ReleaseGuard,
) -> Result<(), FrameError> {
    if manager.version() < 9 {
        return Err(FrameError::Unsupported(
            "compositor canvas protocol version < 9",
        ));
    }
    let display = live.display()?.clone();
    let first_or_resized = live.compositor_slot.is_none() || live.size != Some(size);
    let slot_id = ensure_compositor_slot(&mut live, manager)?;
    let target = live
        .surface
        .as_ref()
        .and_then(|id| display.canvas_for(id))
        .or_else(|| display.single_canvas())
        .filter(|(_, canvas)| canvas.version() >= 9);
    let mut pending = PendingV9Present {
        source_id,
        size,
        slot_release: Rc::clone(slot_release),
        damage: damage.to_vec(),
        acquire_sync_file,
        released: None,
    };
    let Some((surface, canvas)) = target else {
        pending.released = released.take();
        let canceled = live.queue_pending_v9(pending);
        display.0.heard.borrow_mut().changed = true;
        drop(live);
        fire_callbacks(canceled);
        display.flush();
        display.tell();
        return Ok(());
    };
    submit_v9_present(
        cell,
        live,
        &display,
        manager,
        &surface,
        &canvas,
        slot_id,
        pending,
        released,
        true,
        first_or_resized,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "passes live frame, Wayland targets, slot metadata, and sync handles"
)]
fn submit_v9_present(
    cell: &Rc<RefCell<LiveFrame>>,
    mut live: std::cell::RefMut<'_, LiveFrame>,
    display: &Display,
    manager: &MeridianCanvasManagerV1,
    surface: &WlSurface,
    canvas: &MeridianCanvasV1,
    slot_id: ImageId,
    mut pending: PendingV9Present,
    released: &mut ReleaseGuard,
    commit_now: bool,
    first_or_resized: bool,
) -> Result<(), FrameError> {
    let canceled = live.cancel_pending_v9();
    let acquire = match attach_acquire_sync(&mut live, manager, pending.acquire_sync_file.take()) {
        Ok(acquire) => acquire,
        Err(error) => {
            drop(live);
            fire_callbacks(canceled);
            return Err(error);
        }
    };
    let acq_sync = match acquire {
        AcquireSync::None => (None, 0),
        AcquireSync::Timeline(proxy, pt) => (Some(proxy), pt),
        AcquireSync::WaitFd(fd) => {
            wait_v9_acquire(
                cell,
                live,
                fd,
                pending,
                released,
                first_or_resized,
                canceled,
            );
            return Ok(());
        }
    };
    commit_v9_now(
        live,
        display,
        manager,
        surface,
        canvas,
        slot_id,
        &pending,
        acq_sync,
        released,
        commit_now,
        first_or_resized,
        canceled,
    )
}

fn wait_v9_acquire(
    cell: &Rc<RefCell<LiveFrame>>,
    mut live: std::cell::RefMut<'_, LiveFrame>,
    fd: OwnedFd,
    pending: PendingV9Present,
    released: &mut ReleaseGuard,
    first_or_resized: bool,
    canceled: Vec<ReleaseCallback>,
) {
    let generation = live.v9_generation;
    let weak = Rc::downgrade(cell);
    let watch_weak = Weak::clone(&weak);
    let cb_slot = Arc::new(Mutex::new(released.take()));
    let watch_cb = Arc::clone(&cb_slot);
    let pending_slot = Rc::new(RefCell::new(Some(pending)));
    let watch_pending = Rc::clone(&pending_slot);
    let source = meridian_loop::readable(fd, move || {
        let cb = watch_cb.lock().ok().and_then(|mut g| g.take());
        let Some(pending) = watch_pending.borrow_mut().take() else {
            if let Some(cb) = cb {
                cb();
            }
            return false;
        };
        finish_v9_acquire(&watch_weak, generation, pending, cb, first_or_resized);
        false
    });
    if let Ok(source) = source {
        live.pending_v9_acquire = Some(PendingLegacyWatch {
            _source: source,
            released: cb_slot,
        });
        drop(live);
        fire_callbacks(canceled);
        return;
    }
    let cb = cb_slot.lock().ok().and_then(|mut g| g.take());
    drop(live);
    fire_callbacks(canceled);
    if let Some(pending) = pending_slot.borrow_mut().take() {
        finish_v9_acquire(&weak, generation, pending, cb, first_or_resized);
    } else if let Some(cb) = cb {
        cb();
    }
}

fn finish_v9_acquire(
    weak: &Weak<RefCell<LiveFrame>>,
    generation: u64,
    mut pending: PendingV9Present,
    cb: Option<ReleaseCallback>,
    first_or_resized: bool,
) {
    let mut released = ReleaseGuard::new(cb);
    let Some(rc) = weak.upgrade() else {
        return;
    };
    let mut live = rc.borrow_mut();
    if live.v9_generation != generation {
        return;
    }
    live.pending_v9_acquire = None;
    let Some(slot_id) = live.compositor_slot.as_ref().map(|(id, _)| *id) else {
        return;
    };
    let Some(display) = live.display.clone() else {
        return;
    };
    #[cfg_attr(
        not(feature = "own-drawing"),
        expect(
            irrefutable_let_patterns,
            reason = "only Compositor variant exists without own-drawing"
        )
    )]
    let Canvases::Compositor(manager) = display.0.globals.canvases.clone() else {
        return;
    };
    let target = live
        .surface
        .as_ref()
        .and_then(|id| display.canvas_for(id))
        .or_else(|| display.single_canvas())
        .filter(|(_, canvas)| canvas.version() >= 9);
    let Some((surface, canvas)) = target else {
        pending.released = released.take();
        let canceled = live.queue_pending_v9(pending);
        display.0.heard.borrow_mut().changed = true;
        drop(live);
        fire_callbacks(canceled);
        display.flush();
        display.tell();
        return;
    };
    if let Err(error) = commit_v9_now(
        live,
        &display,
        &manager,
        &surface,
        &canvas,
        slot_id,
        &pending,
        (None, 0),
        &mut released,
        true,
        first_or_resized,
        Vec::new(),
    ) {
        tracing::warn!("cannot present waited frame: {error}");
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "commits v9 image presentation with resolved acquire and release sync"
)]
fn commit_v9_now(
    mut live: std::cell::RefMut<'_, LiveFrame>,
    display: &Display,
    manager: &MeridianCanvasManagerV1,
    surface: &WlSurface,
    canvas: &MeridianCanvasV1,
    slot_id: ImageId,
    pending: &PendingV9Present,
    (acq_tl, acq_pt): (Option<MeridianCanvasTimelineV1>, u64),
    released: &mut ReleaseGuard,
    commit_now: bool,
    first_or_resized: bool,
    mut callbacks: Vec<ReleaseCallback>,
) -> Result<(), FrameError> {
    let (rel_tl, rel_pt) =
        match attach_release_sync(&mut live, manager, &pending.slot_release, released) {
            Ok(sync) => sync,
            Err(error) => {
                drop(live);
                fire_callbacks(callbacks);
                return Err(error);
            }
        };
    let split = |pt: u64| ((pt >> 32) as u32, pt as u32);
    let (acq_hi, acq_lo) = split(acq_pt);
    let (rel_hi, rel_lo) = split(rel_pt);
    for rect in &pending.damage {
        if rect.width > 0 && rect.height > 0 {
            canvas.damage_image(slot_id.0, rect.x, rect.y, rect.width, rect.height);
        }
    }
    canvas.present_image(
        slot_id.0,
        pending.source_id.0,
        acq_tl.as_ref(),
        acq_hi,
        acq_lo,
        rel_tl.as_ref(),
        rel_hi,
        rel_lo,
    );
    if commit_now {
        surface.commit();
    }
    let prev_fallback = match released.take() {
        Some(cb) => live.v9_fallback_release.replace(cb),
        None => live.v9_fallback_release.take(),
    };
    if let Some(cb) = prev_fallback {
        callbacks.push(cb);
    }
    live.size = Some(pending.size);
    if first_or_resized {
        display.0.heard.borrow_mut().changed = true;
    }
    drop(live);
    if commit_now {
        display.flush();
        if first_or_resized {
            display.tell();
        }
    }
    fire_callbacks(callbacks);
    Ok(())
}

fn ensure_compositor_slot(
    live: &mut LiveFrame,
    manager: &MeridianCanvasManagerV1,
) -> Result<ImageId, FrameError> {
    if let Some((id, _)) = &live.compositor_slot {
        return Ok(*id);
    }
    let (id, object) = {
        let mut pictures = live.display()?.0.pictures.borrow_mut();
        let id = pictures.next_handle().map_err(io::Error::other)?;
        let object = manager.create_image_slot(id.0, &pictures.handle, (0, 0));
        (id, object)
    };
    live.compositor_slot = Some((id, object));
    Ok(id)
}

fn attach_acquire_sync(
    live: &mut LiveFrame,
    manager: &MeridianCanvasManagerV1,
    acquire_sync_file: Option<OwnedFd>,
) -> Result<AcquireSync, FrameError> {
    let Some(fd) = acquire_sync_file else {
        return Ok(AcquireSync::None);
    };
    if live.compositor_acquire.is_none()
        && let Some(dev) = live.drm_device()
    {
        let display = live.display()?;
        live.compositor_acquire = CompositorTimeline::new(&dev, manager, &display.0.handle);
    }
    let Some(acq) = live.compositor_acquire.as_mut() else {
        return Ok(AcquireSync::WaitFd(fd));
    };
    acq.next_point += 1;
    let pt = acq.next_point;
    acq.syncobj.signal_after(pt, fd.as_fd())?;
    Ok(AcquireSync::Timeline(acq.proxy.clone(), pt))
}

fn attach_release_sync(
    live: &mut LiveFrame,
    manager: &MeridianCanvasManagerV1,
    slot_release: &RefCell<Option<CompositorTimeline>>,
    released: &mut ReleaseGuard,
) -> Result<(Option<MeridianCanvasTimelineV1>, u64), FrameError> {
    if released.0.is_none() {
        return Ok((None, 0));
    }
    let mut rel_guard = slot_release.borrow_mut();
    if rel_guard.is_none()
        && let Some(dev) = live.drm_device()
    {
        let display = live.display()?;
        *rel_guard = CompositorTimeline::new(&dev, manager, &display.0.handle);
    }
    let Some(rel) = rel_guard.as_mut() else {
        return Ok((None, 0));
    };
    rel.next_point += 1;
    let pt = rel.next_point;
    let evfd = rel.syncobj.eventfd(pt)?;
    let cb_slot = Arc::new(Mutex::new(released.take()));
    let watch_slot = Arc::clone(&cb_slot);
    if let Ok(source) = meridian_loop::readable(evfd, move || {
        if let Ok(mut guard) = watch_slot.lock()
            && let Some(cb) = guard.take()
        {
            cb();
        }
        false
    }) {
        source.keep();
        Ok((Some(rel.proxy.clone()), pt))
    } else {
        released.0 = cb_slot.lock().ok().and_then(|mut g| g.take());
        Ok((None, 0))
    }
}

/// Pixels copied out of the compositor: `height` rows of `width`, `stride`
/// bytes apart, in `wl_shm`'s ARGB8888 in the machine's byte order and
/// premultiplied.
#[derive(Clone, PartialEq, Eq)]
pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub bytes: Vec<u8>,
}

impl Pixels {
    /// The pixels of `png`, premultiplied as the compositor takes them.
    ///
    /// # Errors
    /// When `png` cannot be read as a PNG.
    pub fn from_png(png: &[u8]) -> Result<Self, png::DecodingError> {
        let mut decoder = png::Decoder::new(std::io::Cursor::new(png));
        decoder.set_transformations(png::Transformations::normalize_to_color8());
        let mut reader = decoder.read_info()?;
        let mut bytes = vec![0; reader.output_buffer_size().unwrap_or(0)];
        let frame = reader.next_frame(&mut bytes)?;
        let (width, height) = (frame.width, frame.height);
        let channels = frame.color_type.samples();
        let row = frame.line_size;
        let mut pixels = Vec::with_capacity(width as usize * height as usize * 4);
        for line in bytes.chunks(row).take(height as usize) {
            for pixel in line.chunks(channels).take(width as usize) {
                let (red, green, blue, alpha) = match *pixel {
                    [grey] => (grey, grey, grey, 0xFF),
                    [grey, alpha] => (grey, grey, grey, alpha),
                    [red, green, blue] => (red, green, blue, 0xFF),
                    [red, green, blue, alpha, ..] => (red, green, blue, alpha),
                    _ => (0, 0, 0, 0),
                };
                let premultiplied = |channel: u8| {
                    u8::try_from((u16::from(channel) * u16::from(alpha) + 127) / 255)
                        .unwrap_or(0xFF)
                };
                pixels.extend(
                    u32::from_be_bytes([
                        alpha,
                        premultiplied(red),
                        premultiplied(green),
                        premultiplied(blue),
                    ])
                    .to_ne_bytes(),
                );
            }
        }
        Ok(Self {
            width,
            height,
            stride: width * 4,
            bytes: pixels,
        })
    }

    /// Straight RGBA rows with no gaps, as PNGs and notifications take
    /// them.
    #[must_use]
    pub fn straight(&self) -> Vec<u8> {
        let row = self.stride as usize;
        let mut straight = Vec::with_capacity(self.width as usize * self.height as usize * 4);
        for line in self.bytes.chunks(row).take(self.height as usize) {
            for pixel in line.chunks_exact(4).take(self.width as usize) {
                let [alpha, red, green, blue] =
                    u32::from_ne_bytes([pixel[0], pixel[1], pixel[2], pixel[3]]).to_be_bytes();
                let unmultiplied = |channel: u8| match alpha {
                    0 => 0,
                    0xFF => channel,
                    _ => u8::try_from(
                        (u32::from(channel) * 255 + u32::from(alpha) / 2) / u32::from(alpha),
                    )
                    .unwrap_or(0xFF),
                };
                straight.extend([
                    unmultiplied(red),
                    unmultiplied(green),
                    unmultiplied(blue),
                    alpha,
                ]);
            }
        }
        straight
    }

    /// The pixels as a PNG, written fast or squeezed `small`.
    ///
    /// # Errors
    /// When the PNG cannot be written.
    pub fn png(&self, small: bool) -> Result<Vec<u8>, png::EncodingError> {
        let mut png = Vec::new();
        let mut encoder = png::Encoder::new(&mut png, self.width, self.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(if small {
            png::Compression::Balanced
        } else {
            png::Compression::Fast
        });
        let mut writer = encoder.write_header()?;
        writer.write_image_data(&self.straight())?;
        writer.finish()?;
        Ok(png)
    }
}

impl fmt::Debug for Pixels {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Pixels")
            .field("width", &self.width)
            .field("height", &self.height)
            .finish_non_exhaustive()
    }
}

/// A 1..=4 plane buffer on the GPU: a DRM fourcc and modifier, plane
/// descriptors, and optional YUV color encoding.
#[derive(Debug, Clone, Copy)]
pub struct Dmabuf<'a> {
    pub width: u32,
    pub height: u32,
    pub fourcc: u32,
    pub modifier: u64,
    pub planes: &'a [DmabufPlane<'a>],
    pub encoding: ColorEncoding,
}

fn validate_dmabuf_planes(dmabuf: Dmabuf<'_>) -> io::Result<()> {
    if dmabuf.width == 0 || dmabuf.height == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("empty dmabuf {}x{}", dmabuf.width, dmabuf.height),
        ));
    }
    if dmabuf.planes.is_empty() || dmabuf.planes.len() > MAX_DMABUF_PLANES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "dmabuf plane count {} outside 1..={MAX_DMABUF_PLANES}",
                dmabuf.planes.len()
            ),
        ));
    }
    Ok(())
}

fn create_dmabuf_wl_buffer(
    dmabuf_global: &ZwpLinuxDmabufV1,
    handle: &QueueHandle<Heard>,
    dmabuf: Dmabuf<'_>,
    released: Released,
) -> io::Result<WlBuffer> {
    validate_dmabuf_planes(dmabuf)?;
    let width =
        i32::try_from(dmabuf.width).map_err(|_| io::Error::other("dmabuf width out of range"))?;
    let height =
        i32::try_from(dmabuf.height).map_err(|_| io::Error::other("dmabuf height out of range"))?;
    let params = dmabuf_global.create_params(handle, ());
    let mod_hi = (dmabuf.modifier >> 32) as u32;
    let mod_lo = (dmabuf.modifier & 0xffff_ffff) as u32;
    for (index, plane) in dmabuf.planes.iter().enumerate() {
        params.add(
            plane.fd,
            u32::try_from(index).unwrap_or(0),
            plane.offset,
            plane.stride,
            mod_hi,
            mod_lo,
        );
    }
    let buffer = params.create_immed(
        width,
        height,
        dmabuf.fourcc,
        zwp_linux_buffer_params_v1::Flags::empty(),
        handle,
        released,
    );
    params.destroy();
    Ok(buffer)
}

fn create_canvas_image(
    manager: &MeridianCanvasManagerV1,
    id: u32,
    buffer: &WlBuffer,
    encoding: ColorEncoding,
    handle: &QueueHandle<Heard>,
    size: (u32, u32),
) -> MeridianCanvasImageV1 {
    if manager.version() >= 10 && encoding != ColorEncoding::default() {
        manager.create_encoded_image(
            id,
            buffer,
            encoding.matrix.wire(),
            u32::from(encoding.full_range),
            handle,
            size,
        )
    } else {
        manager.create_image(id, buffer, handle, size)
    }
}

#[cfg(feature = "own-drawing")]
fn populate_own_slot<E>(
    live: &LiveFrame,
    pictures: &RefCell<crate::picture::Pictures>,
    drawing: &OwnDrawing,
    populate: impl FnOnce(ImageId) -> Result<(), E>,
) -> Result<ImageId, Option<E>> {
    let (id, created) = if let Some((id, _)) = &live.own {
        (*id, false)
    } else {
        let Ok(id) = pictures.borrow_mut().next_handle() else {
            return Err(None);
        };
        drawing.create_image_slot(id.0);
        (id, true)
    };
    if let Err(error) = populate(id) {
        if created {
            drawing.let_go_of_image(id.0);
        }
        return Err(Some(error));
    }
    Ok(id)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kept {
    Copied,
    UntilReleased,
}

type Released = Arc<Mutex<Option<ReleaseCallback>>>;

fn hand_over_pictures(
    pictures: &mut crate::picture::Pictures,
    width: u32,
    height: u32,
    encoding: ColorEncoding,
    make: impl FnOnce(&crate::picture::Pictures) -> io::Result<(WlBuffer, Kept)>,
) -> io::Result<(ImageId, Handed)> {
    let (buffer, kept) = make(pictures)?;
    #[cfg_attr(
        not(feature = "own-drawing"),
        expect(
            irrefutable_let_patterns,
            reason = "only Compositor variant exists without own-drawing"
        )
    )]
    let Canvases::Compositor(manager) = pictures.canvases.clone() else {
        buffer.destroy();
        return Err(io::Error::other("the compositor draws no canvases"));
    };
    let id = match pictures.next_handle() {
        Ok(id) => id,
        Err(error) => {
            buffer.destroy();
            return Err(error);
        }
    };
    let object = Handed::Compositor(create_canvas_image(
        &manager,
        id.0,
        &buffer,
        encoding,
        &pictures.handle,
        (width, height),
    ));
    if kept == Kept::Copied {
        buffer.destroy();
    }
    Ok((id, object))
}

#[cfg(feature = "own-drawing")]
fn take_own_image(
    pictures: &RefCell<crate::picture::Pictures>,
    connection: &Connection,
    drawing: &Rc<OwnDrawing>,
    size: (u32, u32),
    take: impl FnOnce(&OwnDrawing, u32) -> Result<(), meridian_vulkan::VulkanError>,
    released: Option<ReleaseCallback>,
) -> Option<Image> {
    let mut released = ReleaseGuard::new(released);
    let id = pictures
        .borrow_mut()
        .next_handle()
        .inspect_err(|error| tracing::warn!("cannot take an image: {error}"))
        .ok()?;
    take(drawing, id.0)
        .inspect_err(|error| tracing::warn!("cannot take an image: {error}"))
        .ok()?;
    Some(Image(Rc::new(Held {
        id,
        size,
        object: Handed::Own {
            id: id.0,
            drawing: Rc::downgrade(drawing),
            released: RefCell::new(released.take().map(|cb| cb as Box<dyn FnOnce()>)),
        },
        connection: connection.clone(),
    })))
}

impl Display {
    /// Creates a live [`FrameSink`] that updates video or camera frames in
    /// place without rebuilding the app's view tree.
    pub fn frame_sink(&self) -> FrameSink {
        FrameSink(Rc::new(RefCell::new(LiveFrame {
            display: Some(self.clone()),
            #[cfg(feature = "own-drawing")]
            own: None,
            compositor: None,
            compositor_slot: None,
            pending_v9: None,
            v9_generation: 0,
            pending_v9_acquire: None,
            v9_fallback_release: None,
            legacy_present: None,
            legacy_generation: 0,
            pending_legacy_watch: None,
            shm_staging: None,
            pushed_slots: HashMap::new(),
            pushed_slot_use: 0,
            active_pushed_slot: None,
            pushed_slot_epoch: 0,
            retired_slots: Vec::new(),
            drm_device: None,
            compositor_acquire: None,
            surface: None,
            size: None,
            pusher: None,
        })))
    }

    /// An image of `height` rows of `width` pixels, `stride` bytes apart
    /// in `pixels`, in `wl_shm`'s ARGB8888 in the machine's byte order and
    /// premultiplied; none when the compositor cannot take it.
    pub fn image_from_pixels(
        &self,
        width: u32,
        height: u32,
        stride: u32,
        pixels: &[u8],
    ) -> Option<Image> {
        #[cfg(feature = "own-drawing")]
        if let Canvases::Own(drawing) = &self.0.globals.canvases {
            return self.own_image(
                drawing,
                (width, height),
                |drawing, id| drawing.image(id, (width, height), stride, pixels),
                None,
            );
        }
        self.hand_over(width, height, ColorEncoding::default(), |pictures| {
            let buffer = pictures.shm_buffer("image", width, height, stride, pixels)?;
            Ok((buffer, Kept::Copied))
        })
    }

    /// An image the compositor reads from `dmabuf` (1..=4 planes) for as long as
    /// it is held or drawn; `released` is told once it is done with it, when
    /// what is in the buffer may change. None when the compositor cannot
    /// take buffers on the GPU.
    pub fn image_from_dmabuf(
        &self,
        dmabuf: Dmabuf<'_>,
        released: impl FnOnce() + Send + 'static,
    ) -> Option<Image> {
        if validate_dmabuf_planes(dmabuf).is_err() {
            released();
            return None;
        }
        #[cfg(feature = "own-drawing")]
        if let Canvases::Own(drawing) = &self.0.globals.canvases {
            return self.own_image(
                drawing,
                (dmabuf.width, dmabuf.height),
                |drawing, id| drawing.image_of_dmabuf(id, dmabuf),
                Some(Box::new(released)),
            );
        }
        let released: Released = Arc::new(Mutex::new(Some(Box::new(released))));
        let on_failure = Arc::clone(&released);
        let image = self.hand_over(
            dmabuf.width,
            dmabuf.height,
            dmabuf.encoding,
            move |pictures| {
                let dmabuf_global = pictures
                    .dmabuf
                    .as_ref()
                    .ok_or_else(|| io::Error::other("no zwp_linux_dmabuf_v1"))?;
                let buffer =
                    create_dmabuf_wl_buffer(dmabuf_global, &pictures.handle, dmabuf, released)?;
                Ok((buffer, Kept::UntilReleased))
            },
        );
        if image.is_none()
            && let Some(cb) = on_failure.lock().ok().and_then(|mut guard| guard.take())
        {
            cb();
        }
        image
    }

    pub(crate) fn hand_out_pictured(&self) {
        let pictured = std::mem::take(&mut self.0.heard.borrow_mut().pictured);
        for (id, size) in pictured {
            let Some(Picturing { object, ready }) =
                self.0.pictures.borrow_mut().picturing.remove(&id)
            else {
                continue;
            };
            let image = size.map(|size| {
                Image(Rc::new(Held {
                    id,
                    size,
                    object: Handed::Compositor(object.clone()),
                    connection: self.0.connection.clone(),
                }))
            });
            if image.is_none() {
                object.destroy();
                self.flush();
            }
            ready(image);
        }
    }

    fn hand_over(
        &self,
        width: u32,
        height: u32,
        encoding: ColorEncoding,
        make: impl FnOnce(&crate::picture::Pictures) -> io::Result<(WlBuffer, Kept)>,
    ) -> Option<Image> {
        let handed = hand_over_pictures(
            &mut self.0.pictures.borrow_mut(),
            width,
            height,
            encoding,
            make,
        );
        let (id, object) = match handed {
            Ok(handed) => handed,
            Err(error) => {
                tracing::warn!("cannot hand an image over: {error}");
                self.flush();
                return None;
            }
        };
        self.flush();
        Some(Image(Rc::new(Held {
            id,
            size: (width, height),
            object,
            connection: self.0.connection.clone(),
        })))
    }

    #[cfg(feature = "own-drawing")]
    fn own_image(
        &self,
        drawing: &Rc<OwnDrawing>,
        size: (u32, u32),
        take: impl FnOnce(&OwnDrawing, u32) -> Result<(), meridian_vulkan::VulkanError>,
        released: Option<ReleaseCallback>,
    ) -> Option<Image> {
        take_own_image(
            &self.0.pictures,
            &self.0.connection,
            drawing,
            size,
            take,
            released,
        )
    }
}

wayland_client::delegate_noop!(Heard: ignore ZwpLinuxBufferParamsV1);

impl Dispatch<ZwpLinuxDmabufV1, ()> for Heard {
    fn event(
        _: &mut Self,
        _: &ZwpLinuxDmabufV1,
        _: zwp_linux_dmabuf_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlBuffer, Arc<AtomicBool>> for Heard {
    fn event(
        _: &mut Self,
        _: &WlBuffer,
        event: wl_buffer::Event,
        busy: &Arc<AtomicBool>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = event {
            busy.store(false, Ordering::Release);
        }
    }
}

impl Dispatch<WlBuffer, Released> for Heard {
    fn event(
        _: &mut Self,
        buffer: &WlBuffer,
        event: wl_buffer::Event,
        released: &Released,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let wl_buffer::Event::Release = event else {
            return;
        };
        buffer.destroy();
        if let Some(released) = released.lock().ok().and_then(|mut told| told.take()) {
            released();
        }
    }
}

impl Dispatch<MeridianCanvasImageV1, ImageId> for Heard {
    fn event(
        heard: &mut Self,
        _: &MeridianCanvasImageV1,
        event: meridian_canvas_image_v1::Event,
        id: &ImageId,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let size = match event {
            meridian_canvas_image_v1::Event::Ready { width, height } => Some((width, height)),
            meridian_canvas_image_v1::Event::Failed { reason } => {
                tracing::warn!("the compositor cannot picture an output: {reason}");
                None
            }
            _ => return,
        };
        heard.pictured.push((*id, size));
    }
}

impl Dispatch<MeridianCanvasImageV1, (u32, u32)> for Heard {
    fn event(
        _: &mut Self,
        _: &MeridianCanvasImageV1,
        event: meridian_canvas_image_v1::Event,
        (width, height): &(u32, u32),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // Images of buffers are ready as they are made.
        if let meridian_canvas_image_v1::Event::Failed { reason } = event {
            tracing::warn!("the compositor cannot draw an image of {width}x{height}: {reason}");
        }
    }
}

impl crate::meridian::OutputPictures for Display {
    fn picture_output(
        &self,
        output: &str,
        cursors: bool,
        ready: impl FnOnce(Option<Image>) + 'static,
    ) {
        let asked = self.output(output).and_then(|output| {
            let mut pictures = self.0.pictures.borrow_mut();
            let manager = match &pictures.canvases {
                Canvases::Compositor(manager) if manager.version() >= 2 => manager.clone(),
                Canvases::Compositor(_) => {
                    tracing::warn!("the compositor pictures no outputs");
                    return None;
                }
                #[cfg(feature = "own-drawing")]
                Canvases::Own(_) => {
                    tracing::warn!("the compositor pictures no outputs");
                    return None;
                }
            };
            let id = pictures
                .next_handle()
                .inspect_err(|error| tracing::warn!("cannot picture {output:?}: {error}"))
                .ok()?;
            let object =
                manager.capture_output(id.0, &output, u32::from(cursors), &pictures.handle, id);
            Some((id, object))
        });
        let Some((id, object)) = asked else {
            ready(None);
            return;
        };
        self.0.pictures.borrow_mut().picturing.insert(
            id,
            Picturing {
                object,
                ready: Box::new(ready),
            },
        );
        self.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::Pixels;

    #[test]
    fn a_png_read_back_is_the_pixels_it_was_written_from() {
        // Half see-through red, and opaque blue, premultiplied.
        let argb = |pixel: [u8; 4]| u32::from_be_bytes(pixel).to_ne_bytes();
        let bytes = [argb([0x80, 0x80, 0, 0]), argb([0xFF, 0, 0, 0xFF])].concat();
        let pixels = Pixels {
            width: 2,
            height: 1,
            stride: 8,
            bytes,
        };
        let png = pixels.png(false).unwrap();
        assert_eq!(pixels.straight(), [0xFF, 0, 0, 0x80, 0, 0, 0xFF, 0xFF]);
        assert_eq!(Pixels::from_png(&png).unwrap(), pixels);
    }

    #[cfg(feature = "own-drawing")]
    #[test]
    fn own_release_defers_until_drop_after_fenced() {
        use meridian_vulkan::Fenced;
        use std::{
            sync::{
                Arc,
                atomic::{AtomicBool, Ordering},
            },
            time::Duration,
        };

        let mut loop_ = meridian_loop::Loop::new().expect("loop");
        let fired = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&fired);
        let guard = super::OwnRelease::new(Box::new(move || {
            flag.store(true, Ordering::SeqCst);
        }));

        // Create a pipe fd whose read end becomes readable once write_fd closes.
        let (read_fd, write_fd) = rustix::pipe::pipe().expect("pipe");
        assert!(guard.fenced(std::os::fd::AsFd::as_fd(&read_fd)));
        assert!(
            !fired.load(Ordering::SeqCst),
            "fenced must not fire synchronously"
        );
        drop(guard);
        assert!(
            !fired.load(Ordering::SeqCst),
            "must wait for fence fd readability"
        );
        drop(write_fd);
        loop_.turn(Some(Duration::from_millis(50))).expect("turn");
        assert!(
            fired.load(Ordering::SeqCst),
            "must fire once fence fd becomes readable"
        );
    }

    #[test]
    fn frame_fit_exact_crop_math_avoids_stretch() {
        // Texture larger than widget: crop to widget physical size.
        let room = (200.0_f32, 100.0_f32);
        let scale = 2.0_f32;
        let tex_larger = (400_u32, 300_u32);
        let dst_w = room.0.min(tex_larger.0 as f32).max(0.0);
        let dst_h = room.1.min(tex_larger.1 as f32).max(0.0);
        assert_eq!((dst_w, dst_h), (200.0, 100.0));
        assert_eq!((dst_w / scale, dst_h / scale), (100.0, 50.0));

        // Texture smaller than widget (mid-grow): clamp dst rect to texture size.
        let tex_smaller = (120_u32, 80_u32);
        let dst_w = room.0.min(tex_smaller.0 as f32).max(0.0);
        let dst_h = room.1.min(tex_smaller.1 as f32).max(0.0);
        assert_eq!((dst_w, dst_h), (120.0, 80.0));
        assert_eq!((dst_w / scale, dst_h / scale), (60.0, 40.0));
    }

    #[test]
    fn copy_damaged_rows_updates_only_clamped_damage_rects() {
        use std::{fs::File, io::Read, io::Seek};

        let file = File::from(
            rustix::fs::memfd_create("damage-test", rustix::fs::MemfdFlags::CLOEXEC).unwrap(),
        );
        // 4x4 ARGB8888 buffer (stride 16, total 64 bytes), initialized to 0x11.
        let initial = vec![0x11_u8; 64];
        let written = super::copy_damaged_rows(&file, &initial, (4, 4, 16), &[]).unwrap();
        assert_eq!(written, 64);

        // Update only 2x2 rect at (1, 1) with 0xEE, plus an out-of-bounds rect that clamps safely.
        let updated = vec![0xEE_u8; 64];
        let damage = [
            super::DamageRect {
                x: 1,
                y: 1,
                width: 2,
                height: 2,
            },
            super::DamageRect {
                x: 10,
                y: 10,
                width: 4,
                height: 4,
            },
        ];
        let written = super::copy_damaged_rows(&file, &updated, (4, 4, 16), &damage).unwrap();
        assert_eq!(written, 2 * 2 * 4);

        let mut reader = file;
        reader.rewind().unwrap();
        let mut buf = Vec::new();
        reader.read_to_end(&mut buf).unwrap();
        assert_eq!(buf.len(), 64);
        for y in 0..4 {
            for x in 0..4 {
                let off = y * 16 + x * 4;
                let expected = if (1..3).contains(&x) && (1..3).contains(&y) {
                    [0xEE; 4]
                } else {
                    [0x11; 4]
                };
                assert_eq!(&buf[off..off + 4], &expected, "pixel ({x}, {y})");
            }
        }
    }

    #[test]
    fn validate_shm_geometry_rejects_empty_and_undersized_strides() {
        assert!(super::validate_shm_geometry(0, 4, 16).is_err());
        assert!(super::validate_shm_geometry(4, 0, 16).is_err());
        assert!(super::validate_shm_geometry(4, 4, 0).is_err());
        assert!(super::validate_shm_geometry(4, 4, 12).is_err());
        assert_eq!(
            super::validate_shm_geometry(4, 4, 16).unwrap(),
            (4, 4, 16, 64)
        );
    }

    #[test]
    fn sender_frame_sink_and_pusher_deliver_frames_without_rebuilding_views() {
        use std::cell::Cell;

        fn assert_send_sync<T: Send + Sync + Clone>() {}

        struct Player {
            sink: super::FrameSink,
            builds: Cell<usize>,
        }
        impl crate::App for Player {
            type Message = ();
            fn update(&mut self, (): ()) {}
            fn body(&self, _: &crate::Context) -> crate::Body<()> {
                self.builds.set(self.builds.get() + 1);
                crate::Body::page(crate::Page::new(crate::frame_sink(&self.sink)))
            }
        }

        assert_send_sync::<super::FramePusher>();

        let mut driver = crate::testing::AppDriver::new(|sender| Player {
            sink: sender.frame_sink(),
            builds: Cell::new(0),
        });
        let initial_builds = driver.with(|app| app.builds.get());
        let pusher = driver.with(|app| app.sink.pusher());
        assert!(pusher.is_connected());

        // Push two frames from a background thread; latest coalesces onto the sink.
        let worker = pusher.clone();
        std::thread::spawn(move || {
            assert!(worker.push_pixels(4, 4, 16, vec![0xAA; 64]));
            assert!(worker.push_pixels(8, 6, 32, vec![0xBB; 192]));
        })
        .join()
        .expect("worker thread");

        driver.run_until("pushed frame reaches sink", |d| {
            d.with(|app| app.sink.size()) == Some((8, 6))
        });
        assert_eq!(
            driver.with(|app| app.builds.get()),
            initial_builds,
            "FramePusher must update pixels without rebuilding App::body()"
        );

        assert!(pusher.clear());
        driver.run_until("clear reaches sink", |d| {
            d.with(|app| app.sink.size()).is_none()
        });
        assert_eq!(driver.with(|app| app.builds.get()), initial_builds);

        drop(driver);
        assert!(
            !pusher.is_connected(),
            "dropping FrameSink must disconnect FramePusher"
        );
        assert!(!pusher.push_pixels(2, 2, 8, vec![0; 16]));
    }

    #[test]
    fn dmabuf_plane_validation_enforces_bounds_and_accepts_multiplane_nv12() {
        use std::os::fd::AsFd;

        let fd = rustix::fs::memfd_create("nv12-test", rustix::fs::MemfdFlags::CLOEXEC).unwrap();
        let one = super::DmabufPlane {
            fd: fd.as_fd(),
            offset: 0,
            stride: 64,
        };
        let two = [
            one,
            super::DmabufPlane {
                fd: fd.as_fd(),
                offset: 64 * 32,
                stride: 64,
            },
        ];
        let five = [one, one, one, one, one];

        let valid = super::Dmabuf {
            width: 64,
            height: 32,
            fourcc: drm_fourcc::DrmFourcc::Nv12 as u32,
            modifier: 0,
            planes: &two,
            encoding: super::ColorEncoding::FULL_BT601,
        };
        assert!(super::validate_dmabuf_planes(valid).is_ok());

        let empty_planes = super::Dmabuf {
            planes: &[],
            ..valid
        };
        assert!(super::validate_dmabuf_planes(empty_planes).is_err());

        let too_many_planes = super::Dmabuf {
            planes: &five,
            ..valid
        };
        assert!(super::validate_dmabuf_planes(too_many_planes).is_err());

        let zero_size = super::Dmabuf { width: 0, ..valid };
        assert!(super::validate_dmabuf_planes(zero_size).is_err());
    }

    #[test]
    fn frame_pusher_dmabuf_coalesces_and_releases_every_frame_without_rebuilds() {
        use std::{
            cell::Cell,
            sync::{
                Arc,
                atomic::{AtomicUsize, Ordering},
            },
        };

        struct Camera {
            sink: super::FrameSink,
            builds: Cell<usize>,
        }
        impl crate::App for Camera {
            type Message = ();
            fn update(&mut self, (): ()) {}
            fn body(&self, _: &crate::Context) -> crate::Body<()> {
                self.builds.set(self.builds.get() + 1);
                crate::Body::page(crate::Page::new(crate::frame_sink_contain(&self.sink)))
            }
        }

        let make_nv12 = |width, height| {
            let y =
                rustix::fs::memfd_create("y", rustix::fs::MemfdFlags::CLOEXEC).expect("memfd y");
            let uv =
                rustix::fs::memfd_create("uv", rustix::fs::MemfdFlags::CLOEXEC).expect("memfd uv");
            super::OwnedDmabuf {
                width,
                height,
                fourcc: drm_fourcc::DrmFourcc::Nv12 as u32,
                modifier: 0,
                planes: vec![
                    super::OwnedDmabufPlane {
                        fd: y,
                        offset: 0,
                        stride: width,
                    },
                    super::OwnedDmabufPlane {
                        fd: uv,
                        offset: 0,
                        stride: width,
                    },
                ],
                encoding: super::ColorEncoding::FULL_BT709,
            }
        };

        let mut driver = crate::testing::AppDriver::new(|sender| Camera {
            sink: sender.frame_sink(),
            builds: Cell::new(0),
        });
        let initial_builds = driver.with(|app| app.builds.get());
        let pusher = driver.with(|app| app.sink.pusher());
        let released = Arc::new(AtomicUsize::new(0));

        let worker = pusher.clone();
        let r1 = Arc::clone(&released);
        let r2 = Arc::clone(&released);
        std::thread::spawn(move || {
            assert!(worker.push_dmabuf(make_nv12(320, 240), None, move || {
                r1.fetch_add(1, Ordering::SeqCst);
            }));
            assert!(
                worker.push_dmabuf_slot(0, make_nv12(640, 480), None, move || {
                    r2.fetch_add(1, Ordering::SeqCst);
                })
            );
        })
        .join()
        .expect("worker thread");

        driver.run_until("pushed dmabuf reaches sink", |d| {
            d.with(|app| app.sink.size()) == Some((640, 480))
        });
        assert_eq!(released.load(Ordering::SeqCst), 2);
        assert_eq!(driver.with(|app| app.builds.get()), initial_builds);

        drop(driver);
        let r3 = Arc::clone(&released);
        assert!(!pusher.push_dmabuf(make_nv12(160, 120), None, move || {
            r3.fetch_add(1, Ordering::SeqCst);
        }));
        assert_eq!(
            released.load(Ordering::SeqCst),
            3,
            "disconnected push must still release caller buffer"
        );
    }

    #[test]
    fn dmabuf_plane_ids_distinguish_reallocated_fds_and_release_guard_runs_on_drop() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };

        let make = || {
            let fd = rustix::fs::memfd_create("slot-id", rustix::fs::MemfdFlags::CLOEXEC)
                .expect("memfd");
            super::OwnedDmabuf {
                width: 64,
                height: 64,
                fourcc: drm_fourcc::DrmFourcc::Nv12 as u32,
                modifier: 0,
                planes: vec![super::OwnedDmabufPlane {
                    fd,
                    offset: 0,
                    stride: 64,
                }],
                encoding: super::ColorEncoding::LIMITED_BT709,
            }
        };
        let first = make();
        let second = make();
        let id1 = super::dmabuf_plane_ids(&first).expect("fstat first");
        let id2 = super::dmabuf_plane_ids(&second).expect("fstat second");
        assert_ne!(id1, id2);

        let fired = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&fired);
        {
            let _guard = super::ReleaseGuard::new(Some(Box::new(move || {
                flag.store(true, Ordering::SeqCst);
            })));
        }
        assert!(fired.load(Ordering::SeqCst));
    }

    #[test]
    fn attach_acquire_sync_preserves_fence_fd_without_drm_device() {
        use std::{fs::File, io::Write, os::unix::net::UnixStream};
        use wayland_client::{Connection, Proxy};

        let (client, _server) = UnixStream::pair().expect("socket pair");
        let connection = Connection::from_socket(client).expect("wayland connection");
        let manager = super::MeridianCanvasManagerV1::inert(connection.backend().downgrade());
        let sink = super::FrameSink::headless();
        let (read_fd, write_fd) = rustix::pipe::pipe().expect("pipe");
        let mut writer = File::from(write_fd);

        let mut live = sink.0.borrow_mut();
        let kept_sync =
            super::attach_acquire_sync(&mut live, &manager, Some(read_fd)).expect("acquire sync");
        assert!(
            writer.write_all(b"1").is_ok(),
            "acquire sync fd must stay open when no drm syncobj device is available"
        );
        drop(kept_sync);
    }

    #[test]
    fn attach_release_sync_defers_callback_without_drm_device() {
        use std::{
            cell::RefCell,
            os::unix::net::UnixStream,
            sync::{
                Arc,
                atomic::{AtomicBool, Ordering},
            },
        };
        use wayland_client::{Connection, Proxy};

        let (client, _server) = UnixStream::pair().expect("socket pair");
        let connection = Connection::from_socket(client).expect("wayland connection");
        let manager = super::MeridianCanvasManagerV1::inert(connection.backend().downgrade());
        let sink = super::FrameSink::headless();
        let fired = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&fired);
        let mut guard = super::ReleaseGuard::new(Some(Box::new(move || {
            flag.store(true, Ordering::SeqCst);
        })));
        let slot_release = RefCell::new(None);

        let mut live = sink.0.borrow_mut();
        let _rel = super::attach_release_sync(&mut live, &manager, &slot_release, &mut guard)
            .expect("release sync");
        assert!(
            !fired.load(Ordering::SeqCst),
            "release callback must not run before presentation when drm_device is None"
        );
        drop(live);
        drop(guard);
        assert!(fired.load(Ordering::SeqCst));
    }

    fn test_connection() -> (wayland_client::Connection, std::os::unix::net::UnixStream) {
        let (client, server) = std::os::unix::net::UnixStream::pair().expect("socket pair");
        let connection = wayland_client::Connection::from_socket(client).expect("connection");
        (connection, server)
    }

    fn inert_slot(connection: &wayland_client::Connection, id: u32) -> super::FrameSlot {
        use wayland_client::Proxy;

        super::FrameSlot(super::FrameSlotInner::Compositor {
            id: meridian_canvas::ImageId(id),
            size: (64, 64),
            object: super::MeridianCanvasImageV1::inert(connection.backend().downgrade()),
            buffer: None,
            release: std::rc::Rc::new(std::cell::RefCell::new(None)),
            connection: connection.clone(),
        })
    }

    fn test_cached_slot(
        connection: &wayland_client::Connection,
        id: u32,
        last_used: u64,
        in_flight: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    ) -> super::CachedPushedSlot {
        super::CachedPushedSlot {
            width: 64,
            height: 64,
            fourcc: drm_fourcc::DrmFourcc::Nv12 as u32,
            modifier: 0,
            encoding: super::ColorEncoding::LIMITED_BT709,
            plane_ids: vec![(0, u64::from(id))],
            slot: inert_slot(connection, id),
            last_used,
            in_flight,
        }
    }

    fn flag_callback() -> (
        std::sync::Arc<std::sync::atomic::AtomicBool>,
        super::ReleaseCallback,
    ) {
        let fired = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = std::sync::Arc::clone(&fired);
        let cb: super::ReleaseCallback = Box::new(move || {
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        (fired, cb)
    }

    #[test]
    fn pending_v9_preserves_sync_until_superseded_or_cleared() {
        use std::{cell::RefCell, fs::File, io::Write, rc::Rc, sync::atomic::Ordering};

        let sink = super::FrameSink::headless();
        let (read_one, pipe_one) = rustix::pipe::pipe().expect("pipe one");
        let mut tx_one = File::from(pipe_one);
        let (fired_one, cb_one) = flag_callback();
        let pending_one = super::PendingV9Present {
            source_id: meridian_canvas::ImageId(1),
            size: (64, 64),
            slot_release: Rc::new(RefCell::new(None)),
            damage: Vec::new(),
            acquire_sync_file: Some(read_one),
            released: Some(cb_one),
        };

        let canceled = sink.0.borrow_mut().queue_pending_v9(pending_one);
        super::fire_callbacks(canceled);
        assert!(!fired_one.load(Ordering::SeqCst));
        assert!(tx_one.write_all(b"1").is_ok());

        let (read_two, pipe_two) = rustix::pipe::pipe().expect("pipe two");
        let mut tx_two = File::from(pipe_two);
        let (fired_two, cb_two) = flag_callback();
        let pending_two = super::PendingV9Present {
            source_id: meridian_canvas::ImageId(2),
            size: (128, 64),
            slot_release: Rc::new(RefCell::new(None)),
            damage: Vec::new(),
            acquire_sync_file: Some(read_two),
            released: Some(cb_two),
        };
        let canceled = sink.0.borrow_mut().queue_pending_v9(pending_two);
        super::fire_callbacks(canceled);
        assert!(fired_one.load(Ordering::SeqCst));
        assert!(!fired_two.load(Ordering::SeqCst));
        assert!(tx_two.write_all(b"1").is_ok());

        sink.clear();
        assert!(fired_two.load(Ordering::SeqCst));
        assert!(sink.0.borrow().pending_v9.is_none());
    }

    #[test]
    fn retired_ephemeral_slots_stay_alive_until_released() {
        use std::sync::atomic::Ordering;

        let (connection, _server) = test_connection();
        let sink = super::FrameSink::headless();
        let (fired_one, cb_one) = flag_callback();
        let (fired_two, cb_two) = flag_callback();
        let (done_one, wrapped_one) = super::wrap_release(cb_one);
        let (done_two, wrapped_two) = super::wrap_release(cb_two);

        {
            let mut live = sink.0.borrow_mut();
            live.retire_slot(done_one, inert_slot(&connection, 1));
            live.retire_slot(done_two, inert_slot(&connection, 2));
            assert_eq!(live.retired_slots.len(), 2);
        }

        wrapped_one();
        assert!(fired_one.load(Ordering::SeqCst));
        {
            let mut live = sink.0.borrow_mut();
            live.prune_retired_slots();
            assert_eq!(live.retired_slots.len(), 1);
        }

        wrapped_two();
        assert!(fired_two.load(Ordering::SeqCst));
        {
            let mut live = sink.0.borrow_mut();
            live.prune_retired_slots();
            assert!(live.retired_slots.is_empty());
        }
    }

    #[test]
    fn pushed_slots_evict_lru_without_dropping_active_or_in_flight() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };

        let (connection, _server) = test_connection();
        let sink = super::FrameSink::headless();
        let in_flight_one = Arc::new(AtomicBool::new(false));
        let mut live = sink.0.borrow_mut();
        for key in 0..super::MAX_PUSHED_DMABUF_SLOTS as u64 {
            let flag = (key == 1).then(|| Arc::clone(&in_flight_one));
            live.insert_pushed_slot(
                key,
                test_cached_slot(&connection, key as u32 + 1, key + 1, flag),
            );
        }
        live.active_pushed_slot = Some(0);

        live.insert_pushed_slot(16, test_cached_slot(&connection, 17, 100, None));
        assert_eq!(live.pushed_slots.len(), super::MAX_PUSHED_DMABUF_SLOTS);
        assert!(live.pushed_slots.contains_key(&0));
        assert!(live.pushed_slots.contains_key(&1));
        assert!(!live.pushed_slots.contains_key(&2));
        assert!(live.pushed_slots.contains_key(&16));

        for (&key, cached) in &mut live.pushed_slots {
            if key != 0 && key != 1 {
                cached.in_flight = Some(Arc::new(AtomicBool::new(false)));
            }
        }
        live.insert_pushed_slot(17, test_cached_slot(&connection, 18, 101, None));
        assert!(live.pushed_slots.contains_key(&0));
        assert!(!live.pushed_slots.contains_key(&1));
        assert_eq!(live.retired_slots.len(), 1);

        in_flight_one.store(true, Ordering::Release);
        live.prune_retired_slots();
        assert!(live.retired_slots.is_empty());
    }

    #[test]
    fn wait_v9_acquire_defers_until_fence_readable_or_clear() {
        use std::{cell::RefCell, rc::Rc, sync::atomic::Ordering, time::Duration};

        let mut loop_ = meridian_loop::Loop::new().expect("event loop");
        let sink = super::FrameSink::headless();

        let (read_one, write_one) = rustix::pipe::pipe().expect("pipe one");
        let (fired_one, cb_one) = flag_callback();
        let pending_one = super::PendingV9Present {
            source_id: meridian_canvas::ImageId(1),
            size: (64, 64),
            slot_release: Rc::new(RefCell::new(None)),
            damage: Vec::new(),
            acquire_sync_file: None,
            released: None,
        };
        let mut guard_one = super::ReleaseGuard::new(Some(cb_one));
        super::wait_v9_acquire(
            &sink.0,
            sink.0.borrow_mut(),
            read_one,
            pending_one,
            &mut guard_one,
            true,
            Vec::new(),
        );
        loop_.turn(Some(Duration::from_millis(10))).expect("turn");
        assert!(!fired_one.load(Ordering::SeqCst));
        sink.clear();
        assert!(fired_one.load(Ordering::SeqCst));
        drop(write_one);

        let (read_two, write_two) = rustix::pipe::pipe().expect("pipe two");
        let (fired_two, cb_two) = flag_callback();
        let pending_two = super::PendingV9Present {
            source_id: meridian_canvas::ImageId(2),
            size: (64, 64),
            slot_release: Rc::new(RefCell::new(None)),
            damage: Vec::new(),
            acquire_sync_file: None,
            released: None,
        };
        let mut guard_two = super::ReleaseGuard::new(Some(cb_two));
        super::wait_v9_acquire(
            &sink.0,
            sink.0.borrow_mut(),
            read_two,
            pending_two,
            &mut guard_two,
            true,
            Vec::new(),
        );
        assert!(!fired_two.load(Ordering::SeqCst));
        drop(write_two);
        loop_.turn(Some(Duration::from_millis(50))).expect("turn");
        assert!(fired_two.load(Ordering::SeqCst));
        assert!(sink.0.borrow().pending_v9_acquire.is_none());
    }

    #[cfg(feature = "own-drawing")]
    fn test_own_context() -> (
        wayland_client::Connection,
        std::os::unix::net::UnixStream,
        std::rc::Rc<crate::drawing::OwnDrawing>,
        std::cell::RefCell<crate::picture::Pictures>,
    ) {
        use std::{
            cell::RefCell,
            rc::{Rc, Weak},
        };
        use wayland_client::{Proxy, protocol::wl_compositor::WlCompositor};

        let (connection, server) = test_connection();
        let queue = connection.new_event_queue::<crate::display::Heard>();
        let bound = crate::drawing::Bound {
            compositor: WlCompositor::inert(connection.backend().downgrade()),
            shm: None,
            dmabuf: None,
            fractional: None,
            viewporter: None,
            effects: None,
            syncobj: None,
            presentation: None,
        };
        let drawing = Rc::new(
            crate::drawing::OwnDrawing::open(None, bound, &[], queue.handle())
                .expect("software OwnDrawing"),
        );
        let pictures = RefCell::new(crate::picture::Pictures::new(
            crate::display::Canvases::Own(Rc::clone(&drawing)),
            (None, None),
            queue.handle(),
            Weak::new(),
        ));
        (connection, server, drawing, pictures)
    }

    #[cfg(feature = "own-drawing")]
    #[test]
    fn take_own_image_runs_release_callback_on_import_error_and_drop() {
        use std::{os::fd::AsFd, sync::atomic::Ordering};

        let (connection, _server, drawing, pictures) = test_own_context();
        let memfd =
            rustix::fs::memfd_create("bad-dmabuf", rustix::fs::MemfdFlags::CLOEXEC).expect("memfd");
        let plane = super::DmabufPlane {
            fd: memfd.as_fd(),
            offset: 0,
            stride: 64,
        };
        let bad_dmabuf = super::Dmabuf {
            width: 16,
            height: 16,
            fourcc: drm_fourcc::DrmFourcc::Argb8888 as u32,
            modifier: 0,
            planes: &[plane],
            encoding: super::ColorEncoding::default(),
        };

        let (fired_err, cb_err) = flag_callback();
        let failed = super::take_own_image(
            &pictures,
            &connection,
            &drawing,
            (16, 16),
            |drawing, id| drawing.image_of_dmabuf(id, bad_dmabuf),
            Some(cb_err),
        );
        assert!(failed.is_none());
        assert!(
            fired_err.load(Ordering::SeqCst),
            "own_image must run release callback when import fails"
        );

        let (fired_ok, cb_ok) = flag_callback();
        let image = super::take_own_image(
            &pictures,
            &connection,
            &drawing,
            (2, 2),
            |drawing, id| drawing.image(id, (2, 2), 8, &[0xFF; 16]),
            Some(cb_ok),
        )
        .expect("valid own image");
        assert!(!fired_ok.load(Ordering::SeqCst));
        drop(image);
        assert!(fired_ok.load(Ordering::SeqCst));
    }

    #[cfg(feature = "own-drawing")]
    #[test]
    fn populate_own_slot_rolls_back_initial_slot_and_keeps_existing_slot() {
        use std::rc::Rc;

        let (_connection, _server, drawing, pictures) = test_own_context();
        let sink = super::FrameSink::headless();

        let err = super::populate_own_slot(&sink.0.borrow(), &pictures, &drawing, |id| {
            drawing.upload_slot_pixels(id.0, (0, 0), 0, &[], &[])
        });
        assert!(matches!(err, Err(Some(_))));
        assert!(sink.0.borrow().own.is_none());

        let id = super::populate_own_slot(&sink.0.borrow(), &pictures, &drawing, |id| {
            drawing.upload_slot_pixels(id.0, (2, 2), 8, &[0xAA; 16], &[])
        })
        .expect("initial pixel upload");
        sink.0.borrow_mut().own = Some((id, Rc::downgrade(&drawing)));

        let err = super::populate_own_slot(&sink.0.borrow(), &pictures, &drawing, |id| {
            drawing.upload_slot_pixels(id.0, (0, 0), 0, &[], &[])
        });
        assert!(matches!(err, Err(Some(_))));

        let reuse = super::populate_own_slot(&sink.0.borrow(), &pictures, &drawing, |id| {
            drawing.upload_slot_pixels(
                id.0,
                (2, 2),
                8,
                &[0xBB; 16],
                &[super::DamageRect {
                    x: 0,
                    y: 0,
                    width: 1,
                    height: 1,
                }],
            )
        });
        assert_eq!(reuse.expect("reuse existing slot"), id);
    }

    #[cfg(feature = "own-drawing")]
    #[test]
    fn hand_over_pictures_rejects_non_compositor_backend() {
        use wayland_client::{Proxy, protocol::wl_buffer::WlBuffer};

        let (connection, _server, _drawing, pictures) = test_own_context();
        let buffer = WlBuffer::inert(connection.backend().downgrade());
        let outcome = super::hand_over_pictures(
            &mut pictures.borrow_mut(),
            16,
            16,
            super::ColorEncoding::default(),
            |_| Ok((buffer, super::Kept::UntilReleased)),
        );
        assert!(outcome.is_err());
    }
}
