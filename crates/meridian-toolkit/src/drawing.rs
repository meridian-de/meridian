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
    os::fd::OwnedFd,
    rc::{Rc, Weak},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

use drm_fourcc::DrmFourcc;
use meridian_canvas::{
    Border, Edit, FontId, Group, NodeData, NodeId, Point as At, Rect, Rectangle as Filled, Shadow,
};
use meridian_renderer::{
    canvas::{
        self, Painting, Spot,
        model::{Image, Model, Pace, Resources},
    },
    face::Face,
    geometry::{Buffer, Physical, Point, Rectangle, Scale, Size, Transform},
    glass::backdrop::Backdrop,
    gpu,
    icon::Icons,
    raster::Rasterizer,
    rounded::Radii,
    scene::{self, History, Id, Tracker},
    target::Target,
    text::{Glyphs, Hinting},
};
use meridian_style::WindowShadow;
use meridian_text::FontData;
use meridian_vulkan::{Encoding, Ended, Matrix, Plane, Region, Renderer, Texture, VulkanError, vk};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle,
    protocol::{
        wl_buffer::WlBuffer, wl_compositor::WlCompositor, wl_shm::WlShm, wl_surface::WlSurface,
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
    linux_dmabuf::zv1::client::zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
    linux_drm_syncobj::v1::client::{
        wp_linux_drm_syncobj_manager_v1::WpLinuxDrmSyncobjManagerV1,
        wp_linux_drm_syncobj_surface_v1::WpLinuxDrmSyncobjSurfaceV1,
    },
    presentation_time::client::wp_presentation::WpPresentation,
    viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter},
};

mod buffers;
mod effects;
mod presented;

use crate::{
    display::Heard,
    image::{Dmabuf, Pixels},
    outputs,
    surface::{Seen, Shared as Told},
    syncobj,
};

const CLEAR: [f32; 4] = [0.0; 4];

const MAX_BUFFERS: usize = 3;

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Look {
    pub(crate) hinting: Hinting,
    pub(crate) icon_theme: String,
    pub(crate) accent: u32,
    pub(crate) pace: Pace,
    pub(crate) glass: [f32; 4],
    pub(crate) clarity: f32,
    pub(crate) refraction: f32,
    pub(crate) bend: meridian_renderer::glass::pane::Bend,
    pub(crate) corner_scale: f32,
    pub(crate) simple_corners: bool,
}

impl Look {
    pub(crate) fn of(
        rendering: &meridian_style::Rendering,
        glass: [f32; 4],
        choices: &meridian_style::Choices,
    ) -> Self {
        let icon_theme = if rendering.icon_theme.is_empty() {
            Self::default().icon_theme
        } else {
            rendering.icon_theme.clone()
        };
        Self {
            hinting: Hinting::parse(&rendering.hinting),
            icon_theme,
            accent: choices.accent,
            pace: Pace {
                // Animations off are there at once.
                speed: if rendering.animations {
                    rendering.speed
                } else {
                    f64::INFINITY
                },
                reduced: rendering.reduced_motion,
            },
            glass: [glass[0], glass[1], glass[2], 1.0],
            clarity: choices.glass_clarity,
            refraction: choices.glass_refraction,
            bend: meridian_renderer::glass::pane::Bend::outward_if(
                choices.glass_refraction_outward,
            ),
            corner_scale: choices.corner_scale,
            simple_corners: choices.simple_corners,
        }
    }
}

