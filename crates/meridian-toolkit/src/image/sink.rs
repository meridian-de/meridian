#[cfg(feature = "own-drawing")]
use std::any::Any;
#[cfg(feature = "own-drawing")]
use std::rc::Weak;
use std::{
    cell::RefCell,
    collections::HashMap,
    fmt, io,
    os::fd::OwnedFd,
    rc::Rc,
    sync::{Arc, Mutex, atomic::AtomicBool},
};

use meridian_canvas::ImageId;
#[cfg(feature = "own-drawing")]
use meridian_renderer::scene;
#[cfg(feature = "own-drawing")]
use meridian_vulkan::{Texture, vk};
use wayland_client::{Connection, Proxy, protocol::wl_buffer::WlBuffer};

#[cfg(feature = "own-drawing")]
use super::present::{OwnRelease, populate_own_slot, present_own};
use super::{
    Image, ReleaseCallback, Released, create_canvas_image,
    dmabuf::{Dmabuf, create_dmabuf_wl_buffer, validate_dmabuf_planes},
    present::{
        CompositorTimeline, PendingLegacyWatch, PendingV9Present, present_compositor,
        present_compositor_legacy, submit_v9_present,
    },
    pusher::{CachedPushedSlot, PusherRelay},
    shm::{ShmStaging, update_compositor_pixels_damaged, validate_shm_geometry},
};
#[cfg(feature = "own-drawing")]
use crate::drawing::OwnDrawing;
use crate::{
    display::{Canvases, Display},
    error::ArcError,
    protocol::meridian_canvas_image_v1::MeridianCanvasImageV1,
    syncobj,
};

/// Rectangle in buffer pixel coordinates describing a damaged region.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DamageRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// Errors returned when importing or presenting frames into a [`FrameSink`].
#[derive(Debug, Clone, thiserror::Error)]
#[non_exhaustive]
pub enum FrameError {
    #[error("GPU frame error: {0}")]
    Gpu(#[source] ArcError),
    #[error("frame I/O error: {0}")]
    Io(#[source] Arc<io::Error>),
    #[error("{0}")]
    Unsupported(&'static str),
}

impl From<io::Error> for FrameError {
    fn from(error: io::Error) -> Self {
        Self::Io(Arc::new(error))
    }
}

/// Pre-imported buffer slot that can be presented into a [`FrameSink`] without
/// per-frame allocation or kernel import overhead.
pub struct FrameSlot(pub(super) FrameSlotInner);

impl fmt::Debug for FrameSlot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let backend = match &self.0 {
            FrameSlotInner::Compositor { .. } => "compositor",
            #[cfg(feature = "own-drawing")]
            FrameSlotInner::Own { .. } => "vulkan",
        };
        f.debug_struct("FrameSlot")
            .field("size", &self.size())
            .field("backend", &backend)
            .finish()
    }
}

pub(super) enum FrameSlotInner {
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
    /// Returns the imported buffer dimensions `(width, height)` in pixels.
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

/// Live frame sink that replaces GPU dmabuf or pixel frames in place without
/// rebuilding the component's view tree.
#[derive(Clone)]
pub struct FrameSink(pub(super) Rc<RefCell<LiveFrame>>);

#[cfg(feature = "own-drawing")]
pub(super) type OwnLive = (ImageId, Weak<OwnDrawing>);

pub(super) struct ReleaseGuard(pub(super) Option<ReleaseCallback>);

impl ReleaseGuard {
    pub(super) fn new(cb: Option<ReleaseCallback>) -> Self {
        Self(cb)
    }

