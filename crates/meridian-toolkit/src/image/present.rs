#[cfg(feature = "own-drawing")]
use std::os::fd::BorrowedFd;
use std::{
    cell::RefCell,
    io,
    os::fd::{AsFd, OwnedFd},
    rc::{Rc, Weak},
    sync::{Arc, Mutex},
};

use meridian_canvas::ImageId;
#[cfg(feature = "own-drawing")]
use meridian_renderer::{
    geometry::{Buffer, Rectangle},
    scene,
};
#[cfg(feature = "own-drawing")]
use meridian_vulkan::{Fenced, Texture};
use wayland_client::{Proxy, QueueHandle, protocol::wl_surface::WlSurface};

use super::{
    ReleaseCallback,
    sink::{DamageRect, FrameError, LiveFrame, ReleaseGuard, fire_callbacks},
};
#[cfg(feature = "own-drawing")]
use crate::drawing::OwnDrawing;
use crate::{
    display::{Canvases, Display, Heard},
    protocol::{
        meridian_canvas_manager_v1::MeridianCanvasManagerV1,
        meridian_canvas_timeline_v1::MeridianCanvasTimelineV1,
        meridian_canvas_v1::MeridianCanvasV1,
    },
    syncobj,
};

#[cfg(feature = "own-drawing")]
pub(super) struct OwnRelease {
    released: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    last_fence: Mutex<Option<OwnedFd>>,
}

#[cfg(feature = "own-drawing")]
impl OwnRelease {
    pub(super) fn new(released: Box<dyn FnOnce() + Send>) -> Self {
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

pub(super) struct CompositorTimeline {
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

pub(super) struct PendingLegacyWatch {
    _source: meridian_loop::Source,
    pub(super) released: Arc<Mutex<Option<ReleaseCallback>>>,
}

pub(super) struct PendingV9Present {
    pub(super) source_id: ImageId,
    pub(super) size: (u32, u32),
    pub(super) slot_release: Rc<RefCell<Option<CompositorTimeline>>>,
    pub(super) damage: Vec<DamageRect>,
    pub(super) acquire_sync_file: Option<OwnedFd>,
    pub(super) released: Option<ReleaseCallback>,
}

pub(super) enum AcquireSync {
    None,
    Timeline(MeridianCanvasTimelineV1, u64),
    WaitFd(OwnedFd),
}

#[cfg(feature = "own-drawing")]
pub(super) fn populate_own_slot<E>(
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

pub(super) fn present_compositor_legacy(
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
pub(super) fn present_own(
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
pub(super) fn present_compositor(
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
pub(super) fn submit_v9_present(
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

pub(super) fn wait_v9_acquire(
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

pub(super) fn attach_acquire_sync(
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

pub(super) fn attach_release_sync(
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
