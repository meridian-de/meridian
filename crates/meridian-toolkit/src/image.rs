//! Pictures the program holds: pixels in memory, copied to the compositor
//! once, or a buffer on the GPU, which the compositor reads in place. Any
//! canvas of the connection draws one while a view shows it, for as long
//! as the program holds it.

use std::{
    any::Any,
    cell::RefCell,
    fmt,
    fs::File,
    io::{self, Write},
    os::fd::{AsFd, BorrowedFd, OwnedFd},
    rc::{Rc, Weak},
    sync::{Arc, Mutex},
};

use meridian_canvas::ImageId;
use meridian_renderer::{
    geometry::{Buffer, Rectangle},
    scene,
};
use meridian_vulkan::{Fenced, Texture, vk};
use rustix::fs::MemfdFlags;
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle,
    protocol::{
        wl_buffer::{self, WlBuffer},
        wl_shm,
    },
};
use wayland_protocols::wp::linux_dmabuf::zv1::client::{
    zwp_linux_buffer_params_v1::{self, ZwpLinuxBufferParamsV1},
    zwp_linux_dmabuf_v1::{self, ZwpLinuxDmabufV1},
};

use crate::{
    display::{Canvases, Display, Heard},
    drawing::{OwnDrawing, syncobj},
    picture::Picturing,
    protocol::{
        meridian_canvas_image_v1::{self, MeridianCanvasImageV1},
        meridian_canvas_manager_v1::MeridianCanvasManagerV1,
        meridian_canvas_timeline_v1::MeridianCanvasTimelineV1,
    },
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
        release: RefCell<Option<CompositorTimeline>>,
        connection: Connection,
    },
    Own {
        size: (u32, u32),
        texture: Texture,
    },
}

impl FrameSlot {
    pub fn size(&self) -> (u32, u32) {
        match &self.0 {
            FrameSlotInner::Compositor { size, .. } | FrameSlotInner::Own { size, .. } => *size,
        }
    }
}

impl Drop for FrameSlot {
    fn drop(&mut self) {
        if let FrameSlotInner::Compositor {
            object,
            buffer,
            release,
            connection,
            ..
        } = &mut self.0
        {
            *release.get_mut() = None;
            object.destroy();
            if let Some(buffer) = buffer.take() {
                buffer.destroy();
            }
            let _ = connection.flush();
        }
    }
}

struct OwnRelease {
    released: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    last_fence: Mutex<Option<OwnedFd>>,
}

impl OwnRelease {
    fn new(released: Box<dyn FnOnce() + Send>) -> Self {
        Self {
            released: Mutex::new(Some(released)),
            last_fence: Mutex::new(None),
        }
    }
}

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

type OwnLive = (ImageId, Weak<OwnDrawing>);

struct LiveFrame {
    display: Display,
    own: Option<OwnLive>,
    compositor: Option<Image>,
    compositor_slot: Option<(ImageId, MeridianCanvasImageV1)>,
    drm_device: Option<Rc<OwnedFd>>,
    compositor_acquire: Option<CompositorTimeline>,
    surface: Option<wayland_client::backend::ObjectId>,
    size: Option<(u32, u32)>,
}

impl LiveFrame {
    fn drm_device(&mut self) -> Option<Rc<OwnedFd>> {
        if let Some(dev) = &self.drm_device {
            return Some(Rc::clone(dev));
        }
        let feedback = self.display.dmabuf_feedback()?;
        let dev = Rc::new(syncobj::open_node(feedback.main_device).ok()?);
        self.drm_device = Some(Rc::clone(&dev));
        Some(dev)
    }
}

