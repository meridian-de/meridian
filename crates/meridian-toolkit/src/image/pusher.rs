use std::{
    collections::HashMap,
    fmt,
    os::fd::OwnedFd,
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

use super::{
    ReleaseCallback,
    dmabuf::{ColorEncoding, Dmabuf, MAX_DMABUF_PLANES, OwnedDmabuf, dmabuf_plane_ids},
    shm::MAX_PENDING_DAMAGE_RECTS,
    sink::{DamageRect, FrameSink, FrameSlot, LiveFrame},
};

pub(super) const MAX_PUSHED_DMABUF_SLOTS: usize = 16;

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

struct PendingSlotPresent {
    slot_key: u64,
    acquire_sync_file: Option<OwnedFd>,
    released: Option<ReleaseCallback>,
}

impl Drop for PendingSlotPresent {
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
    PresentSlot(PendingSlotPresent),
    Clear,
}

#[derive(Default)]
struct PusherState {
    pending_registrations: Vec<(u64, OwnedDmabuf)>,
    registered_slots: HashMap<u64, (u32, u32)>,
    pending_frame: Option<PendingFrame>,
}

fn valid_dmabuf(dmabuf: &OwnedDmabuf) -> bool {
    dmabuf.width > 0
        && dmabuf.height > 0
        && !dmabuf.planes.is_empty()
        && dmabuf.planes.len() <= MAX_DMABUF_PLANES
}

/// Thread-safe handle that delivers pixel or dmabuf frames to a [`FrameSink`]
/// on the main loop without sending component messages or rebuilding the view tree.
///
/// Only the latest undelivered frame is retained per sink so producers faster
/// than the display coalesce automatically without unbounded queueing.
#[derive(Clone)]
pub struct FramePusher {
    state: Arc<Mutex<PusherState>>,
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
        let Ok(mut state) = self.state.lock() else {
            return false;
        };
        let slot = &mut state.pending_frame;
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
        drop(state);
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

    /// Registers a pooled multi-plane GPU [`OwnedDmabuf`] under `slot_key` so
    /// subsequent frames can be presented by key via [`Self::present_dmabuf_slot`]
    /// without duplicating plane file descriptors on every frame.
    ///
    /// Returns `false` if the dmabuf geometry is invalid or the sink was dropped.
    pub fn register_dmabuf_slot(&self, slot_key: u64, dmabuf: OwnedDmabuf) -> bool {
        if !valid_dmabuf(&dmabuf) || self.wake.is_closed() {
            return false;
        }
        let Ok(mut state) = self.state.lock() else {
            return false;
        };
        state
            .registered_slots
            .insert(slot_key, (dmabuf.width, dmabuf.height));
        state
            .pending_registrations
            .retain(|(existing, _)| *existing != slot_key);
        state.pending_registrations.push((slot_key, dmabuf));
        drop(state);
        self.notify_main()
    }

    /// Presents a registered dmabuf slot identified by `slot_key` (registered
    /// via [`Self::register_dmabuf_slot`] or [`Self::push_dmabuf_slot`])
    /// without duplicating plane file descriptors per frame.
    ///
    /// `released` always runs once the frame is superseded, dropped, rejected,
    /// or finished being read by the GPU/compositor. Returns `false` if
    /// `slot_key` is unregistered or the sink was dropped.
    pub fn present_dmabuf_slot(
        &self,
        slot_key: u64,
        acquire_sync_file: Option<OwnedFd>,
        released: impl FnOnce() + Send + 'static,
    ) -> bool {
        let pending = PendingSlotPresent {
            slot_key,
            acquire_sync_file,
            released: Some(Box::new(released)),
        };
        if self.wake.is_closed() {
            return false;
        }
        let Ok(mut state) = self.state.lock() else {
            return false;
        };
        if !state.registered_slots.contains_key(&slot_key) {
            return false;
        }
        state.pending_frame = Some(PendingFrame::PresentSlot(pending));
        drop(state);
        self.notify_main()
    }

    fn queue_dmabuf(
        &self,
        slot_key: Option<u64>,
        dmabuf: OwnedDmabuf,
        acquire_sync_file: Option<OwnedFd>,
        released: ReleaseCallback,
    ) -> bool {
        let valid_slot = slot_key
            .filter(|_| valid_dmabuf(&dmabuf))
            .map(|key| (key, (dmabuf.width, dmabuf.height)));
        let pending = PendingDmabuf {
            slot_key,
            dmabuf,
            acquire_sync_file,
            released: Some(released),
        };
        if self.wake.is_closed() {
            return false;
        }
        let Ok(mut state) = self.state.lock() else {
            return false;
        };
        if let Some((key, size)) = valid_slot {
            state.registered_slots.insert(key, size);
        }
        state.pending_frame = Some(PendingFrame::Dmabuf(pending));
        drop(state);
        self.notify_main()
    }

    /// Clears cached pre-imported dmabuf slots on the next main-loop delivery
    /// (for example when a decoder or capture ring buffer reallocates its pool).
    pub fn invalidate_slots(&self) {
        self.slot_epoch.fetch_add(1, Ordering::Release);
        if let Ok(mut state) = self.state.lock() {
            state.pending_registrations.clear();
            state.registered_slots.clear();
            if matches!(state.pending_frame, Some(PendingFrame::PresentSlot(_))) {
                state.pending_frame = None;
            }
        }
        let _ = self.notify_main();
    }

    /// Clears the sink's current frame on the main loop. Returns `false` if
    /// the sink was dropped.
    pub fn clear(&self) -> bool {
        if self.wake.is_closed() {
            return false;
        }
        let Ok(mut state) = self.state.lock() else {
            return false;
        };
        state.pending_frame = Some(PendingFrame::Clear);
        drop(state);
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

pub(super) struct PusherRelay {
    pub(super) pusher: FramePusher,
    _task: meridian_loop::Task,
}

pub(super) struct CachedPushedSlot {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) fourcc: u32,
    pub(super) modifier: u64,
    pub(super) encoding: ColorEncoding,
    pub(super) plane_ids: Vec<(u64, u64)>,
    pub(super) slot: FrameSlot,
    pub(super) last_used: u64,
    pub(super) in_flight: Option<Arc<AtomicBool>>,
}

impl CachedPushedSlot {
    fn is_in_flight(&self) -> bool {
        self.in_flight
            .as_ref()
            .is_some_and(|done| !done.load(Ordering::Acquire))
    }
}

pub(super) fn wrap_release(released: ReleaseCallback) -> (Arc<AtomicBool>, ReleaseCallback) {
    let done = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&done);
    let wrapped: ReleaseCallback = Box::new(move || {
        flag.store(true, Ordering::Release);
        released();
    });
    (done, wrapped)
}

impl LiveFrame {
    pub(super) fn prune_retired_slots(&mut self) {
        self.retired_slots
            .retain(|(done, _)| !done.load(Ordering::Acquire));
    }

    pub(super) fn retire_slot(&mut self, done: Arc<AtomicBool>, slot: FrameSlot) {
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

    pub(super) fn retire_all_pushed_slots(&mut self) {
        self.active_pushed_slot = None;
        self.headless_pushed_slots.clear();
        let slots = std::mem::take(&mut self.pushed_slots);
        for (_, cached) in slots {
            self.retire_cached_slot(cached);
        }
    }

    fn evict_lru_pushed_slot(&mut self) -> Option<u64> {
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
            return Some(key);
        }
        None
    }

    pub(super) fn insert_pushed_slot(
        &mut self,
        slot_key: u64,
        cached: CachedPushedSlot,
    ) -> Option<u64> {
        self.prune_retired_slots();
        let evicted = if let Some(old) = self.pushed_slots.remove(&slot_key) {
            self.retire_cached_slot(old);
            None
        } else if self.pushed_slots.len() >= MAX_PUSHED_DMABUF_SLOTS {
            self.evict_lru_pushed_slot()
        } else {
            None
        };
        self.pushed_slots.insert(slot_key, cached);
        evicted
    }
}

impl FrameSink {
    /// Returns a `Send + Sync + Clone` handle for pushing pixel frames from
    /// background decode threads directly to this sink on the main loop
    /// without rebuilding the app's view tree.
    pub fn pusher(&self) -> FramePusher {
        let mut live = self.0.borrow_mut();
        if let Some(relay) = &live.pusher {
            return relay.pusher.clone();
        }
        let state = Arc::new(Mutex::new(PusherState::default()));
        let slot_epoch = Arc::new(AtomicU64::new(0));
        let (wake, woken) = async_channel::bounded::<()>(1);
        let pusher = FramePusher {
            state: Arc::clone(&state),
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
                let (registrations, frame) = state
                    .lock()
                    .map(|mut guard| {
                        (
                            std::mem::take(&mut guard.pending_registrations),
                            guard.pending_frame.take(),
                        )
                    })
                    .unwrap_or_default();
                let sink = FrameSink(rc);
                for (slot_key, dmabuf) in registrations {
                    sink.deliver_registered_dmabuf_slot(slot_key, &dmabuf, &state);
                }
                let Some(frame) = frame else {
                    continue;
                };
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
                        sink.deliver_pushed_dmabuf(pending, &state);
                    }
                    PendingFrame::PresentSlot(pending) => {
                        sink.deliver_present_dmabuf_slot(pending);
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

    fn import_and_cache_slot(
        &self,
        slot_key: u64,
        dmabuf: &OwnedDmabuf,
        plane_ids: Option<Vec<(u64, u64)>>,
        state: &Mutex<PusherState>,
    ) -> Result<(), super::sink::FrameError> {
        let borrowed = dmabuf.borrowed_planes();
        let desc = Dmabuf {
            width: dmabuf.width,
            height: dmabuf.height,
            fourcc: dmabuf.fourcc,
            modifier: dmabuf.modifier,
            planes: &borrowed,
            encoding: dmabuf.encoding,
        };
        let imported = self.import_dmabuf(desc)?;
        let evicted = self.0.borrow_mut().insert_pushed_slot(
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
        if let Some(evicted_key) = evicted
            && let Ok(mut guard) = state.lock()
        {
            guard.registered_slots.remove(&evicted_key);
        }
        Ok(())
    }

    fn deliver_registered_dmabuf_slot(
        &self,
        slot_key: u64,
        dmabuf: &OwnedDmabuf,
        state: &Mutex<PusherState>,
    ) {
        if !valid_dmabuf(dmabuf) {
            if let Ok(mut guard) = state.lock() {
                guard.registered_slots.remove(&slot_key);
            }
            return;
        }
        if self.0.borrow().display.is_none() {
            self.0
                .borrow_mut()
                .headless_pushed_slots
                .insert(slot_key, (dmabuf.width, dmabuf.height));
            return;
        }
        let plane_ids = dmabuf_plane_ids(dmabuf);
        if let Err(error) = self.import_and_cache_slot(slot_key, dmabuf, plane_ids, state) {
            tracing::warn!("cannot import registered dmabuf slot {slot_key}: {error}");
            if let Ok(mut guard) = state.lock() {
                guard.registered_slots.remove(&slot_key);
            }
        }
    }

    fn deliver_present_dmabuf_slot(&self, mut pending: PendingSlotPresent) {
        let Some(released) = pending.released.take() else {
            return;
        };
        let slot_key = pending.slot_key;
        if self.0.borrow().display.is_none() {
            let size = self
                .0
                .borrow()
                .headless_pushed_slots
                .get(&slot_key)
                .copied();
            if let Some(size) = size {
                self.0.borrow_mut().size = Some(size);
            }
            released();
            return;
        }
        let acquire = pending.acquire_sync_file.take();
        self.present_cached_slot(slot_key, acquire, released);
    }

    fn deliver_pushed_dmabuf(&self, mut pending: PendingDmabuf, state: &Mutex<PusherState>) {
        let Some(released) = pending.released.take() else {
            return;
        };
        let dmabuf = &pending.dmabuf;
        if !valid_dmabuf(dmabuf) {
            released();
            return;
        }
        if self.0.borrow().display.is_none() {
            let mut live = self.0.borrow_mut();
            if let Some(slot_key) = pending.slot_key {
                live.headless_pushed_slots
                    .insert(slot_key, (dmabuf.width, dmabuf.height));
            }
            live.size = Some((dmabuf.width, dmabuf.height));
            drop(live);
            released();
            return;
        }
        let acquire = pending.acquire_sync_file.take();
        if let Some(slot_key) = pending.slot_key {
            self.deliver_pushed_dmabuf_slot(slot_key, dmabuf, acquire, released, state);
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
        state: &Mutex<PusherState>,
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
        if !matches_cache
            && let Err(error) = self.import_and_cache_slot(slot_key, dmabuf, plane_ids, state)
        {
            tracing::warn!("cannot import pushed dmabuf slot {slot_key}: {error}");
            if let Ok(mut guard) = state.lock() {
                guard.registered_slots.remove(&slot_key);
            }
            released();
            return;
        }
        self.present_cached_slot(slot_key, acquire, released);
    }

    fn present_cached_slot(
        &self,
        slot_key: u64,
        acquire: Option<OwnedFd>,
        released: ReleaseCallback,
    ) {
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
}