impl Default for Look {
    fn default() -> Self {
        let defaults = meridian_style::Choices::default();
        Self {
            hinting: Hinting::default(),
            icon_theme: String::from("hicolor"),
            accent: defaults.accent,
            pace: Pace::default(),
            glass: [1.0; 4],
            clarity: defaults.glass_clarity,
            refraction: defaults.glass_refraction,
            bend: meridian_renderer::glass::pane::Bend::outward_if(
                defaults.glass_refraction_outward,
            ),
            corner_scale: defaults.corner_scale,
            simple_corners: defaults.simple_corners,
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

fn clip_damage_regions(
    damage: &[crate::image::DamageRect],
    (width, height): (u32, u32),
) -> Vec<Region> {
    let max_x = i64::from(width);
    let max_y = i64::from(height);
    damage
        .iter()
        .filter_map(|rect| {
            if rect.width <= 0 || rect.height <= 0 {
                return None;
            }
            let x0 = i64::from(rect.x).clamp(0, max_x);
            let y0 = i64::from(rect.y).clamp(0, max_y);
            let x1 = (i64::from(rect.x) + i64::from(rect.width)).clamp(0, max_x);
            let y1 = (i64::from(rect.y) + i64::from(rect.height)).clamp(0, max_y);
            let w = u32::try_from(x1 - x0).ok()?;
            let h = u32::try_from(y1 - y0).ok()?;
            (w > 0 && h > 0).then(|| Region {
                x: u32::try_from(x0).unwrap_or(0),
                y: u32::try_from(y0).unwrap_or(0),
                width: w,
                height: h,
            })
        })
        .collect()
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
        meridian_loop::spawn(async move {
            while receiver.recv().await.is_ok() {
                wake();
            }
        });
    }

    pub(crate) fn set_look(&self, look: Look) -> bool {
        let same_corners = self.look.borrow().simple_corners == look.simple_corners;
        if *self.look.borrow() == look {
            return false;
        }
        let pace = look.pace;
        let now = Instant::now();
        self.look.replace(look);
        for canvas in self.canvases.borrow().iter().filter_map(Weak::upgrade) {
            canvas.model.borrow_mut().set_pace(pace, now);
            if !same_corners {
                canvas.drawn.set(None);
            }
            canvas.due.set(true);
        }
        true
    }

    pub(crate) fn all_due(&self) {
        for canvas in self.canvases.borrow().iter().filter_map(Weak::upgrade) {
            canvas.due.set(true);
        }
    }

    pub(crate) fn mark_due(&self, surface: Option<&wayland_client::backend::ObjectId>) {
        if let Some(id) = surface {
            let mut matched = false;
            for canvas in self.canvases.borrow().iter().filter_map(Weak::upgrade) {
                if canvas.surface.id() == *id {
                    canvas.due.set(true);
                    matched = true;
                }
            }
            if matched {
                return;
            }
        }
        self.all_due();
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
                content: None,
            },
        );
        Ok(())
    }

    pub(crate) fn image_of_dmabuf(&self, id: u32, dmabuf: Dmabuf<'_>) -> Result<(), VulkanError> {
        let texture = self.import_dmabuf_texture(dmabuf)?;
        self.resources.borrow_mut().set_image(
            id,
            Image {
                texture,
                held: None,
                content: None,
            },
        );
        Ok(())
    }

    pub(crate) fn let_go_of_image(&self, id: u32) {
        self.resources.borrow_mut().remove_image(id);
    }

    pub(crate) fn device(&self) -> Arc<meridian_vulkan::Device> {
        Arc::clone(self.renderer.borrow().device())
    }

    pub(crate) fn wait_on_canvas(
        &self,
        surface: Option<&wayland_client::backend::ObjectId>,
        sync_file: OwnedFd,
    ) {
        let canvases: Vec<_> = self
            .canvases
            .borrow()
            .iter()
            .filter_map(Weak::upgrade)
            .collect();
        if let Some(id) = surface {
            if let Some(canvas) = canvases.iter().find(|c| c.surface.id() == *id) {
                canvas.pending_waits.borrow_mut().push(sync_file);
            }
        } else if canvases.len() == 1 {
            canvases[0].pending_waits.borrow_mut().push(sync_file);
        }
    }

    pub(crate) fn create_image_slot(&self, id: u32) {
        self.resources.borrow_mut().create_image_slot(id);
    }

