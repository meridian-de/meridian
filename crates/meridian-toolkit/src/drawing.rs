//! Canvases the toolkit draws itself, where the compositor offers no canvas
//! global: an app sandboxed on Meridian, or any app on another compositor.
//! Each surface's tree is kept as the compositor keeps it and drawn by
//! meridian-renderer into buffers of the surface's own, with one GPU
//! device, glyph atlas and set of icons for the connection.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    fs::File,
    io,
    num::NonZeroU32,
    os::{
        fd::{AsFd, BorrowedFd},
        unix::fs::FileExt,
    },
    rc::{Rc, Weak},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

use drm_fourcc::DrmFourcc;
use meridian_canvas::{Drives, Edit, FontId, Group, NodeData, NodeId, Point as At, Rect, Shadow};
use meridian_renderer::{
    canvas::{
        self, Painting, Spot,
        model::{Image, Model, Pace, Resources},
    },
    face::Face,
    geometry::{Buffer, Physical, Point, Rectangle, Scale, Size, Transform},
    glass::{SLACK, backdrop::Backdrop, evened, grown, pane::Pane, reach, thinned},
    gpu,
    icon::Icons,
    raster::Rasterizer,
    rounded::{Radii, RoundedRect},
    scene::{self, History, Id, Tracker},
    target::Target,
    text::{Glyphs, Hinting},
};
use meridian_style::WindowShadow;
use meridian_text::FontData;
use meridian_vulkan::{Encoding, Ended, Plane, Region, Renderer, Texture, VulkanError, vk};
use rustix::fs::MemfdFlags;
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle,
    protocol::{
        wl_buffer::{self, WlBuffer},
        wl_compositor::WlCompositor,
        wl_output::WlOutput,
        wl_shm::{self, WlShm},
        wl_surface::WlSurface,
    },
};
use wayland_protocols::ext::background_effect::v1::client::{
    ext_background_effect_manager_v1::{self, ExtBackgroundEffectManagerV1},
    ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1,
};
use wayland_protocols::wp::{
    fractional_scale::v1::client::{
        wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
        wp_fractional_scale_v1::{self, WpFractionalScaleV1},
    },
    linux_dmabuf::zv1::client::{
        zwp_linux_buffer_params_v1::Flags as DmabufFlags, zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
    },
    linux_drm_syncobj::v1::client::{
        wp_linux_drm_syncobj_manager_v1::WpLinuxDrmSyncobjManagerV1,
        wp_linux_drm_syncobj_surface_v1::WpLinuxDrmSyncobjSurfaceV1,
    },
    presentation_time::client::wp_presentation::WpPresentation,
    viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter},
};

mod presented;
mod syncobj;

use crate::{
    display::Heard,
    image::{Dmabuf, Pixels},
    outputs,
    surface::{Seen, Shared as Told},
};

const CLEAR: [f32; 4] = [0.0; 4];

const MOST_BUFFERS: usize = 3;

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Look {
    pub(crate) hinting: Hinting,
    pub(crate) icon_theme: String,
    pub(crate) accent: u32,
    pub(crate) pace: Pace,
    pub(crate) glass: [f32; 4],
    pub(crate) clarity: f32,
}

impl Look {
    pub(crate) fn of(
        rendering: &meridian_style::Rendering,
        glass: [f32; 4],
        accent: u32,
        clarity: f32,
    ) -> Self {
        let icon_theme = if rendering.icon_theme.is_empty() {
            Self::default().icon_theme
        } else {
            rendering.icon_theme.clone()
        };
        Self {
            hinting: Hinting::parse(&rendering.hinting),
            icon_theme,
            accent,
            pace: Pace {
                // Animations off are there at once.
                speed: if rendering.animations {
                    1.0
                } else {
                    f64::INFINITY
                },
                reduced: rendering.reduced_motion,
            },
            glass: [glass[0], glass[1], glass[2], 1.0],
            clarity,
        }
    }
}