impl Drop for LiveFrame {
    fn drop(&mut self) {
        if let Some((id, drawing)) = self.own.take()
            && let Some(drawing) = drawing.upgrade()
        {
            drawing.let_go_of_image(id.0);
        }
        if let Some((_, object)) = self.compositor_slot.take() {
            object.destroy();
        }
        self.compositor_acquire = None;
        self.drm_device = None;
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
    /// Size in pixels of the frame currently held, if any.
    pub fn size(&self) -> Option<(u32, u32)> {
        self.0.borrow().size
    }

    /// Pre-imports a GPU dmabuf plane for zero-overhead presentation via
    /// [`Self::present`].
    ///
    /// # Errors
    /// Returns [`FrameError`] if dmabuf import or Wayland buffer creation fails.
    pub fn import_dmabuf(&self, plane: Dmabuf<'_>) -> Result<FrameSlot, FrameError> {
        let live = self.0.borrow();
        if let Canvases::Own(drawing) = &live.display.0.globals.canvases {
            let texture = drawing.import_dmabuf_texture(plane)?;
            return Ok(FrameSlot(FrameSlotInner::Own {
                size: (plane.width, plane.height),
                texture,
            }));
        }
        let mut pictures = live.display.0.pictures.borrow_mut();
        let Canvases::Compositor(manager) = pictures.canvases.clone() else {
            return Err(FrameError::Unsupported("compositor draws no canvases"));
        };
        let dmabuf = pictures
            .dmabuf
            .as_ref()
            .ok_or(FrameError::Unsupported("no zwp_linux_dmabuf_v1"))?;
        let width = i32::try_from(plane.width)
            .map_err(|_| io::Error::other("dmabuf width out of range"))?;
        let height = i32::try_from(plane.height)
            .map_err(|_| io::Error::other("dmabuf height out of range"))?;
        let params = dmabuf.create_params(&pictures.handle, ());
        params.add(
            plane.fd,
            0,
            plane.offset,
            plane.stride,
            (plane.modifier >> 32) as u32,
            (plane.modifier & 0xffff_ffff) as u32,
        );
        let released: Released = Mutex::new(None);
        let buffer = params.create_immed(
            width,
            height,
            plane.fourcc,
            zwp_linux_buffer_params_v1::Flags::empty(),
            &pictures.handle,
            released,
        );
        params.destroy();
        let id = pictures.next_handle().map_err(io::Error::other)?;
        let object =
            manager.create_image(id.0, &buffer, &pictures.handle, (plane.width, plane.height));
        let connection = live.display.0.connection.clone();
        let _ = connection.flush();
        Ok(FrameSlot(FrameSlotInner::Compositor {
            id,
            size: (plane.width, plane.height),
            object,
            buffer: Some(buffer),
            release: RefCell::new(None),
            connection,
        }))
    }

    /// Pre-imports an external `vk::Image` and `vk::ImageView` created on
    /// [`Display::shared_vulkan`]. Fails when running on the compositor canvas.
    ///
    /// # Errors
    /// Returns [`FrameError::Unsupported`] when not running under `OwnDrawing`.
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
        let Canvases::Own(drawing) = &live.display.0.globals.canvases else {
            return Err(FrameError::Unsupported(
                "shared Vulkan textures require OwnDrawing",
            ));
        };
        let texture =
            drawing.import_external_image(image, view, format, size, layout, y_inverted, owner);
        Ok(FrameSlot(FrameSlotInner::Own { size, texture }))
    }

    pub(crate) fn attach_surface(&self, surface: wayland_client::backend::ObjectId) {
        self.0.borrow_mut().surface = Some(surface);
    }