    pub(crate) fn import_dmabuf_texture(&self, dmabuf: Dmabuf<'_>) -> Result<Texture, VulkanError> {
        let planes: Vec<Plane<'_>> = dmabuf
            .planes
            .iter()
            .map(|plane| Plane {
                fd: plane.fd,
                offset: plane.offset,
                stride: plane.stride,
            })
            .collect();
        let matrix = match dmabuf.encoding.matrix {
            crate::image::YuvMatrix::Bt709 => Matrix::Bt709,
            crate::image::YuvMatrix::Bt601 => Matrix::Bt601,
            crate::image::YuvMatrix::Bt2020 => Matrix::Bt2020,
        };
        let encoding = Encoding {
            matrix,
            full_range: dmabuf.encoding.full_range,
        };
        self.renderer.borrow_mut().import_dmabuf(
            &meridian_vulkan::Dmabuf {
                width: dmabuf.width,
                height: dmabuf.height,
                fourcc: dmabuf.fourcc,
                modifier: dmabuf.modifier,
                planes: &planes,
                encoding,
            },
            false,
            false,
        )
    }

    /// # Safety
    /// Whenever the returned `Texture` is used in GPU operations, `image` and
    /// `view` must be valid Vulkan handles created on this drawing context's
    /// device matching `format` and `size`, `image` must be in `layout` when
    /// sampled, and `owner` must keep both handles and their backing memory
    /// alive until all GPU work referencing the `Texture` completes.
    #[expect(
        clippy::too_many_arguments,
        reason = "external Vulkan image import takes raw handles and metadata"
    )]
    #[expect(unsafe_code, reason = "forwards caller-validated raw Vulkan handles")]
    pub(crate) unsafe fn import_external_image(
        &self,
        image: vk::Image,
        view: vk::ImageView,
        format: meridian_vulkan::Format,
        size: (u32, u32),
        layout: vk::ImageLayout,
        y_inverted: bool,
        owner: Arc<dyn std::any::Any + Send + Sync>,
    ) -> Texture {
        // SAFETY: caller upholds `Renderer::import_external_image`'s contract.
        unsafe {
            self.renderer
                .borrow()
                .import_external_image(image, view, format, size, layout, y_inverted, owner)
        }
    }

    pub(crate) fn update_slot_texture(
        &self,
        slot: u32,
        texture: Texture,
        held: Option<scene::Held>,
        damage: Vec<Rectangle<i32, Buffer>>,
    ) {
        self.resources
            .borrow_mut()
            .update_slot_texture(slot, texture, held, damage);
    }

    pub(crate) fn upload_slot_pixels(
        &self,
        slot: u32,
        (width, height): (u32, u32),
        stride: u32,
        pixels: &[u8],
        damage: &[crate::image::DamageRect],
    ) -> Result<(), VulkanError> {
        let existing = self
            .resources
            .borrow()
            .image(meridian_canvas::ImageId(slot))
            .filter(|img| img.texture.size() == (width, height) && !img.texture.is_shared())
            .map(|img| img.texture.clone());
        if let Some(texture) = existing
            && !damage.is_empty()
        {
            let regions = clip_damage_regions(damage, (width, height));
            if regions.is_empty() {
                return Ok(());
            }
            self.renderer
                .borrow_mut()
                .upload(&texture, pixels, stride as usize, &regions)?;
            let buf_damage = regions
                .iter()
                .filter_map(|r| {
                    let x = i32::try_from(r.x).ok()?;
                    let y = i32::try_from(r.y).ok()?;
                    let w = i32::try_from(r.width).ok()?;
                    let h = i32::try_from(r.height).ok()?;
                    Some(Rectangle::<i32, Buffer>::new((x, y).into(), (w, h).into()))
                })
                .collect();
            self.resources
                .borrow_mut()
                .update_slot_texture(slot, texture, None, buf_damage);
            return Ok(());
        }
        let texture = self.renderer.borrow_mut().import_memory(
            pixels,
            DrmFourcc::Argb8888 as u32,
            (width, height),
            stride as usize,
            false,
        )?;
        self.resources
            .borrow_mut()
            .update_slot_texture(slot, texture, None, Vec::new());
        Ok(())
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
            pending_waits: RefCell::default(),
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
        renderer.simple_corners = look.simple_corners;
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

enum Memory {
    Shm(File),
    Shared(Texture),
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
    pending_waits: RefCell<Vec<OwnedFd>>,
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

    pub(crate) fn corner_scale(&self) -> f32 {
        self.drawing.look.borrow().corner_scale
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
                .filter_map(outputs::output_scale)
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
            for wait in self.pending_waits.borrow_mut().drain(..) {
                frame.wait(wait);
            }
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
        let corner_scale = drawing.look.borrow().corner_scale;
        let frame = self.frame.get().map(|frame| Frame {
            radius: frame.radius * corner_scale,
            ..frame
        });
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
            display: false,
        };
        let mut elements = {
            let resources = drawing.resources.borrow();
            canvas::elements(model, &resources, renderer, spot, painting)
        };
        let window = shape.map_or(Rectangle::from_size(size), |(rect, _)| rect.to_i32_round());
        self.frost(&mut elements, &model.glass, renderer, window, spot.scale.x);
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
    let outer_radius = if frame.radius > 0.0 {
        frame.radius + 1.0
    } else {
        0.0
    };
    let outline = NodeData::Rectangle(Filled {
        rect: Rect {
            x: room - 1.0,
            y: room - 1.0,
            width: rect.width + 2.0,
            height: rect.height + 2.0,
        },
        radii: [outer_radius; 4],
        color: [0.0; 4],
        bottom: None,
        border: Some(Border {
            width: 1.0,
            color: [0.0, 0.0, 0.0, shadow.outline],
        }),
    });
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
            node: outline,
        },
        Edit::Children {
            group: id(1),
            children: vec![id(2), id(3), id(4)],
        },
        Edit::Root(Some(id(1))),
    ]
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_outline_follows_continuous_and_simple_corners() {
        let mut renderer = gpu::open(None, false).expect("a GPU");
        let edits = framed(
            Frame {
                room: 40,
                radius: 30.0,
                active: true,
            },
            (200, 200),
        );
        // Only the one-pixel outline around the frame, without the blurred
        // layers under it.
        let mut bytes = Vec::new();
        for edit in edits {
            let edit = match edit {
                Edit::Children { group, .. } => Edit::Children {
                    group,
                    children: vec![NodeId(NonZeroU32::new(4).expect("outline id"))],
                },
                other => other,
            };
            edit.write_within_limits(&mut bytes);
        }
        let mut model = Model::default();
        let now = Instant::now();
        model.apply(&bytes, now, Pace::default());
        let resources = Resources::default();
        let glyphs = Glyphs::default();
        let icons = Icons::default();
        let raster = RefCell::default();
        let size = Size::from((200, 200));
        let draw_outline = |renderer: &mut Renderer, model: &mut Model, simple: bool| {
            renderer.simple_corners = simple;
            let painting = Painting {
                now,
                target: &Target::SDR,
                area: Some(Rectangle::from_size(size)),
                glyphs: &glyphs,
                icons: &icons,
                raster: &raster,
                shape: None,
                stretch: Scale::from(1.0),
                display: false,
            };
            let spot = Spot {
                origin: Point::default(),
                scale: Scale::from(1.0),
                alpha: 1.0,
            };
            let elements = canvas::elements(model, &resources, renderer, spot, painting);
            let target =
                gpu::texture_of(renderer, "outline", DrmFourcc::Argb8888, (200, 200)).expect("tex");
            scene::draw_into(renderer, &target, elements, size, Transform::Normal, CLEAR)
                .expect("drawn");
            renderer
                .read(
                    &target,
                    Region {
                        x: 0,
                        y: 0,
                        width: 200,
                        height: 200,
                    },
                )
                .expect("read")
                .stored()
                .expect("stored")
                .to_vec()
        };
        let continuous = draw_outline(&mut renderer, &mut model, false);
        let simple = draw_outline(&mut renderer, &mut model, true);
        let alpha = |pixels: &[u8], x: usize, y: usize| pixels[(y * 200 + x) * 4 + 3];
        // Along the straight middle of the top edge (y = 39), both draw the
        // full outline; 26 pixels in from x = 40 (x = 66), the continuous
        // curve bends well below a circular arc of 31.
        assert_eq!(alpha(&continuous, 100, 39), alpha(&simple, 100, 39));
        assert!(
            alpha(&continuous, 66, 39) * 2 <= alpha(&simple, 66, 39),
            "continuous {}, simple {}",
            alpha(&continuous, 66, 39),
            alpha(&simple, 66, 39)
        );
    }

    fn run_compositor_stub(mut stream: std::os::unix::net::UnixStream) {
        use std::io::{Read, Write};

        let mut header = [0_u8; 8];
        let mut payload = Vec::new();
        while stream.read_exact(&mut header).is_ok() {
            let object = u32::from_ne_bytes([header[0], header[1], header[2], header[3]]);
            let word = u32::from_ne_bytes([header[4], header[5], header[6], header[7]]);
            let size = (word >> 16) as usize;
            let opcode = word & 0xFFFF;
            if size < 8 {
                break;
            }
            payload.resize(size - 8, 0);
            if stream.read_exact(&mut payload).is_err() {
                break;
            }
            if object == 1 && opcode == 1 && payload.len() >= 4 {
                let reg = u32::from_ne_bytes([payload[0], payload[1], payload[2], payload[3]]);
                let iface = "wl_compositor";
                let str_len = iface.len() + 1;
                let padded = (str_len + 3) & !3;
                let msg_size = u32::try_from(8 + 4 + 4 + padded + 4).expect("global size");
                let mut msg = Vec::with_capacity(msg_size as usize);
                msg.extend_from_slice(&reg.to_ne_bytes());
                msg.extend_from_slice(&(msg_size << 16).to_ne_bytes());
                msg.extend_from_slice(&1_u32.to_ne_bytes());
                msg.extend_from_slice(&u32::try_from(str_len).expect("str len").to_ne_bytes());
                msg.extend_from_slice(iface.as_bytes());
                msg.resize(msg.len() + (padded - iface.len()), 0);
                msg.extend_from_slice(&4_u32.to_ne_bytes());
                let _ = stream.write_all(&msg);
            } else if object == 1 && opcode == 0 && payload.len() >= 4 {
                let cb = u32::from_ne_bytes([payload[0], payload[1], payload[2], payload[3]]);
                let mut reply = Vec::with_capacity(24);
                reply.extend_from_slice(&cb.to_ne_bytes());
                reply.extend_from_slice(&(12_u32 << 16).to_ne_bytes());
                reply.extend_from_slice(&0_u32.to_ne_bytes());
                reply.extend_from_slice(&1_u32.to_ne_bytes());
                reply.extend_from_slice(&((12_u32 << 16) | 1).to_ne_bytes());
                reply.extend_from_slice(&cb.to_ne_bytes());
                let _ = stream.write_all(&reply);
            }
        }
    }

    struct JoinOnDrop(Option<std::thread::JoinHandle<()>>);

    impl Drop for JoinOnDrop {
        fn drop(&mut self) {
            if let Some(handle) = self.0.take() {
                let _ = handle.join();
            }
        }
    }

    struct DrawingHarness {
        drawing: OwnDrawing,
        _queue: wayland_client::EventQueue<Heard>,
        _connection: Connection,
        _server: JoinOnDrop,
    }

    impl DrawingHarness {
        fn new() -> Self {
            let (client, server_sock) =
                std::os::unix::net::UnixStream::pair().expect("socket pair");
            let server = std::thread::spawn(move || run_compositor_stub(server_sock));
            let connection = Connection::from_socket(client).expect("wayland connection");
            let (globals, queue) =
                wayland_client::globals::registry_queue_init::<Heard>(&connection)
                    .expect("registry init");
            let handle = queue.handle();
            let compositor: WlCompositor = globals
                .bind(&handle, 4..=4, ())
                .expect("wl_compositor global");
            let bound = Bound {
                compositor,
                shm: None,
                dmabuf: None,
                fractional: None,
                viewporter: None,
                effects: None,
                syncobj: None,
                presentation: None,
            };
            let drawing = OwnDrawing::open(None, bound, &[], handle).expect("own drawing");
            Self {
                drawing,
                _queue: queue,
                _connection: connection,
                _server: JoinOnDrop(Some(server)),
            }
        }

        fn read_slot(&self, slot: u32, (width, height): (u32, u32)) -> Vec<u8> {
            let texture = self
                .drawing
                .resources
                .borrow()
                .image(meridian_canvas::ImageId(slot))
                .expect("slot image")
                .texture
                .clone();
            self.drawing
                .renderer
                .borrow_mut()
                .read(
                    &texture,
                    Region {
                        x: 0,
                        y: 0,
                        width,
                        height,
                    },
                )
                .expect("read slot")
                .stored()
                .expect("stored pixels")
                .to_vec()
        }
    }

    fn fill_strided(
        (width, height): (u32, u32),
        stride: u32,
        pixel: impl Fn(u32, u32) -> [u8; 4],
    ) -> Vec<u8> {
        let mut buf = vec![0xEE_u8; (stride * height) as usize];
        for y in 0..height {
            for x in 0..width {
                let offset = (y * stride + x * 4) as usize;
                buf[offset..offset + 4].copy_from_slice(&pixel(x, y));
            }
        }
        buf
    }

    fn pixel_at(pixels: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
        let offset = ((y * width + x) * 4) as usize;
        [
            pixels[offset],
            pixels[offset + 1],
            pixels[offset + 2],
            pixels[offset + 3],
        ]
    }

    #[test]
    fn upload_slot_pixels_clips_negative_overflowing_and_out_of_bounds_damage() {
        use crate::image::DamageRect;

        let rect = |x, y, width, height| DamageRect {
            x,
            y,
            width,
            height,
        };
        let harness = DrawingHarness::new();
        let size = (16, 16);
        let stride = 80;
        let sentinel = [0x10_u8, 0x20, 0x30, 0xFF];
        let base = fill_strided(size, stride, |_, _| sentinel);
        let patterned = fill_strided(size, stride, |x, y| [x as u8, y as u8, 0xCC, 0xFF]);
        let red = fill_strided(size, stride, |_, _| [0x00, 0x00, 0xFF, 0xFF]);

        harness.drawing.create_image_slot(1);
        harness
            .drawing
            .upload_slot_pixels(1, size, stride, &base, &[])
            .expect("initial full upload");

        // Negative origin (-4, -2, 10, 8) clips to (0..6, 0..6).
        harness
            .drawing
            .upload_slot_pixels(1, size, stride, &patterned, &[rect(-4, -2, 10, 8)])
            .expect("negative origin upload");
        let after_neg = harness.read_slot(1, size);
        assert_eq!(pixel_at(&after_neg, 16, 0, 0), [0, 0, 0xCC, 0xFF]);
        assert_eq!(pixel_at(&after_neg, 16, 5, 5), [5, 5, 0xCC, 0xFF]);
        assert_eq!(
            pixel_at(&after_neg, 16, 6, 0),
            sentinel,
            "negative origin must not shift upload rightward past x=6"
        );
        assert_eq!(
            pixel_at(&after_neg, 16, 0, 6),
            sentinel,
            "negative origin must not shift upload downward past y=6"
        );

        // Fully out-of-bounds rects (negative, past extent, and i32 overflow) must skip upload.
        let oob = [
            rect(-10, -10, 4, 4),
            rect(20, 20, 4, 4),
            rect(i32::MAX - 2, 0, 10, 10),
        ];
        harness
            .drawing
            .upload_slot_pixels(1, size, stride, &red, &oob)
            .expect("out-of-bounds damage upload");
        let after_oob = harness.read_slot(1, size);
        assert_eq!(
            pixel_at(&after_oob, 16, 0, 0),
            [0, 0, 0xCC, 0xFF],
            "fully out-of-bounds damage must not overwrite (0, 0)"
        );
        assert_eq!(pixel_at(&after_oob, 16, 15, 15), sentinel);

        // Overflowing extent (12, 14, 10, 10) clips to (12..16, 14..16).
        harness
            .drawing
            .upload_slot_pixels(1, size, stride, &patterned, &[rect(12, 14, 10, 10)])
            .expect("overflowing extent upload");
        let after_edge = harness.read_slot(1, size);
        assert_eq!(pixel_at(&after_edge, 16, 12, 14), [12, 14, 0xCC, 0xFF]);
        assert_eq!(pixel_at(&after_edge, 16, 15, 15), [15, 15, 0xCC, 0xFF]);
        assert_eq!(pixel_at(&after_edge, 16, 11, 14), sentinel);
        assert_eq!(pixel_at(&after_edge, 16, 12, 13), sentinel);
    }
}