impl Default for Look {
    fn default() -> Self {
        Self {
            hinting: Hinting::default(),
            icon_theme: String::from("hicolor"),
            accent: meridian_style::Choices::default().accent,
            pace: Pace::default(),
            glass: [1.0; 4],
            clarity: 0.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Frame {
    pub(crate) room: u32,
    pub(crate) radius: f32,
    pub(crate) active: bool,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum DrawError {
    #[error(transparent)]
    Gpu(#[from] VulkanError),
    #[error("no memory to draw into: {0}")]
    Memory(#[from] io::Error),
    #[error("the compositor has no wl_shm")]
    NoShm,
    #[error("{0}x{1} at {2}/120 is too large")]
    TooLarge(u32, u32, u32),
}

pub(crate) struct Bound {
    pub(crate) compositor: WlCompositor,
    pub(crate) shm: Option<WlShm>,
    pub(crate) dmabuf: Option<ZwpLinuxDmabufV1>,
    pub(crate) fractional: Option<WpFractionalScaleManagerV1>,
    pub(crate) viewporter: Option<WpViewporter>,
    pub(crate) effects: Option<(ExtBackgroundEffectManagerV1, Arc<AtomicBool>)>,
    pub(crate) syncobj: Option<WpLinuxDrmSyncobjManagerV1>,
    pub(crate) presentation: Option<(WpPresentation, presented::Clock)>,
}

pub(crate) struct OwnDrawing {
    renderer: RefCell<Renderer>,
    resources: RefCell<Resources>,
    glyphs: Glyphs,
    icons: Icons,
    raster: RefCell<Rasterizer>,
    look: RefCell<Look>,
    bound: Bound,
    shareable: RefCell<Vec<u64>>,
    /// Explicit sync of the dmabufs, where the compositor and the kernel
    /// have it; their fences otherwise.
    explicit: RefCell<Option<syncobj::Explicit>>,
    handle: QueueHandle<Heard>,
    canvases: RefCell<Vec<Weak<OwnCanvas>>>,
}

impl OwnDrawing {
    /// Opens the GPU of DRM node `node`, the one the compositor draws
    /// with, or the software device without it, drawing canvases into
    /// dmabufs in those of the modifiers `offered` the GPU draws into.
    ///
    /// # Errors
    /// When there is no Vulkan device the renderer can draw with.
    pub(crate) fn open(
        node: Option<u64>,
        bound: Bound,
        offered: &[u64],
        handle: QueueHandle<Heard>,
    ) -> Result<Self, VulkanError> {
        let mut renderer = gpu::open(node, false)?;
        renderer.time_passes(tracing::enabled!(tracing::Level::TRACE));
        let drawn: Vec<u64> = renderer
            .dmabuf_formats(vk::ImageUsageFlags::COLOR_ATTACHMENT)
            .into_iter()
            .filter(|format| format.fourcc == DrmFourcc::Argb8888 as u32)
            .map(|format| format.modifier)
            .collect();
        let shareable = if bound.dmabuf.is_some() {
            offered
                .iter()
                .copied()
                .filter(|modifier| drawn.contains(modifier))
                .collect()
        } else {
            Vec::new()
        };
        let explicit = bound
            .syncobj
            .clone()
            .zip(renderer.device().render_node)
            .filter(|_| !shareable.is_empty())
            .and_then(|(manager, node)| {
                syncobj::Explicit::new(manager, node, &handle)
                    .inspect_err(|error| {
                        tracing::warn!("dmabufs are synced by their fences: {error}");
                    })
                    .ok()
            });
        Ok(Self {
            renderer: RefCell::new(renderer),
            resources: RefCell::default(),
            glyphs: Glyphs::default(),
            icons: Icons::default(),
            raster: RefCell::default(),
            look: RefCell::default(),
            bound,
            shareable: RefCell::new(shareable),
            explicit: RefCell::new(explicit),
            handle,
            canvases: RefCell::default(),
        })
    }

    pub(crate) fn wake_on_icons(&self, wake: impl Fn() + 'static) {
        let (sender, receiver) = async_channel::bounded(1);
        self.icons.wake_with(Arc::new(move || {
            // One wake on its way covers every icon drawn before it is taken.
            let _ = sender.try_send(());
        }));
        glib::spawn_future_local(async move {
            while receiver.recv().await.is_ok() {
                wake();
            }
        });
    }

    pub(crate) fn set_look(&self, look: Look) -> bool {
        if *self.look.borrow() == look {
            return false;
        }
        self.look.replace(look);
        self.all_due();
        true
    }

    pub(crate) fn all_due(&self) {
        for canvas in self.canvases.borrow().iter().filter_map(Weak::upgrade) {
            canvas.due.set(true);
        }
    }

    pub(crate) fn font(&self, id: FontId, font: &FontData, coords: &[i16]) -> bool {
        let face = Face::of(font, coords).map(Arc::new);
        if face.is_none() {
            tracing::warn!("font data has no face {}", font.index);
        }
        let read = face.is_some();
        let mut resources = self.resources.borrow_mut();
        match face {
            Some(face) => resources.set_font(id.0, face),
            None => resources.unreadable_font(id.0),
        }
        read
    }

    pub(crate) fn image(
        &self,
        id: u32,
        (width, height): (u32, u32),
        stride: u32,
        pixels: &[u8],
    ) -> Result<(), VulkanError> {
        let texture = self.renderer.borrow_mut().import_memory(
            pixels,
            DrmFourcc::Argb8888 as u32,
            (width, height),
            stride as usize,
            false,
        )?;
        self.resources.borrow_mut().set_image(
            id,
            Image {
                texture,
                held: None,
            },
        );
        Ok(())
    }

    pub(crate) fn image_of_dmabuf(&self, id: u32, plane: Dmabuf<'_>) -> Result<(), VulkanError> {
        let planes = [Plane {
            fd: plane.fd,
            offset: plane.offset,
            stride: plane.stride,
        }];
        let texture = self.renderer.borrow_mut().import_dmabuf(
            &meridian_vulkan::Dmabuf {
                width: plane.width,
                height: plane.height,
                fourcc: plane.fourcc,
                modifier: plane.modifier,
                planes: &planes,
                encoding: Encoding::default(),
            },
            false,
            false,
        )?;
        self.resources.borrow_mut().set_image(
            id,
            Image {
                texture,
                held: None,
            },
        );
        Ok(())
    }

    pub(crate) fn let_go_of_image(&self, id: u32) {
        self.resources.borrow_mut().remove_image(id);
    }

    pub(crate) fn canvas(
        self: &Rc<Self>,
        surface: &WlSurface,
        told: Told,
        shown: bool,
    ) -> Rc<OwnCanvas> {
        // Drawn at a fractional scale, a buffer is shown at its logical
        // size through a viewport.
        let scaled = shown
            .then_some(
                self.bound
                    .fractional
                    .as_ref()
                    .zip(self.bound.viewporter.as_ref()),
            )
            .flatten()
            .map(|(fractional, viewporter)| {
                (
                    fractional.get_fractional_scale(surface, &self.handle, Arc::clone(&told)),
                    viewporter.get_viewport(surface, &self.handle, ()),
                )
            });
        let canvas = Rc::new(OwnCanvas {
            drawing: Rc::clone(self),
            surface: surface.clone(),
            scaled,
            told,
            shown,
            model: RefCell::default(),
            tracker: RefCell::default(),
            target: RefCell::default(),
            drawn: Cell::new(None),
            history: RefCell::default(),
            buffers: RefCell::default(),
            framed: Seen::new(),
            due: Cell::new(false),
            presented: Arc::default(),
            aiming: Cell::new(None),
            attached: Cell::new(false),
            frame: Cell::new(None),
            framing: RefCell::default(),
            effect: RefCell::default(),
            blurred: RefCell::default(),
            synced: RefCell::default(),
            bases: RefCell::default(),
            frosted: RefCell::default(),
        });
        let mut canvases = self.canvases.borrow_mut();
        canvases.retain(|canvas| canvas.strong_count() > 0);
        canvases.push(Rc::downgrade(&canvas));
        canvas
    }

    /// Draws again each canvas that is due and was shown since it was last
    /// drawn, or is animating: whether animations came to rest, which its
    /// surface's view hears of.
    pub(crate) fn redraw(&self, now: Instant) -> bool {
        let canvases: Vec<_> = self
            .canvases
            .borrow()
            .iter()
            .filter_map(Weak::upgrade)
            .collect();
        let mut settled = false;
        for canvas in canvases {
            settled |= canvas.redraw(now);
        }
        settled
    }

    pub(crate) fn rests_at(&self) -> Option<Instant> {
        self.canvases
            .borrow()
            .iter()
            .filter_map(Weak::upgrade)
            .filter(|canvas| canvas.shown && canvas.told().suspended())
            .filter_map(|canvas| canvas.model.borrow().settles_at())
            .min()
    }

    fn prepare(&self, renderer: &mut Renderer) {
        if tracing::enabled!(tracing::Level::TRACE) {
            trace_gpu_time(renderer);
        }
        let look = self.look.borrow();
        self.glyphs.prepare(look.hinting);
        self.icons.set_accent(look.accent);
        self.icons.prepare(&look.icon_theme);
        self.icons.take_up(renderer, &mut self.raster.borrow_mut());
    }
}

/// What the GPU took over the draws that ended since the last, and over
/// each of their passes.
fn trace_gpu_time(renderer: &mut Renderer) {
    let took = renderer.take_gpu_time().filter(|took| !took.is_zero());
    let passes = renderer.take_gpu_passes();
    let Some(took) = took else {
        return;
    };
    let passes = passes
        .iter()
        .map(|(pass, took)| {
            format!(
                "{}:{}x{}:{:.2}",
                pass.what,
                pass.size.0,
                pass.size.1,
                took.as_secs_f64() * 1000.0
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    tracing::trace!(took_ms = took.as_secs_f64() * 1000.0, passes, "gpu");
}

struct CanvasBuffer {
    buffer: WlBuffer,
    memory: Memory,
    size: (i32, i32),
    busy: Arc<AtomicBool>,
    release: Option<syncobj::Release>,
    count: u64,
}

impl CanvasBuffer {
    fn free(&self) -> bool {
        match &self.release {
            Some(release) => release.given_back(),
            None => !self.busy.load(Ordering::Relaxed),
        }
    }
}

enum Memory {
    Shm(File),
    Shared(Texture),
}

impl Drop for CanvasBuffer {
    fn drop(&mut self) {
        self.buffer.destroy();
    }
}

pub(crate) struct OwnCanvas {
    drawing: Rc<OwnDrawing>,
    surface: WlSurface,
    scaled: Option<(WpFractionalScaleV1, WpViewport)>,
    told: Told,
    shown: bool,
    model: RefCell<Model>,
    tracker: RefCell<Tracker<Texture>>,
    target: RefCell<Option<Texture>>,
    drawn: Cell<Option<(Size<i32, Physical>, u32)>>,
    history: RefCell<History>,
    buffers: RefCell<Vec<CanvasBuffer>>,
    framed: Arc<Seen>,
    /// It changed since it was last drawn.
    due: Cell<bool>,
    presented: Arc<Mutex<presented::Shown>>,
    aiming: Cell<Option<(Instant, Instant)>>,
    attached: Cell<bool>,
    frame: Cell<Option<Frame>>,
    framing: RefCell<Framing>,
    effect: RefCell<Option<ExtBackgroundEffectSurfaceV1>>,
    blurred: RefCell<Vec<Bounds>>,
    synced: RefCell<Option<WpLinuxDrmSyncobjSurfaceV1>>,
    bases: RefCell<HashMap<Id, Id>>,
    frosted: RefCell<HashMap<Id, Frosted>>,
}

struct Frosted {
    backdrop: Backdrop,
    inside: Id,
}

type Bounds = (i32, i32, i32, i32);

#[derive(Default)]
struct Framing {
    model: Model,
    made_for: Option<(Frame, (u32, u32))>,
}

impl OwnCanvas {
    pub(crate) fn apply(&self, bytes: &[u8], now: Instant) {
        let pace = self.drawing.look.borrow().pace;
        let (_, refused) = self.model.borrow_mut().apply(bytes, now, pace);
        if let Some(refused) = refused {
            tracing::error!("an edit of the toolkit's own was refused: {refused}");
        }
        self.due.set(true);
    }

    pub(crate) fn set_frame(&self, frame: Option<Frame>) {
        if self.frame.replace(frame) != frame {
            self.due.set(true);
        }
    }

    /// Whether the compositor showed what was last committed, so that a
    /// new draw is not one it would have to drop.
    pub(crate) fn framed(&self) -> bool {
        self.framed.shown()
    }

    pub(crate) fn take_frame(&self) -> bool {
        self.framed.take_shown()
    }

    pub(crate) fn await_frame(&self) {
        self.framed.await_shown();
    }

    pub(crate) fn draw(&self, now: Instant) {
        let (first, aimed) = self
            .presented
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .aimed(now);
        let settled = self.settle(aimed);
        if !self.shown {
            return;
        }
        self.due.set(false);
        self.aiming.set(Some((first, aimed)));
        if let Err(error) = self.draw_shown(aimed) {
            tracing::warn!("cannot draw a canvas: {error}");
            self.tracker.borrow_mut().reset();
        }
        self.told().settled.extend(settled);
    }

    fn redraw(&self, now: Instant) -> bool {
        if self.shown && self.told().suspended() {
            return self.settle_unseen(now);
        }
        if !self.shown || !self.framed() || self.framed.awaited() || self.told().awaits_commit() {
            return false;
        }
        let rescaled = self.attached.get()
            && self.drawn.get().map(|(_, scale)| scale) != Some(self.wanted_scale());
        let animating = self.model.borrow().animating();
        if !(self.due.get() || animating || rescaled) {
            return false;
        }
        let before = self.told().settled.len();
        self.draw(now);
        self.surface.commit();
        self.told().settled.len() > before
    }

    fn settle_unseen(&self, now: Instant) -> bool {
        self.due.set(true);
        let settled = self.settle(now);
        let any = !settled.is_empty();
        self.told().settled.extend(settled);
        any
    }

    fn settle(&self, now: Instant) -> Vec<u32> {
        let mut settled = Vec::new();
        self.model
            .borrow_mut()
            .settle(now, |cookie| settled.push(cookie));
        settled
    }

    fn told(&self) -> std::sync::MutexGuard<'_, crate::surface::Told> {
        self.told.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wanted_scale(&self) -> u32 {
        let told = self.told();
        if self.scaled.is_some()
            && let Some(scale) = told.fractional_scale
        {
            return scale.max(1);
        }
        let whole = told.preferred_scale.unwrap_or_else(|| {
            told.entered
                .iter()
                .filter_map(output_scale)
                .max()
                .unwrap_or(1)
        });
        whole.max(1).unsigned_abs().saturating_mul(120)
    }

    fn draw_shown(&self, now: Instant) -> Result<(), DrawError> {
        let scale = self.wanted_scale();
        let model = &mut *self.model.borrow_mut();
        let (width, height) = model.tree.size();
        if model.tree.root().is_none() || width == 0 || height == 0 {
            return Ok(());
        }
        let too_large = || DrawError::TooLarge(width, height, scale);
        // Rounded half away from zero, as a fractional scale has it.
        let pixel = |side: u32| {
            i32::try_from((u64::from(side) * u64::from(scale) + 60) / 120).map_err(|_| too_large())
        };
        let size = Size::<i32, Physical>::from((pixel(width)?, pixel(height)?));
        let drawing = &*self.drawing;
        let renderer = &mut *drawing.renderer.borrow_mut();
        let mut buffers = self.buffers.borrow_mut();
        if self.drawn.get() != Some((size, scale)) {
            self.target.replace(None);
            self.tracker.borrow_mut().reset();
            self.history.replace(History::default());
            // What they hold was drawn before the history began again.
            for buffer in buffers.iter_mut() {
                buffer.count = 0;
            }
            self.drawn.set(Some((size, scale)));
        }
        drawing.prepare(renderer);
        let elements = self.elements(model, renderer, size, scale, now);
        let at = self.free_buffer(&mut buffers, renderer, (size.w, size.h))?;
        let buffer = &mut buffers[at];
        let (into, age) = match &buffer.memory {
            Memory::Shared(texture) => {
                let behind = self.history.borrow().count() + 1 - buffer.count;
                let age = if buffer.count == 0 { 0 } else { behind };
                (texture.clone(), usize::try_from(age).unwrap_or(usize::MAX))
            }
            Memory::Shm(_) => (self.target(renderer, size)?, 1),
        };
        let mut tracker = self.tracker.borrow_mut();
        let drawn = tracker.changed_frame(elements, size, age, CLEAR);
        if drawn.is_empty() && self.attached.get() {
            return Ok(());
        }
        let mut drawing_into = || -> Result<Ended, DrawError> {
            let mut frame =
                renderer.frame(&into, (size.w.cast_unsigned(), size.h.cast_unsigned()))?;
            scene::draw(&mut frame, &drawn, size, Transform::Normal, CLEAR)?;
            Ok(frame.finish()?)
        };
        let drew = drawing_into();
        drop(drawn);
        let ended = match drew {
            Ok(ended) => ended,
            Err(error) => {
                tracker.reset();
                return Err(error);
            }
        };
        let damage = tracker.last_damage().map(<[_]>::to_vec).unwrap_or_default();
        drop(tracker);
        let count = self.history.borrow().changed(
            damage
                .iter()
                .map(|rect| {
                    Rectangle::<i32, Buffer>::new(
                        Point::from((rect.loc.x, rect.loc.y)),
                        Size::from((rect.size.w, rect.size.h)),
                    )
                })
                .collect(),
        );
        if let Memory::Shm(file) = &buffer.memory {
            self.copy_behind(renderer, &into, file, buffer.count)?;
        }
        buffer.count = count;
        self.attach(buffer, &damage, ended.sync_file());
        match &self.scaled {
            Some((_, viewport)) => viewport.set_destination(
                i32::try_from(width).map_err(|_| too_large())?,
                i32::try_from(height).map_err(|_| too_large())?,
            ),
            None if self.surface.version() >= 3 => {
                self.surface.set_buffer_scale((scale / 120).cast_signed());
            }
            None => {}
        }
        Ok(())
    }

    fn elements(
        &self,
        model: &mut Model,
        renderer: &mut Renderer,
        size: Size<i32, Physical>,
        scale: u32,
        now: Instant,
    ) -> Vec<meridian_renderer::OutputElement> {
        let drawing = &*self.drawing;
        let spot = Spot {
            origin: Point::default(),
            scale: Scale::from(f64::from(scale) / 120.0),
            alpha: 1.0,
        };
        let frame = self.frame.get();
        // The window's edges sit on whole pixels, as its content does.
        let shape = frame.map(|frame| {
            let room = (f64::from(frame.room) * spot.scale.x).round();
            let rect = Rectangle::new(
                Point::from((room, room)),
                Size::from((
                    f64::from(size.w) - 2.0 * room,
                    f64::from(size.h) - 2.0 * room,
                )),
            );
            (rect, Radii::all(f64::from(frame.radius) * spot.scale.x))
        });
        let painting = Painting {
            now,
            target: &Target::SDR,
            area: None,
            glyphs: &drawing.glyphs,
            icons: &drawing.icons,
            raster: &drawing.raster,
            shape,
            stretch: Scale::from(1.0),
            drives: Drives::default(),
            display: false,
        };
        let mut elements = {
            let resources = drawing.resources.borrow();
            canvas::elements(model, &resources, renderer, spot, painting)
        };
        let window = shape.map_or(Rectangle::from_size(size), |(rect, _)| rect.to_i32_round());
        self.frost(&mut elements, &model.glass, renderer, window);
        elements.extend(self.glass(&model.glass, spot.scale));
        if let Some(frame) = frame {
            let painting = Painting {
                shape: None,
                ..painting
            };
            elements.extend(self.shadow(frame, model.tree.size(), renderer, spot, painting));
        }
        elements
    }

    fn target(
        &self,
        renderer: &mut Renderer,
        size: Size<i32, Physical>,
    ) -> Result<Texture, DrawError> {
        let mut target = self.target.borrow_mut();
        if let Some(target) = &*target {
            return Ok(target.clone());
        }
        let made = gpu::texture_of(renderer, "canvas", DrmFourcc::Argb8888, (size.w, size.h))?;
        self.tracker.borrow_mut().reset();
        Ok(target.insert(made).clone())
    }

    /// Puts the blur of what the canvas draws under each of `panes` in
    /// place of the pane's mark among `elements`, the lowest pane first, so
    /// that one over another blurs it too. Only what is within `window`,
    /// and within the cut of the group a pane is in, is blurred, and the
    /// blur runs on at their edges as it is there: what is round them is
    /// not behind the glass. A pane with nothing of the canvas under it
    /// shows what is behind the surface alone.
    fn frost(
        &self,
        elements: &mut Vec<meridian_renderer::OutputElement>,
        panes: &[canvas::GlassPane],
        renderer: &mut Renderer,
        window: Rectangle<i32, Physical>,
    ) {
        let clarity = self.drawing.look.borrow().clarity;
        let mut frosted = self.frosted.borrow_mut();
        frosted.retain(|pane, _| panes.iter().any(|shown| shown.id == *pane));
        for pane in panes {
            let Some(index) = elements.iter().position(|element| element.id == pane.id) else {
                continue;
            };
            let blur = thinned(pane.frost, f64::from(clarity));
            let Some(window) = elements[index]
                .clip
                .map_or(Some(window), |cut| cut.intersection(window))
            else {
                continue;
            };
            let needed = grown(pane.placed.extent().to_i32_up(), reach(blur.0))
                .intersection(window)
                .filter(|needed| {
                    elements[index + 1..]
                        .iter()
                        .filter_map(meridian_renderer::OutputElement::area)
                        .any(|area| area.overlaps(*needed))
                });
            let Some(needed) = needed else {
                frosted.remove(&pane.id);
                continue;
            };
            let fits = frosted.get(&pane.id).is_some_and(|kept| {
                let backdrop = &kept.backdrop;
                (backdrop.halvings, backdrop.spread) == blur && backdrop.area.contains_rect(needed)
            });
            if !fits {
                let area = grown(needed, SLACK).intersection(window).unwrap_or(needed);
                match Backdrop::new(renderer, evened(area, 1 << blur.0, window), blur) {
                    Ok(backdrop) => {
                        let inside = frosted
                            .remove(&pane.id)
                            .map_or_else(Id::new, |kept| kept.inside);
                        frosted.insert(pane.id, Frosted { backdrop, inside });
                    }
                    Err(error) => {
                        tracing::warn!("cannot blur under glass: {error}");
                        continue;
                    }
                }
            }
            let Some(kept) = frosted.get_mut(&pane.id) else {
                continue;
            };
            if let Err(error) = kept
                .backdrop
                .update(renderer, &elements[index + 1..], CLEAR)
            {
                tracing::warn!("cannot blur under glass: {error}");
                continue;
            }
            let backdrop = &kept.backdrop;
            let mut glass = Pane {
                id: pane.id,
                inside_id: kept.inside,
                blur: backdrop.blurred().clone(),
                history: backdrop.history.clone(),
                area: backdrop.area,
                shape: pane.placed,
                contrast: pane.contrast,
                clarity,
                white: 1.0,
            }
            .elements();
            // What the canvas draws under it may leave some of the blur
            // clear, where what is behind the surface shows.
            for element in &mut glass {
                element.opaque.clear();
            }
            elements.splice(index..=index, glass);
        }
    }

    fn glass(
        &self,
        panes: &[canvas::GlassPane],
        scale: Scale<f64>,
    ) -> Vec<meridian_renderer::OutputElement> {
        let drawing = &*self.drawing;
        let blurs = drawing
            .bound
            .effects
            .as_ref()
            .filter(|(_, blurs)| blurs.load(Ordering::Relaxed));
        let mut bases = self.bases.borrow_mut();
        bases.retain(|pane, _| panes.iter().any(|shown| shown.id == *pane));
        let mut under = |pane: &canvas::GlassPane, color: [f32; 4]| {
            let id = *bases.entry(pane.id).or_default();
            let rect = pane.shape.rect.to_f64();
            let [top_left, top_right, bottom_right, bottom_left] =
                pane.shape.radii.map(|radius| f64::from(radius.max(0)));
            RoundedRect::new(
                id,
                rect,
                color,
                Radii {
                    top_left,
                    top_right,
                    bottom_right,
                    bottom_left,
                },
                pane.shape.opacity,
            )
            .element(scale)
        };
        if let Some((manager, _)) = blurs {
            let region: Vec<Bounds> = panes.iter().flat_map(|pane| strips(&pane.shape)).collect();
            if *self.blurred.borrow() != region {
                let mut effect = self.effect.borrow_mut();
                let effect = effect.get_or_insert_with(|| {
                    manager.get_background_effect(&self.surface, &drawing.handle, ())
                });
                if region.is_empty() {
                    effect.set_blur_region(None);
                } else {
                    let made = drawing.bound.compositor.create_region(&drawing.handle, ());
                    for &(x, y, width, height) in &region {
                        made.add(x, y, width, height);
                    }
                    effect.set_blur_region(Some(&made));
                    made.destroy();
                }
                self.blurred.replace(region);
            }
            return panes
                .iter()
                .filter_map(|pane| Some(under(pane, pane.contrast.veil()?)))
                .collect();
        }
        if let Some(effect) = self.effect.borrow_mut().take() {
            effect.destroy();
            self.blurred.borrow_mut().clear();
        }
        let look = drawing.look.borrow();
        panes.iter().map(|pane| under(pane, look.glass)).collect()
    }

    fn shadow(
        &self,
        frame: Frame,
        size: (u32, u32),
        renderer: &mut Renderer,
        spot: Spot,
        painting: Painting<'_>,
    ) -> Vec<meridian_renderer::OutputElement> {
        let framing = &mut *self.framing.borrow_mut();
        if framing.made_for != Some((frame, size)) {
            let mut bytes = Vec::new();
            for edit in framed(frame, size) {
                edit.write_within_limits(&mut bytes);
            }
            framing.model.apply(&bytes, painting.now, Pace::default());
            framing.made_for = Some((frame, size));
        }
        let resources = self.drawing.resources.borrow();
        canvas::elements(&mut framing.model, &resources, renderer, spot, painting)
    }

    fn copy_behind(
        &self,
        renderer: &mut Renderer,
        target: &Texture,
        file: &File,
        count: u64,
    ) -> Result<(), DrawError> {
        let (width, height) = target.size();
        let size = Size::<i32, Physical>::from((width.cast_signed(), height.cast_signed()));
        let whole = vec![Rectangle::<i32, Buffer>::from_size(Size::from((
            size.w, size.h,
        )))];
        let behind = self
            .history
            .borrow()
            .since(count)
            .filter(|_| count > 0)
            .unwrap_or(whole);
        let (top, bottom) = behind.iter().fold((size.h, 0), |(top, bottom), rect| {
            (top.min(rect.loc.y), bottom.max(rect.loc.y + rect.size.h))
        });
        let (top, bottom) = (top.clamp(0, size.h), bottom.clamp(0, size.h));
        if bottom > top {
            let readback = renderer.read(
                target,
                Region {
                    x: 0,
                    y: top.cast_unsigned(),
                    width,
                    height: (bottom - top).cast_unsigned(),
                },
            )?;
            let stride = u64::from(width) * 4;
            file.write_all_at(readback.stored()?, u64::from(top.cast_unsigned()) * stride)?;
        }
        Ok(())
    }

    fn attach(
        &self,
        buffer: &mut CanvasBuffer,
        damage: &[Rectangle<i32, Physical>],
        fence: Option<BorrowedFd<'_>>,
    ) {
        self.sync(buffer, fence);
        buffer.busy.store(true, Ordering::Relaxed);
        self.surface.attach(Some(&buffer.buffer), 0, 0);
        for rect in damage {
            self.surface
                .damage_buffer(rect.loc.x, rect.loc.y, rect.size.w, rect.size.h);
        }
        self.framed.ask(&self.surface, &self.drawing.handle);
        if let (Some((presentation, clock)), Some(aiming)) =
            (&self.drawing.bound.presentation, self.aiming.take())
            && let Some(&clock) = clock.get()
        {
            presented::ask(
                (presentation, clock),
                &self.surface,
                &self.drawing.handle,
                aiming,
                &self.presented,
            );
        }
        self.attached.set(true);
    }

    fn sync(&self, buffer: &mut CanvasBuffer, fence: Option<BorrowedFd<'_>>) {
        let drawing = &*self.drawing;
        let synced = {
            let explicit = drawing.explicit.borrow();
            explicit
                .as_ref()
                .zip(buffer.release.as_mut())
                .map(|(explicit, release)| {
                    let mut synced = self.synced.borrow_mut();
                    let synced = synced
                        .get_or_insert_with(|| explicit.surface(&self.surface, &drawing.handle));
                    explicit.sync(synced, release, fence)
                })
        };
        match synced {
            Some(Ok(())) => return,
            Some(Err(error)) => {
                tracing::warn!("dmabufs are synced by their fences: {error}");
                drawing.explicit.replace(None);
            }
            None => {}
        }
        if let Some(synced) = self.synced.take() {
            synced.destroy();
        }
        buffer.release = None;
    }

    fn free_buffer(
        &self,
        buffers: &mut Vec<CanvasBuffer>,
        renderer: &mut Renderer,
        size: (i32, i32),
    ) -> Result<usize, DrawError> {
        let free = CanvasBuffer::free;
        // Buffers of a size no longer drawn are kept until this size has
        // one free, each a memory to take in the meantime.
        if buffers
            .iter()
            .any(|buffer| buffer.size == size && free(buffer))
        {
            buffers.retain(|buffer| buffer.size == size || !free(buffer));
        }
        if let Some(at) = buffers
            .iter()
            .position(|buffer| buffer.size == size && free(buffer))
        {
            return Ok(at);
        }
        // The oldest buffer of another size let go of gives up its memory,
        // where the driver lets an image of the new size take it.
        let replaced = buffers.iter().position(free).map(|at| buffers.remove(at));
        let reusing = replaced.as_ref().and_then(|buffer| match &buffer.memory {
            Memory::Shared(texture) => Some(texture),
            Memory::Shm(_) => None,
        });
        // Past the most, the oldest let go of goes first.
        while buffers.len() >= MOST_BUFFERS {
            let Some(oldest) = buffers.iter().position(free) else {
                break;
            };
            buffers.remove(oldest);
        }
        let shared = self.shared_buffer(renderer, size, reusing).transpose();
        let buffer = match shared {
            Some(Ok(buffer)) => buffer,
            Some(Err(error)) => {
                tracing::warn!("canvases are drawn into shared memory: {error}");
                self.drawing.shareable.borrow_mut().clear();
                self.shm_buffer(size)?
            }
            None => self.shm_buffer(size)?,
        };
        buffers.push(buffer);
        Ok(buffers.len() - 1)
    }

    fn shared_buffer(
        &self,
        renderer: &mut Renderer,
        (width, height): (i32, i32),
        reusing: Option<&Texture>,
    ) -> Result<Option<CanvasBuffer>, VulkanError> {
        let drawing = &*self.drawing;
        let shareable = drawing.shareable.borrow();
        let Some(dmabuf) = drawing
            .bound
            .dmabuf
            .as_ref()
            .filter(|_| !shareable.is_empty())
        else {
            return Ok(None);
        };
        let fourcc = DrmFourcc::Argb8888 as u32;
        let (texture, exported) = renderer.export_dmabuf(
            fourcc,
            (width.cast_unsigned(), height.cast_unsigned()),
            &shareable,
            reusing,
        )?;
        let params = dmabuf.create_params(&drawing.handle, ());
        for (plane, &(offset, stride)) in (0..).zip(&exported.planes) {
            params.add(
                exported.file.as_fd(),
                plane,
                offset,
                stride,
                (exported.modifier >> 32) as u32,
                (exported.modifier & 0xffff_ffff) as u32,
            );
        }
        let busy = Arc::new(AtomicBool::new(false));
        let buffer = params.create_immed(
            width,
            height,
            fourcc,
            DmabufFlags::empty(),
            &drawing.handle,
            Arc::clone(&busy),
        );
        params.destroy();
        let release = drawing.explicit.borrow().as_ref().and_then(|explicit| {
            explicit
                .release(&drawing.handle)
                .inspect_err(|error| tracing::warn!("a dmabuf is synced by its fences: {error}"))
                .ok()
        });
        Ok(Some(CanvasBuffer {
            buffer,
            memory: Memory::Shared(texture),
            size: (width, height),
            busy,
            release,
            count: 0,
        }))
    }

    fn shm_buffer(&self, size: (i32, i32)) -> Result<CanvasBuffer, DrawError> {
        let drawing = &*self.drawing;
        let shm = drawing.bound.shm.as_ref().ok_or(DrawError::NoShm)?;
        let (width, height) = size;
        let stride = width.checked_mul(4);
        let length = stride.and_then(|stride| stride.checked_mul(height));
        let (Some(stride), Some(length)) = (stride, length) else {
            return Err(DrawError::TooLarge(
                width.cast_unsigned(),
                height.cast_unsigned(),
                120,
            ));
        };
        let file = File::from(
            rustix::fs::memfd_create("canvas", MemfdFlags::CLOEXEC).map_err(io::Error::from)?,
        );
        file.set_len(u64::from(length.cast_unsigned()))?;
        let pool = shm.create_pool(file.as_fd(), length, &drawing.handle, ());
        let busy = Arc::new(AtomicBool::new(false));
        let buffer = pool.create_buffer(
            0,
            width,
            height,
            stride,
            wl_shm::Format::Argb8888,
            &drawing.handle,
            Arc::clone(&busy),
        );
        pool.destroy();
        Ok(CanvasBuffer {
            buffer,
            memory: Memory::Shm(file),
            size,
            busy,
            release: None,
            count: 0,
        })
    }

    pub(crate) fn pixels(
        &self,
        scale: u32,
        (width, height): (u32, u32),
    ) -> Result<Pixels, DrawError> {
        let too_large = || DrawError::TooLarge(width, height, scale);
        let pixel = |side: u32| {
            u32::try_from((u64::from(side) * u64::from(scale)).div_ceil(120).max(1))
                .ok()
                .and_then(|side| i32::try_from(side).ok())
                .ok_or_else(too_large)
        };
        let size = Size::<i32, Physical>::from((pixel(width)?, pixel(height)?));
        let now = Instant::now();
        let settled = self.settle(now);
        self.told().settled.extend(settled);
        let drawing = &*self.drawing;
        let renderer = &mut *drawing.renderer.borrow_mut();
        let target = gpu::texture_of(renderer, "copy", DrmFourcc::Argb8888, (size.w, size.h))?;
        drawing.prepare(renderer);
        let spot = Spot {
            origin: Point::default(),
            scale: Scale::from(f64::from(scale) / 120.0),
            alpha: 1.0,
        };
        let painting = Painting {
            now,
            target: &Target::SDR,
            area: Some(Rectangle::from_size(size)),
            glyphs: &drawing.glyphs,
            icons: &drawing.icons,
            raster: &drawing.raster,
            shape: None,
            stretch: Scale::from(1.0),
            drives: Drives::default(),
            display: false,
        };
        let elements = {
            let resources = drawing.resources.borrow();
            canvas::elements(
                &mut self.model.borrow_mut(),
                &resources,
                renderer,
                spot,
                painting,
            )
        };
        scene::draw_into(renderer, &target, elements, size, Transform::Normal, CLEAR)?;
        let readback = renderer.read(
            &target,
            Region {
                x: 0,
                y: 0,
                width: size.w.cast_unsigned(),
                height: size.h.cast_unsigned(),
            },
        )?;
        Ok(Pixels {
            width: size.w.cast_unsigned(),
            height: size.h.cast_unsigned(),
            stride: size.w.cast_unsigned() * 4,
            bytes: readback.stored()?.to_vec(),
        })
    }
}

fn framed(frame: Frame, (width, height): (u32, u32)) -> Vec<Edit> {
    let id = |id: u32| NodeId(NonZeroU32::new(id).expect("a frame's ids start at 1"));
    let room = frame.room as f32;
    let rect = Rect {
        x: room,
        y: room,
        width: (width as f32 - 2.0 * room).max(0.0),
        height: (height as f32 - 2.0 * room).max(0.0),
    };
    let cast = |spread: f32, blur: f32, alpha: f32| {
        NodeData::Shadow(Shadow {
            rect,
            radii: [frame.radius; 4],
            offset: At::default(),
            blur,
            spread,
            color: [0.0, 0.0, 0.0, alpha],
            inset: false,
        })
    };
    let shadow = WindowShadow::of(frame.active);
    // A blur radius is twice the deviation, as CSS's.
    let [near, far] = shadow
        .layers
        .map(|layer| cast(layer.spread, 2.0 * layer.deviation, layer.alpha));
    vec![
        Edit::Size { width, height },
        Edit::Node {
            id: id(1),
            node: NodeData::Group(Group::default()),
        },
        Edit::Node {
            id: id(2),
            node: far,
        },
        Edit::Node {
            id: id(3),
            node: near,
        },
        Edit::Node {
            id: id(4),
            node: cast(1.0, 0.0, shadow.outline),
        },
        Edit::Children {
            group: id(1),
            children: vec![id(2), id(3), id(4)],
        },
        Edit::Root(Some(id(1))),
    ]
}

fn strips(shape: &meridian_renderer::glass::Shape) -> Vec<Bounds> {
    let rect = shape.rect;
    let (x, y, width, height) = (rect.loc.x, rect.loc.y, rect.size.w, rect.size.h);
    if width <= 0 || height <= 0 {
        return Vec::new();
    }
    let [top_left, top_right, bottom_right, bottom_left] = shape
        .radii
        .map(|radius| radius.clamp(0, width.min(height) / 2));
    // How far in from its side a corner of `radius` is, `row` rows in from
    // its end.
    let inset = |radius: i32, row: i32| {
        if row >= radius {
            return 0;
        }
        let from = f64::from(radius - row) - 0.5;
        let radius = f64::from(radius);
        (radius - (radius * radius - from * from).max(0.0).sqrt()).round() as i32
    };
    let mut strips = Vec::new();
    let top = top_left.max(top_right);
    let bottom = bottom_left.max(bottom_right);
    for row in 0..top.min(height) {
        let (left, right) = (inset(top_left, row), inset(top_right, row));
        strips.push((x + left, y + row, width - left - right, 1));
    }
    let middle = height - top - bottom;
    if middle > 0 {
        strips.push((x, y + top, width, middle));
    }
    for row in 0..bottom.min(height - top) {
        let (left, right) = (inset(bottom_left, row), inset(bottom_right, row));
        strips.push((x + left, y + height - 1 - row, width - left - right, 1));
    }
    strips
}

impl Drop for OwnCanvas {
    fn drop(&mut self) {
        if let Some(effect) = self.effect.get_mut().take() {
            effect.destroy();
        }
        if let Some(synced) = self.synced.get_mut().take() {
            synced.destroy();
        }
        if let Some((fractional, viewport)) = &self.scaled {
            fractional.destroy();
            viewport.destroy();
        }
    }
}

fn output_scale(output: &WlOutput) -> Option<i32> {
    let told = output.data::<Mutex<outputs::Told>>()?;
    Some(told.lock().unwrap_or_else(PoisonError::into_inner).scale)
}

impl Dispatch<WpFractionalScaleV1, Told> for Heard {
    fn event(
        _: &mut Self,
        _: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        told: &Told,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event {
            told.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .fractional_scale = Some(scale);
        }
    }
}

wayland_client::delegate_noop!(Heard: ignore WpFractionalScaleManagerV1);
wayland_client::delegate_noop!(Heard: ignore WpViewporter);
wayland_client::delegate_noop!(Heard: ignore WpViewport);

impl Dispatch<ExtBackgroundEffectManagerV1, Arc<AtomicBool>> for Heard {
    fn event(
        heard: &mut Self,
        _: &ExtBackgroundEffectManagerV1,
        event: ext_background_effect_manager_v1::Event,
        blurs: &Arc<AtomicBool>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_background_effect_manager_v1::Event::Capabilities { flags } = event {
            let blur = flags.into_result().is_ok_and(|flags| {
                flags.contains(ext_background_effect_manager_v1::Capability::Blur)
            });
            blurs.store(blur, Ordering::Relaxed);
            heard.changed = true;
        }
    }
}

wayland_client::delegate_noop!(Heard: ignore ExtBackgroundEffectSurfaceV1);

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
            busy.store(false, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use meridian_renderer::{
        geometry::{Point, Rectangle, Size},
        glass::Shape,
    };

    use super::strips;

    fn shape(width: i32, height: i32, radii: [i32; 4]) -> Shape {
        Shape {
            rect: Rectangle::new(Point::from((5, 7)), Size::from((width, height))),
            radii,
            opacity: 1.0,
        }
    }

    #[test]
    fn a_square_pane_is_one_strip_and_a_rounded_one_steps_in_at_its_corners() {
        assert_eq!(strips(&shape(10, 6, [0; 4])), [(5, 7, 10, 6)]);
        assert_eq!(
            strips(&shape(10, 8, [3, 0, 3, 0])),
            [
                (6, 7, 9, 1),
                (5, 8, 10, 1),
                (5, 9, 10, 1),
                (5, 10, 10, 2),
                (5, 14, 9, 1),
                (5, 13, 10, 1),
                (5, 12, 10, 1),
            ]
        );
        assert!(strips(&shape(0, 6, [3; 4])).is_empty());
    }
}