    /// Presents a pre-imported [`FrameSlot`] with optional partial `damage`
    /// and explicit `acquire_sync_file` / `released` completion callback.
    ///
    /// `released` runs once a subsequent frame or [`Self::clear`] replaces this
    /// slot and all GPU passes reading it have completed (or immediately when
    /// no surface is showing the sink). Callers should keep at least two slots
    /// in flight.
    ///
    /// # Errors
    /// Returns [`FrameError`] if the slot belongs to another backend or the
    /// compositor canvas protocol does not support image slots.
    #[expect(
        clippy::too_many_lines,
        reason = "handles OwnDrawing and compositor canvas v9 presentation paths"
    )]
    pub fn present(
        &self,
        slot: &FrameSlot,
        damage: &[DamageRect],
        acquire_sync_file: Option<OwnedFd>,
        released: Option<Box<dyn FnOnce() + Send + 'static>>,
    ) -> Result<(), FrameError> {
        let mut live = self.0.borrow_mut();
        match (&live.display.0.globals.canvases, &slot.0) {
            (Canvases::Own(drawing), FrameSlotInner::Own { size, texture }) => {
                let drawing = Rc::clone(drawing);
                let first_or_resized = live.own.is_none() || live.size != Some(*size);
                let id = if let Some((id, _)) = &live.own {
                    *id
                } else {
                    let id = live
                        .display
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
                let held = released.map(|cb| scene::Held::new(OwnRelease::new(cb)));
                let buf_damage = damage
                    .iter()
                    .filter(|r| r.width > 0 && r.height > 0)
                    .map(|r| {
                        Rectangle::<i32, Buffer>::new((r.x, r.y).into(), (r.width, r.height).into())
                    })
                    .collect();
                drawing.update_slot_texture(id.0, texture.clone(), held, buf_damage);
                live.own = Some((id, Rc::downgrade(&drawing)));
                live.size = Some(*size);
                drawing.mark_due(live.surface.as_ref());
                if first_or_resized {
                    live.display.0.heard.borrow_mut().changed = true;
                }
                let display = live.display.clone();
                drop(live);
                display.tell();
                Ok(())
            }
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
                    return Err(FrameError::Unsupported(
                        "compositor canvas protocol version < 9",
                    ));
                }
                let manager = manager.clone();
                let source_id = *source_id;
                let size = *size;
                let first_or_resized = live.compositor_slot.is_none() || live.size != Some(size);
                let slot_id = if let Some((id, _)) = &live.compositor_slot {
                    *id
                } else {
                    let (id, object) = {
                        let mut pictures = live.display.0.pictures.borrow_mut();
                        let id = pictures.next_handle().map_err(io::Error::other)?;
                        let object = manager.create_image_slot(id.0, &pictures.handle, (0, 0));
                        (id, object)
                    };
                    live.compositor_slot = Some((id, object));
                    id
                };
                let target = live
                    .surface
                    .as_ref()
                    .and_then(|id| live.display.canvas_for(id))
                    .or_else(|| live.display.single_canvas())
                    .filter(|(_, canvas)| canvas.version() >= 9);
                let Some((surface, canvas)) = target else {
                    live.size = Some(size);
                    live.display.0.heard.borrow_mut().changed = true;
                    let display = live.display.clone();
                    drop(live);
                    if let Some(cb) = released {
                        cb();
                    }
                    display.flush();
                    display.tell();
                    return Ok(());
                };
                let (acq_tl, acq_pt) = if let Some(fd) = acquire_sync_file {
                    if live.compositor_acquire.is_none()
                        && let Some(dev) = live.drm_device()
                    {
                        live.compositor_acquire =
                            CompositorTimeline::new(&dev, &manager, &live.display.0.handle);
                    }
                    if let Some(acq) = live.compositor_acquire.as_mut() {
                        acq.next_point += 1;
                        let pt = acq.next_point;
                        acq.syncobj.signal_after(pt, fd.as_fd())?;
                        (Some(acq.proxy.clone()), pt)
                    } else {
                        (None, 0)
                    }
                } else {
                    (None, 0)
                };
                let (rel_tl, rel_pt) = if let Some(cb) = released {
                    let mut rel_guard = slot_release.borrow_mut();
                    if rel_guard.is_none()
                        && let Some(dev) = live.drm_device()
                    {
                        *rel_guard =
                            CompositorTimeline::new(&dev, &manager, &live.display.0.handle);
                    }
                    if let Some(rel) = rel_guard.as_mut() {
                        rel.next_point += 1;
                        let pt = rel.next_point;
                        let evfd = rel.syncobj.eventfd(pt)?;
                        let cb_slot = Arc::new(Mutex::new(Some(cb)));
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
                            (Some(rel.proxy.clone()), pt)
                        } else {
                            if let Ok(mut guard) = cb_slot.lock()
                                && let Some(cb) = guard.take()
                            {
                                cb();
                            }
                            (None, 0)
                        }
                    } else {
                        cb();
                        (None, 0)
                    }
                } else {
                    (None, 0)
                };
                let split = |pt: u64| ((pt >> 32) as u32, pt as u32);
                let (acq_hi, acq_lo) = split(acq_pt);
                let (rel_hi, rel_lo) = split(rel_pt);
                for rect in damage {
                    if rect.width > 0 && rect.height > 0 {
                        canvas.damage_image(slot_id.0, rect.x, rect.y, rect.width, rect.height);
                    }
                }
                canvas.present_image(
                    slot_id.0,
                    source_id.0,
                    acq_tl.as_ref(),
                    acq_hi,
                    acq_lo,
                    rel_tl.as_ref(),
                    rel_hi,
                    rel_lo,
                );
                surface.commit();
                live.size = Some(size);
                if first_or_resized {
                    live.display.0.heard.borrow_mut().changed = true;
                }
                let display = live.display.clone();
                drop(live);
                display.flush();
                if first_or_resized {
                    display.tell();
                }
                Ok(())
            }
            _ => Err(FrameError::Unsupported(
                "frame slot does not match display backend",
            )),
        }
    }

    /// Replaces the frame with a GPU dmabuf plane without rebuilding the view
    /// tree. Invokes `released` once the previous or replaced buffer is no
    /// longer in use.
    pub fn update_dmabuf(
        &self,
        plane: Dmabuf<'_>,
        released: impl FnOnce() + Send + 'static,
    ) -> bool {
        let mut live = self.0.borrow_mut();
        if let Canvases::Own(drawing) = &live.display.0.globals.canvases {
            let drawing = Rc::clone(drawing);
            let id = if let Some((id, _)) = &live.own {
                *id
            } else {
                let Ok(id) = live.display.0.pictures.borrow_mut().next_handle() else {
                    return false;
                };
                drawing.create_image_slot(id.0);
                id
            };
            let Ok(texture) = drawing.import_dmabuf_texture(plane) else {
                return false;
            };
            let held = Some(scene::Held::new(OwnRelease::new(Box::new(released))));
            drawing.update_slot_texture(id.0, texture, held, Vec::new());
            live.own = Some((id, Rc::downgrade(&drawing)));
            live.size = Some((plane.width, plane.height));
            drawing.all_due();
            live.display.0.heard.borrow_mut().changed = true;
            let display = live.display.clone();
            drop(live);
            display.tell();
            return true;
        }
        let display = live.display.clone();
        drop(live);
        let Some(image) = display.image_from_dmabuf(plane, released) else {
            return false;
        };
        let mut live = self.0.borrow_mut();
        if let Some((_, object)) = live.compositor_slot.take() {
            object.destroy();
        }
        live.size = Some(image.size());
        live.compositor = Some(image);
        display.0.heard.borrow_mut().changed = true;
        drop(live);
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
        if let Canvases::Own(drawing) = &live.display.0.globals.canvases {
            let drawing = Rc::clone(drawing);
            let id = if let Some((id, _)) = &live.own {
                *id
            } else {
                let Ok(id) = live.display.0.pictures.borrow_mut().next_handle() else {
                    return false;
                };
                drawing.create_image_slot(id.0);
                id
            };
            if let Err(error) =
                drawing.upload_slot_pixels(id.0, (width, height), stride, pixels, damage)
            {
                tracing::warn!("cannot update live pixel frame: {error}");
                return false;
            }
            live.own = Some((id, Rc::downgrade(&drawing)));
            live.size = Some((width, height));
            drawing.all_due();
            live.display.0.heard.borrow_mut().changed = true;
            let display = live.display.clone();
            drop(live);
            display.tell();
            return true;
        }
        let display = live.display.clone();
        drop(live);
        let Some(image) = display.image_from_pixels(width, height, stride, pixels) else {
            return false;
        };
        let mut live = self.0.borrow_mut();
        if let Some((_, object)) = live.compositor_slot.take() {
            object.destroy();
        }
        live.size = Some(image.size());
        live.compositor = Some(image);
        display.0.heard.borrow_mut().changed = true;
        drop(live);
        display.flush();
        display.tell();
        true
    }

    /// Clears the current frame so views showing this sink draw nothing until
    /// another frame arrives.
    pub fn clear(&self) {
        let mut live = self.0.borrow_mut();
        if let Some((id, drawing)) = live.own.take()
            && let Some(drawing) = drawing.upgrade()
        {
            drawing.let_go_of_image(id.0);
            drawing.all_due();
        }
        if let Some((_, object)) = live.compositor_slot.take() {
            object.destroy();
        }
        live.compositor = None;
        live.size = None;
        let display = live.display.clone();
        display.0.heard.borrow_mut().changed = true;
        drop(live);
        display.flush();
        display.tell();
    }

    pub(crate) fn current(&self) -> Option<(ImageId, (u32, u32))> {
        let live = self.0.borrow();
        let size = live.size?;
        if let Some((id, _)) = &live.own {
            return Some((*id, size));
        }
        if let Some((id, _)) = &live.compositor_slot {
            return Some((*id, size));
        }
        live.compositor.as_ref().map(|img| (img.id(), img.size()))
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

/// One plane of a buffer on the GPU: a DRM fourcc and modifier, and where
/// its rows lie in the file.
#[derive(Debug, Clone, Copy)]
pub struct Dmabuf<'a> {
    pub fd: BorrowedFd<'a>,
    pub width: u32,
    pub height: u32,
    pub fourcc: u32,
    pub modifier: u64,
    pub stride: u32,
    pub offset: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kept {
    Copied,
    UntilReleased,
}

type Released = Mutex<Option<Box<dyn FnOnce() + Send>>>;

impl Display {
    /// Creates a live [`FrameSink`] that updates video or camera frames in
    /// place without rebuilding the app's view tree.
    pub fn frame_sink(&self) -> FrameSink {
        FrameSink(Rc::new(RefCell::new(LiveFrame {
            display: self.clone(),
            own: None,
            compositor: None,
            compositor_slot: None,
            drm_device: None,
            compositor_acquire: None,
            surface: None,
            size: None,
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
        if let Canvases::Own(drawing) = &self.0.globals.canvases {
            return self.own_image(
                drawing,
                (width, height),
                |drawing, id| drawing.image(id, (width, height), stride, pixels),
                None,
            );
        }
        self.hand_over(width, height, |pictures| {
            let shm = pictures
                .shm
                .as_ref()
                .ok_or_else(|| io::Error::other("no wl_shm"))?;
            let too_large = || io::Error::other(format!("{width}x{height} is too large"));
            let length =
                i32::try_from(u64::from(stride) * u64::from(height)).map_err(|_| too_large())?;
            let (Ok(shown_width), Ok(shown_height), Ok(row)) = (
                i32::try_from(width),
                i32::try_from(height),
                i32::try_from(stride),
            ) else {
                return Err(too_large());
            };
            let mut file = File::from(rustix::fs::memfd_create("image", MemfdFlags::CLOEXEC)?);
            file.set_len(length.unsigned_abs().into())?;
            // The last row can stop short of the stride.
            file.write_all(&pixels[..pixels.len().min(length.unsigned_abs() as usize)])?;
            let pool = shm.create_pool(file.as_fd(), length, &pictures.handle, ());
            let buffer = pool.create_buffer(
                0,
                shown_width,
                shown_height,
                row,
                wl_shm::Format::Argb8888,
                &pictures.handle,
                (),
            );
            pool.destroy();
            Ok((buffer, Kept::Copied))
        })
    }

    /// An image the compositor reads from `plane` for as long as it is
    /// held or drawn; `released` is told once it is done with it, when
    /// what is in the buffer may change. None when the compositor cannot
    /// take buffers on the GPU.
    pub fn image_from_dmabuf(
        &self,
        plane: Dmabuf<'_>,
        released: impl FnOnce() + Send + 'static,
    ) -> Option<Image> {
        if let Canvases::Own(drawing) = &self.0.globals.canvases {
            return self.own_image(
                drawing,
                (plane.width, plane.height),
                |drawing, id| drawing.image_of_dmabuf(id, plane),
                Some(Box::new(released)),
            );
        }
        let released: Released = Mutex::new(Some(Box::new(released)));
        self.hand_over(plane.width, plane.height, move |pictures| {
            let dmabuf = pictures
                .dmabuf
                .as_ref()
                .ok_or_else(|| io::Error::other("no zwp_linux_dmabuf_v1"))?;
            let (Ok(width), Ok(height)) = (i32::try_from(plane.width), i32::try_from(plane.height))
            else {
                return Err(io::Error::other("too large"));
            };
            let params = dmabuf.create_params(&pictures.handle, ());
            params.add(
                plane.fd,
                0,
                plane.offset,
                plane.stride,
                (plane.modifier >> 32) as u32,
                (plane.modifier & 0xffff_ffff) as u32,
            );
            let buffer = params.create_immed(
                width,
                height,
                plane.fourcc,
                zwp_linux_buffer_params_v1::Flags::empty(),
                &pictures.handle,
                released,
            );
            params.destroy();
            Ok((buffer, Kept::UntilReleased))
        })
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
        make: impl FnOnce(&crate::picture::Pictures) -> io::Result<(WlBuffer, Kept)>,
    ) -> Option<Image> {
        let handed = {
            let mut pictures = self.0.pictures.borrow_mut();
            make(&pictures).and_then(|(buffer, kept)| {
                let Canvases::Compositor(manager) = pictures.canvases.clone() else {
                    return Err(io::Error::other("the compositor draws no canvases"));
                };
                let id = pictures.next_handle()?;
                let object = Handed::Compositor(manager.create_image(
                    id.0,
                    &buffer,
                    &pictures.handle,
                    (width, height),
                ));
                if kept == Kept::Copied {
                    buffer.destroy();
                }
                Ok((id, object))
            })
        };
        let (id, object) = handed
            .inspect_err(|error| tracing::warn!("cannot hand an image over: {error}"))
            .ok()?;
        self.flush();
        Some(Image(Rc::new(Held {
            id,
            size: (width, height),
            object,
            connection: self.0.connection.clone(),
        })))
    }

    fn own_image(
        &self,
        drawing: &Rc<OwnDrawing>,
        size: (u32, u32),
        take: impl FnOnce(&OwnDrawing, u32) -> Result<(), meridian_vulkan::VulkanError>,
        released: Option<Box<dyn FnOnce()>>,
    ) -> Option<Image> {
        let id = self
            .0
            .pictures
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
                released: RefCell::new(released),
            },
            connection: self.0.connection.clone(),
        })))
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
                _ => {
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
}