    pub(super) fn take(&mut self) -> Option<ReleaseCallback> {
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

pub(super) fn fire_callbacks(callbacks: Vec<ReleaseCallback>) {
    for cb in callbacks {
        cb();
    }
}

pub(super) struct LiveFrame {
    pub(super) display: Option<Display>,
    #[cfg(feature = "own-drawing")]
    pub(super) own: Option<OwnLive>,
    pub(super) compositor: Option<Image>,
    pub(super) compositor_slot: Option<(ImageId, MeridianCanvasImageV1)>,
    pub(super) pending_v9: Option<PendingV9Present>,
    pub(super) v9_generation: u64,
    pub(super) pending_v9_acquire: Option<PendingLegacyWatch>,
    pub(super) v9_fallback_release: Option<ReleaseCallback>,
    pub(super) legacy_present: Option<(ImageId, Option<ReleaseCallback>)>,
    pub(super) legacy_generation: u64,
    pub(super) pending_legacy_watch: Option<PendingLegacyWatch>,
    pub(super) shm_staging: Option<ShmStaging>,
    pub(super) pushed_slots: HashMap<u64, CachedPushedSlot>,
    pub(super) headless_pushed_slots: HashMap<u64, (u32, u32)>,
    pub(super) pushed_slot_use: u64,
    pub(super) active_pushed_slot: Option<u64>,
    pub(super) pushed_slot_epoch: u64,
    pub(super) retired_slots: Vec<(Arc<AtomicBool>, FrameSlot)>,
    pub(super) drm_device: Option<Rc<OwnedFd>>,
    pub(super) compositor_acquire: Option<CompositorTimeline>,
    pub(super) surface: Option<wayland_client::backend::ObjectId>,
    pub(super) size: Option<(u32, u32)>,
    pub(super) pusher: Option<PusherRelay>,
}

impl LiveFrame {
    fn new(display: Option<Display>) -> Self {
        Self {
            display,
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
            headless_pushed_slots: HashMap::new(),
            pushed_slot_use: 0,
            active_pushed_slot: None,
            pushed_slot_epoch: 0,
            retired_slots: Vec::new(),
            drm_device: None,
            compositor_acquire: None,
            surface: None,
            size: None,
            pusher: None,
        }
    }

    pub(super) fn display(&self) -> Result<&Display, FrameError> {
        self.display
            .as_ref()
            .ok_or(FrameError::Unsupported("no display connection"))
    }

    pub(super) fn drm_device(&mut self) -> Option<Rc<OwnedFd>> {
        if let Some(dev) = &self.drm_device {
            return Some(Rc::clone(dev));
        }
        let feedback = self.display.as_ref()?.dmabuf_feedback()?;
        let dev = Rc::new(syncobj::open_node(feedback.main_device).ok()?);
        self.drm_device = Some(Rc::clone(&dev));
        Some(dev)
    }

    pub(super) fn queue_pending_v9(&mut self, pending: PendingV9Present) -> Vec<ReleaseCallback> {
        let canceled = self.cancel_pending_v9();
        self.size = Some(pending.size);
        self.pending_v9 = Some(pending);
        canceled
    }

    pub(super) fn cancel_pending_v9(&mut self) -> Vec<ReleaseCallback> {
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

    pub(super) fn cancel_v9(&mut self) -> Vec<ReleaseCallback> {
        let mut callbacks = self.cancel_pending_v9();
        if let Some(cb) = self.v9_fallback_release.take() {
            callbacks.push(cb);
        }
        callbacks
    }

    pub(super) fn cancel_legacy(&mut self) -> Vec<ReleaseCallback> {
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

    pub(super) fn cancel_all(&mut self) -> Vec<ReleaseCallback> {
        let mut callbacks = self.cancel_v9();
        callbacks.extend(self.cancel_legacy());
        callbacks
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
        Self(Rc::new(RefCell::new(LiveFrame::new(None))))
    }

    /// Size in pixels of the frame currently held, if any.
    pub fn size(&self) -> Option<(u32, u32)> {
        self.0.borrow().size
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
            let texture = drawing
                .import_dmabuf_texture(dmabuf)
                .map_err(|error| FrameError::Gpu(ArcError::new(error)))?;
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
            return Err(FrameError::Unsupported(
                "compositor canvas backend is not active",
            ));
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
    /// [`Display::shared_vulkan`]. Fails when the compositor draws canvases
    /// instead of the toolkit's own Vulkan renderer.
    ///
    /// # Safety
    ///
    /// - `image` and `view` must be valid Vulkan handles created on the same
    ///   device returned by [`Display::shared_vulkan`], with `view` bound to
    ///   `image` and matching `format` and `size`.
    /// - `image` must be in `layout` when presented and usable for sampled
    ///   fragment-shader reads; synchronization with prior writes must be
    ///   passed via `acquire_sync_file` on [`Self::present`].
    /// - `owner` must keep `image`, `view`, and their backing device memory
    ///   alive for as long as any clone of `owner` is held by the toolkit.
    ///
    /// # Errors
    /// Returns [`FrameError::Unsupported`] when the display does not use the
    /// toolkit's own Vulkan renderer.
    #[cfg(feature = "own-drawing")]
    #[expect(
        clippy::too_many_arguments,
        reason = "external Vulkan image import takes raw handles and metadata"
    )]
    #[expect(
        unsafe_code,
        reason = "accepts raw Vulkan handles from callers sharing the toolkit device"
    )]
    pub unsafe fn import_shared_texture(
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
                "shared Vulkan textures require the toolkit's own Vulkan renderer",
            ));
        };
        // SAFETY: Caller guarantees handle validity, device match, layout, and lifetime via `owner`.
        let texture = unsafe {
            drawing.import_external_image(image, view, format, size, layout, y_inverted, owner)
        };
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

impl Display {
    /// Creates a live [`FrameSink`] that updates video or camera frames in
    /// place without rebuilding the app's view tree.
    pub fn frame_sink(&self) -> FrameSink {
        FrameSink(Rc::new(RefCell::new(LiveFrame::new(Some(self.clone())))))
    }
}
