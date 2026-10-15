//! The GPU every output is drawn with, and what it draws besides them:
//! pictures of windows and the pixels of client buffers.

use std::{
    fs::OpenOptions,
    os::fd::OwnedFd,
    sync::{Arc, Mutex, PoisonError},
    time::Instant,
};

use anyhow::{Context, anyhow};
use smithay::{
    backend::{
        allocator::{
            Allocator, Fourcc, Modifier,
            dmabuf::{AsDmabuf, Dmabuf},
            format::FormatSet,
            gbm::{GbmAllocator, GbmBufferFlags, GbmDevice},
        },
        drm::{DrmDeviceFd, DrmNode},
        egl::{EGLContext, EGLDevice, EGLDisplay, context::ContextPriority},
        renderer::{
            Bind, Color32F, ExportMem, ImportDma, ImportMemWl, Offscreen, RendererSuper, Texture,
            TextureMapping, buffer_dimensions,
            damage::OutputDamageTracker,
            element::{
                Element, Kind, RenderElement,
                surface::{WaylandSurfaceRenderElement, render_elements_from_surface_tree},
            },
            gles::GlesRenderer,
            sync::SyncPoint,
        },
    },
    output::Output,
    reexports::{
        wayland_protocols::wp::linux_dmabuf::zv1::server::zwp_linux_dmabuf_feedback_v1::TrancheFlags,
        wayland_server::protocol::{wl_buffer::WlBuffer, wl_surface::WlSurface},
    },
    utils::{DeviceFd, Logical, Physical, Point, Rectangle, Scale, Size, Transform},
    wayland::dmabuf::{DmabufFeedback, DmabufFeedbackBuilder, get_dmabuf},
};

use crate::{
    capture::write_into,
    config::RendererKind,
    control::Image,
    picking::{Pick, pixel_under},
    render::{
        self, Assets, OutputElement,
        glass::{self, Panes, Pictured},
        loupe,
        snapshot::{self, Snapshot},
        target::Target,
    },
    renderer::{GpuRenderer, GpuTexture, vulkan::VulkanRenderer},
    shell::output_area,
    state::Shell,
    window::{Window, WindowId},
    workspaces::WorkspaceId,
};

pub struct Gpu {
    pub renderer: GpuRenderer,
    node: DrmNode,
    allocator: Option<GbmAllocator<DrmDeviceFd>>,
    pub assets: Assets,
}

/// A picture of an output waiting for its next frame.
pub struct Capture {
    /// Whether the cursor is drawn into it.
    pub cursor: bool,
    /// Read back for Meridian's own use, as the display shows it, with
    /// nothing black that captures for clients show black.
    pub as_shown: bool,
    pub into: CaptureInto,
}

pub enum CaptureInto {
    /// This region of the output, in its pixels, read back into memory and
    /// handed to `done`, or why there is none.
    Memory {
        region: Rectangle<i32, Physical>,
        done: Box<dyn FnOnce(Result<Image, &'static str>)>,
    },
    /// The whole output, drawn into a client's buffer.
    Buffer(BufferCopy),
}

impl Capture {
    /// Tells whoever waits for the picture why there is none.
    pub fn fail(self, why: &'static str) {
        match self.into {
            CaptureInto::Memory { done, .. } => done(Err(why)),
            CaptureInto::Buffer(copy) => (copy.done)(Err(why)),
        }
    }
}

/// A client's buffer drawn into on the GPU, and what the client was handed
/// before, to tell what changed since.
pub struct BufferCopy {
    pub buffer: WlBuffer,
    pub seen: Arc<Mutex<OutputDamageTracker>>,
    pub done: CopyDone,
}

/// Hears what was drawn, or nothing when nothing changed and the buffer was
/// left alone.
pub type CopyDone = Box<dyn FnOnce(Result<Option<Drawn>, &'static str>)>;

/// What changed since the last copy, in the tracker's physical pixels,
/// when the GPU is done drawing it, and when what it shows is shown.
pub struct Drawn {
    pub damage: Vec<Rectangle<i32, Physical>>,
    pub sync: SyncPoint,
    pub shown: Instant,
}

impl Gpu {
    /// Draws with a GLES renderer on `display`, whose GPU has `node`, ahead
    /// of what apps have queued there where the driver lets the display's
    /// owner: at once while the session is in front, else as it comes to the
    /// front.
    #[expect(
        unsafe_code,
        reason = "EGL contexts are made through Smithay's unsafe constructors"
    )]
    pub fn gles(display: &EGLDisplay, node: DrmNode) -> anyhow::Result<Self> {
        let context = EGLContext::new_with_priority(display, ContextPriority::High)
            .context("creating an EGL context")?;
        // SAFETY: the context was made for this renderer alone, which is only
        // used from this thread.
        let renderer =
            unsafe { GlesRenderer::new(context) }.context("starting the GLES renderer")?;
        Self::with(GpuRenderer::Gles(renderer), node)
    }

    /// Draws through Vulkan on the GPU with `node`, checked by the
    /// validation layers when `MERIDIAN_VULKAN_VALIDATION` is set.
    pub fn vulkan(node: DrmNode) -> anyhow::Result<Self> {
        let validate = std::env::var_os("MERIDIAN_VULKAN_VALIDATION").is_some();
        let device = meridian_vulkan::Device::open(node.dev_id(), validate)
            .context("opening the GPU through Vulkan")?;
        let renderer = VulkanRenderer::new(&device).context("starting the Vulkan renderer")?;
        Self::with(GpuRenderer::Vulkan(renderer), node)
    }

    fn with(mut renderer: GpuRenderer, node: DrmNode) -> anyhow::Result<Self> {
        let allocator = allocator_on(node)
            .inspect_err(|error| tracing::warn!("cannot allocate buffers for clients: {error:#}"))
            .ok();
        Ok(Self {
            assets: Assets::new(&mut renderer)?,
            renderer,
            node,
            allocator,
        })
    }

    /// Made by `vulkan` or by `gles`, as `renderer` asks.
    pub fn chosen(
        renderer: RendererKind,
        vulkan: impl FnOnce() -> anyhow::Result<Self>,
        gles: impl FnOnce() -> anyhow::Result<Self>,
    ) -> anyhow::Result<Self> {
        match renderer {
            RendererKind::Vulkan => vulkan(),
            RendererKind::Gles => gles(),
            RendererKind::VulkanOrGles => vulkan().or_else(|error| {
                tracing::warn!("drawing with GLES, as Vulkan does not start: {error:#}");
                gles()
            }),
        }
    }

    /// Draws with `renderer` on the first GPU that has a render node.
    pub fn any(renderer: RendererKind) -> anyhow::Result<Self> {
        Self::chosen(
            renderer,
            || {
                let node = first_render_node()?;
                tracing::info!(node = ?node.dev_path(), "drawing on the GPU through Vulkan");
                Self::vulkan(node)
            },
            Self::any_gles,
        )
    }

    #[expect(
        unsafe_code,
        reason = "EGL displays are made through Smithay's unsafe constructors"
    )]
    fn any_gles() -> anyhow::Result<Self> {
        let (device, node) = EGLDevice::enumerate()
            .context("listing EGL devices")?
            .find_map(|device| {
                let node = device.try_get_render_node().ok().flatten()?;
                Some((device, node))
            })
            .ok_or_else(|| anyhow!("no GPU with a render node"))?;
        tracing::info!(node = ?device.render_device_path().ok(), "drawing on the GPU");
        // SAFETY: the display is only used from this thread, with its context.
        let display = unsafe { EGLDisplay::new(device) }.context("opening the EGL display")?;
        Self::gles(&display, node)
    }

    pub fn node(&self) -> DrmNode {
        self.node
    }

    /// The formats clients can hand buffers over in, and the GPU to
    /// allocate them on.
    pub fn dmabuf_feedback(&self) -> Option<DmabufFeedback> {
        DmabufFeedbackBuilder::new(self.node.dev_id(), self.renderer.dmabuf_formats())
            .build()
            .inspect_err(|error| tracing::warn!("no dmabuf feedback: {error}"))
            .ok()
    }

    /// As `dmabuf_feedback`, the formats a display's plane shows as they
    /// are put first, on the device `display` driving it.
    pub fn scanout_feedback(
        &self,
        display: libc::dev_t,
        plane: &FormatSet,
    ) -> Option<DmabufFeedback> {
        let formats = self.renderer.dmabuf_formats();
        let scanout: Vec<_> = plane.intersection(&formats).copied().collect();
        DmabufFeedbackBuilder::new(self.node.dev_id(), formats.iter().copied())
            .add_preference_tranche(display, TrancheFlags::Scanout, scanout, 3..=6)
            .build()
            .inspect_err(|error| tracing::warn!("no scanout feedback: {error}"))
            .ok()
    }

    pub fn dmabuf_formats(&self) -> FormatSet {
        self.renderer.dmabuf_formats()
    }

    /// The formats the GPU draws into.
    pub fn render_formats(&self) -> FormatSet {
        self.renderer.dmabuf_render_formats()
    }

    /// Whether a client's buffer can be drawn.
    pub fn import_dmabuf(&mut self, dmabuf: &Dmabuf) -> bool {
        self.renderer.import_dmabuf(dmabuf, None).is_ok()
    }

    /// A window drawn as it is, at the largest scale it can be shown at.
    pub fn snapshot(&mut self, shell: &mut Shell, id: WindowId) -> Option<Snapshot> {
        let blocked = shell.modal_child(id).is_some();
        let scale = shell
            .outputs
            .iter()
            .map(|output| output.current_scale().fractional_scale())
            .fold(1.0, f64::max);
        let window = shell.windows.iter_mut().find(|window| window.id == id)?;
        Snapshot::take(
            &mut self.renderer,
            &self.assets,
            &shell.desktop.look,
            window,
            blocked,
            scale,
        )
        .inspect_err(|error| tracing::warn!("could not take a snapshot of a window: {error}"))
        .ok()
    }

    /// A picture of a surface and what is on it, the surface at `origin` in
    /// the layout.
    pub fn surface_snapshot(
        &mut self,
        shell: &Shell,
        surface: &WlSurface,
        origin: Point<i32, Logical>,
    ) -> Option<Snapshot> {
        let scale = shell
            .outputs
            .iter()
            .map(|output| output.current_scale().fractional_scale())
            .fold(1.0, f64::max);
        Snapshot::of_surface(&mut self.renderer, surface, origin, scale)
            .inspect_err(|error| tracing::warn!("could not take a snapshot of a surface: {error}"))
            .ok()
    }

    /// A picture of a window as it is, titlebar and all, this size.
    pub fn picture(
        &mut self,
        shell: &mut Shell,
        id: WindowId,
        size: Size<i32, Logical>,
    ) -> Option<Image> {
        let mut texture: GpuTexture = self
            .renderer
            .create_buffer(Fourcc::Abgr8888, (size.w, size.h).into())
            .ok()?;
        self.draw_picture(shell, id, size, &mut texture)?;
        let target = self.renderer.bind(&mut texture).ok()?;
        read(
            &mut self.renderer,
            &target,
            Rectangle::from_size((size.w, size.h).into()),
        )
    }

    /// A buffer `size` large for pictures of windows a client shows: one
    /// plane of argb8888, in rows as they come, which any GPU can read.
    pub fn picture_buffer(&mut self, size: Size<i32, Logical>) -> Option<Dmabuf> {
        let width = u32::try_from(size.w).ok()?;
        let height = u32::try_from(size.h).ok()?;
        self.allocator
            .as_mut()?
            .create_buffer(width, height, Fourcc::Argb8888, &[Modifier::Linear])
            .map_err(anyhow::Error::from)
            .and_then(|buffer| Ok(buffer.export()?))
            .inspect_err(|error| tracing::warn!("no buffer for a picture of a window: {error}"))
            .ok()
    }

    /// Draws a window as it is, titlebar and all, `size` large into
    /// `target`. The GPU may still be drawing when this returns; a client
    /// reading the buffer waits for it.
    pub fn draw_picture<T>(
        &mut self,
        shell: &mut Shell,
        id: WindowId,
        size: Size<i32, Logical>,
        target: &mut T,
    ) -> Option<()>
    where
        GpuRenderer: Bind<T>,
    {
        let blocked = shell.modal_child(id).is_some();
        let window = shell.windows.iter_mut().find(|window| window.id == id)?;
        snapshot::picture(
            &mut self.renderer,
            &self.assets,
            &shell.desktop.look,
            window,
            blocked,
            size,
            target,
        )
        .inspect_err(|error| tracing::warn!("could not draw a picture of a window: {error}"))
        .ok()
    }

    /// Draws a window as it is, titlebar and all, into `texture`, made
    /// anew when it is not `size` large. Whether it was drawn.
    pub fn draw_picture_texture(
        &mut self,
        shell: &mut Shell,
        id: WindowId,
        size: Size<i32, Logical>,
        texture: &mut Option<GpuTexture>,
    ) -> bool {
        if texture
            .as_ref()
            .is_none_or(|texture| texture.size() != (size.w, size.h).into())
        {
            *texture = self
                .renderer
                .create_buffer(Fourcc::Abgr8888, (size.w, size.h).into())
                .inspect_err(|error| {
                    tracing::warn!("no texture for a picture of a window: {error}");
                })
                .ok();
        }
        texture
            .as_mut()
            .is_some_and(|texture| self.draw_picture(shell, id, size, texture).is_some())
    }

    /// Draws a workspace as an output shows it, its windows at rest, into
    /// `texture`, made anew when it is not `size` large. Whether it was
    /// drawn.
    pub fn draw_workspace_texture(
        &mut self,
        shell: &mut Shell,
        output: &Output,
        workspace: WorkspaceId,
        hidden: &[WindowId],
        size: Size<i32, Physical>,
        texture: &mut Option<GpuTexture>,
    ) -> bool {
        if texture
            .as_ref()
            .is_none_or(|texture| texture.size() != (size.w, size.h).into())
        {
            *texture = self
                .renderer
                .create_buffer(Fourcc::Abgr8888, (size.w, size.h).into())
                .inspect_err(|error| tracing::warn!("no texture for a workspace: {error}"))
                .ok();
        }
        let Some(texture) = texture.as_mut() else {
            return false;
        };
        snapshot::workspace(
            &mut self.renderer,
            &self.assets,
            shell,
            output,
            workspace,
            hidden,
            size,
            texture,
        )
        .inspect_err(|error| tracing::warn!("could not draw a workspace: {error}"))
        .is_ok()
    }

    /// A window drawn alone, with its shadow, on nothing: its pixels, not
    /// premultiplied.
    pub fn window_image(
        &mut self,
        shell: &mut Shell,
        id: WindowId,
    ) -> Option<(Image, Rectangle<i32, Physical>)> {
        let scale = shell
            .outputs
            .iter()
            .map(|output| output.current_scale().fractional_scale())
            .fold(1.0, f64::max);
        let window = shell.windows.iter_mut().find(|window| window.id == id)?;
        let snapshot = Snapshot::take(
            &mut self.renderer,
            &self.assets,
            &shell.desktop.look,
            window,
            false,
            scale,
        )
        .inspect_err(|error| tracing::warn!("could not picture a window: {error}"))
        .ok()?;
        let frame = Rectangle::new(
            Point::<i32, Logical>::from((0, 0)) - snapshot.area().loc,
            window.frame().size,
        )
        .to_f64()
        .to_physical(scale)
        .to_i32_round();
        let mut texture = snapshot.texture().clone();
        let size = texture.size();
        let target = self.renderer.bind(&mut texture).ok()?;
        let mut image = read(
            &mut self.renderer,
            &target,
            Rectangle::from_size((size.w, size.h).into()),
        )?;
        for pixel in image.pixels.chunks_exact_mut(4) {
            let alpha = u16::from(pixel[3]);
            for channel in &mut pixel[..3] {
                if let Some(straight) = (u16::from(*channel) * 255).checked_div(alpha) {
                    *channel = u8::try_from(straight).unwrap_or(u8::MAX);
                }
            }
        }
        Some((image, frame))
    }

    /// The pixels of a client's shared memory buffer.
    pub fn buffer_image(&mut self, buffer: &WlBuffer) -> Option<Image> {
        let mut texture = self
            .renderer
            .import_shm_buffer(buffer, None, &[])
            .inspect_err(|error| tracing::debug!("an unreadable buffer: {error}"))
            .ok()?;
        let size = texture.size();
        let target = self.renderer.bind(&mut texture).ok()?;
        read(
            &mut self.renderer,
            &target,
            Rectangle::from_size((size.w, size.h).into()),
        )
    }

    /// What a window's client drew, without what Meridian draws around it,
    /// minimized or covered as it may be.
    pub fn window_elements(
        &mut self,
        window: &Window,
    ) -> Vec<WaylandSurfaceRenderElement<GpuRenderer>> {
        let geometry = window.surface.geometry();
        render_elements_from_surface_tree(
            &mut self.renderer,
            window.wl_surface(),
            Point::from((-geometry.loc.x, -geometry.loc.y)),
            1.0,
            1.0,
            Kind::Unspecified,
        )
    }

    /// Draws `elements` over `clear` into a client's buffer, when anything
    /// changed since `seen` last saw them: a GPU buffer is drawn into
    /// directly, shared memory is drawn and read back.
    pub fn copy<E>(
        &mut self,
        buffer: &WlBuffer,
        seen: &Mutex<OutputDamageTracker>,
        elements: &[E],
        clear: Color32F,
    ) -> Result<Option<Drawn>, &'static str>
    where
        E: RenderElement<GpuRenderer>,
    {
        let mut seen = seen.lock().unwrap_or_else(PoisonError::into_inner);
        let (damage, _) = seen
            .damage_output(1, elements)
            .map_err(|_| "the capture has no size")?;
        let Some(damage) = damage.filter(|damage| !damage.is_empty()).cloned() else {
            return Ok(None);
        };
        let sync = if let Ok(dmabuf) = get_dmabuf(buffer) {
            let mut dmabuf = dmabuf.clone();
            let mut target = self
                .renderer
                .bind(&mut dmabuf)
                .map_err(|_| "the buffer cannot be drawn into")?;
            seen.render_output(&mut self.renderer, &mut target, 0, elements, clear)
                .map_err(|_| "the frame could not be drawn")?
                .sync
        } else {
            let size = buffer_dimensions(buffer)
                .ok_or("the buffer is neither shared memory nor a GPU buffer")?;
            let mut texture: GpuTexture = self
                .renderer
                .create_buffer(Fourcc::Abgr8888, size)
                .map_err(|_| "no memory to draw the frame in")?;
            let mut target = self
                .renderer
                .bind(&mut texture)
                .map_err(|_| "no memory to draw the frame in")?;
            seen.render_output(&mut self.renderer, &mut target, 0, elements, clear)
                .map_err(|_| "the frame could not be drawn")?;
            let image = read(
                &mut self.renderer,
                &target,
                Rectangle::from_size((size.w, size.h).into()),
            )
            .ok_or("the frame could not be read back")?;
            if !write_into(buffer, &image) {
                return Err("the buffer is too small for the frame");
            }
            SyncPoint::signaled()
        };
        Ok(Some(Drawn {
            damage,
            sync,
            shown: Instant::now(),
        }))
    }

    /// What an output shows at `now` drawn in `target`, glass panes
    /// frosted, the cursor only when asked for.
    pub fn output_elements(
        &mut self,
        output: &Output,
        target: &Target,
        shell: &mut Shell,
        now: Instant,
        cursor: bool,
        panes: &mut Panes,
    ) -> Vec<OutputElement> {
        self.elements_of(output, target, shell, now, cursor, None, panes)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "the output, what it shows and what it is drawn in"
    )]
    fn elements_of(
        &mut self,
        output: &Output,
        target: &Target,
        shell: &mut Shell,
        now: Instant,
        cursor: bool,
        blackout: Option<&[WindowId]>,
        panes: &mut Panes,
    ) -> Vec<OutputElement> {
        let (mut elements, wallpaper) = render::output_elements(
            &mut self.renderer,
            &self.assets,
            output,
            target,
            shell,
            now,
            cursor,
            blackout,
        );
        let drawn_panels = glass::panels(shell, output);
        let pictured: Vec<Pictured<'_>> = shell
            .leaving
            .iter()
            .filter_map(|leaving| {
                let (glass, surface) = leaving.glass.as_ref()?;
                Some(Pictured {
                    id: leaving.snapshot.id(),
                    glass,
                    surface: *surface,
                    size: leaving.snapshot.pose().frame.size,
                })
            })
            .chain(drawn_panels.iter().map(|panel| Pictured {
                id: panel.id,
                glass: &panel.glass,
                surface: Point::default(),
                size: panel.size,
            }))
            .collect();
        glass::frost(
            &mut self.renderer,
            &self.assets.glass,
            output,
            &shell.glazed,
            &pictured,
            wallpaper,
            target
                .color(Color32F::from(shell.desktop.look.wallpaper.primary).components())
                .into(),
            (shell.desktop.glass_clarity, target.white()),
            panes,
            &mut elements,
        );
        if matches!(shell.pick, Some((Pick::Color, _)))
            && output_area(output).to_f64().contains(shell.pointer)
            && let Some(size) = output.current_mode().map(|mode| mode.size)
            && let Some(loupe) = loupe::element(
                &mut self.renderer,
                &self.assets.loupe,
                &elements,
                pixel_under(output, shell.pointer),
                size,
                Scale::from(output.current_scale().fractional_scale()),
            )
        {
            // Under the cursor, over all else.
            let under_cursor = elements
                .iter()
                .take_while(|element| element.kind() == Kind::Cursor)
                .count();
            elements.insert(under_cursor, OutputElement::Loupe(loupe));
        }
        if let Some(view) = shell.text_loupe_view(output, now)
            && let Some(loupe) = loupe::text_elements(
                &mut self.renderer,
                &self.assets,
                &elements,
                view,
                &shell.text_loupe.card,
                (
                    output_area(output).loc,
                    Scale::from(output.current_scale().fractional_scale()),
                ),
                (&shell.desktop.look, shell.desktop.glass),
            )
        {
            // Under the cursor, over all else.
            let under_cursor = elements
                .iter()
                .take_while(|element| element.kind() == Kind::Cursor)
                .count();
            elements.splice(under_cursor..under_cursor, loupe);
        }
        elements
    }

    /// An output as `elements` draw it, from scratch, into a texture of its
    /// logical size at its scale, not turned as the output is: to be drawn
    /// over it as an element.
    pub fn output_texture(
        &mut self,
        output: &Output,
        clear: Color32F,
        elements: &[OutputElement],
    ) -> Option<GpuTexture> {
        let scale = output.current_scale().fractional_scale();
        let size = crate::shell::output_area(output)
            .size
            .to_f64()
            .to_physical(scale)
            .to_i32_round();
        let mut texture: GpuTexture = self
            .renderer
            .create_buffer(Fourcc::Abgr8888, (size.w, size.h).into())
            .inspect_err(|error| tracing::warn!("no texture for a picture of an output: {error}"))
            .ok()?;
        let mut target = self.renderer.bind(&mut texture).ok()?;
        OutputDamageTracker::new(size, scale, Transform::Normal)
            .render_output(&mut self.renderer, &mut target, 0, elements, clear)
            .inspect_err(|error| tracing::warn!("could not picture an output: {error}"))
            .ok()?;
        drop(target);
        Some(texture)
    }

    /// An output as `elements` draw it, from scratch, into memory, and the
    /// `region` of it read back.
    pub fn output_image(
        &mut self,
        output: &Output,
        clear: Color32F,
        elements: &[OutputElement],
        region: Rectangle<i32, Physical>,
    ) -> Option<Image> {
        let size = output.current_mode()?.size;
        let mut texture: GpuTexture = self
            .renderer
            .create_buffer(Fourcc::Abgr8888, (size.w, size.h).into())
            .ok()?;
        let mut target = self.renderer.bind(&mut texture).ok()?;
        OutputDamageTracker::from_output(output)
            .render_output(&mut self.renderer, &mut target, 0, elements, clear)
            .ok()?;
        read(&mut self.renderer, &target, region)
    }

    /// Hands each picture of `output` waiting for a frame what `elements`
    /// show, or, left without the cursor while `elements` show it, what the
    /// output shows at `now` without it. Pictures are SDR: of an output
    /// drawn in another `target`, they are drawn again.
    #[expect(
        clippy::too_many_arguments,
        reason = "what a frame of the output is drawn from"
    )]
    pub fn hand_out(
        &mut self,
        captures: &mut Vec<Capture>,
        output: &Output,
        target: &Target,
        shell: &mut Shell,
        now: Instant,
        elements: &[OutputElement],
        cursor_shown: bool,
        panes: &mut Panes,
    ) {
        if captures.is_empty() {
            return;
        }
        let clear: Color32F = shell.desktop.look.wallpaper.primary.into();
        let kept_out = shell.blacks_out(output).then(|| shell.kept_out());
        let mut bare = None;
        // With the cursor and without; frosted afresh, so that no glass
        // shows a window blurred that the capture shows black.
        let mut blacked: [Option<Vec<OutputElement>>; 2] = [None, None];
        let mut in_sdr: [Option<Vec<OutputElement>>; 2] = [None, None];
        let sdr = &Target::SDR;
        for capture in captures.drain(..) {
            let shown = if let Some(kept_out) = kept_out.as_ref().filter(|_| !capture.as_shown) {
                blacked[usize::from(capture.cursor)]
                    .get_or_insert_with(|| {
                        let panes = &mut Panes::default();
                        let cursor = capture.cursor;
                        self.elements_of(output, sdr, shell, now, cursor, Some(kept_out), panes)
                    })
                    .as_slice()
            } else if target != sdr {
                in_sdr[usize::from(capture.cursor)]
                    .get_or_insert_with(|| {
                        let panes = &mut Panes::default();
                        self.output_elements(output, sdr, shell, now, capture.cursor, panes)
                    })
                    .as_slice()
            } else if capture.cursor || !cursor_shown {
                elements
            } else {
                bare.get_or_insert_with(|| {
                    self.output_elements(output, sdr, shell, now, false, panes)
                })
                .as_slice()
            };
            match capture.into {
                CaptureInto::Memory { region, done } => done(
                    self.output_image(output, clear, shown, region)
                        .ok_or("the frame could not be read back"),
                ),
                CaptureInto::Buffer(copy) => {
                    // Drawn as the output shows it at `now`.
                    let drawn = self
                        .copy(&copy.buffer, &copy.seen, shown, clear)
                        .map(|drawn| {
                            drawn.map(|drawn| Drawn {
                                shown: now,
                                ..drawn
                            })
                        });
                    (copy.done)(drawn);
                }
            }
        }
    }
}

fn allocator_on(node: DrmNode) -> anyhow::Result<GbmAllocator<DrmDeviceFd>> {
    let path = node
        .dev_path()
        .ok_or_else(|| anyhow!("the render node has no path"))?;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .with_context(|| format!("opening {}", path.display()))?;
    let device = GbmDevice::new(DrmDeviceFd::new(DeviceFd::from(OwnedFd::from(file))))
        .with_context(|| format!("allocating on {}", path.display()))?;
    Ok(GbmAllocator::new(device, GbmBufferFlags::RENDERING))
}

/// The pixels of `region` of what `framebuffer` holds, top row first.
pub fn read(
    renderer: &mut GpuRenderer,
    framebuffer: &<GpuRenderer as RendererSuper>::Framebuffer<'_>,
    region: Rectangle<i32, Physical>,
) -> Option<Image> {
    let buffer_region = Rectangle::new(
        (region.loc.x, region.loc.y).into(),
        (region.size.w, region.size.h).into(),
    );
    let mapping = renderer
        .copy_framebuffer(framebuffer, buffer_region, Fourcc::Abgr8888)
        .ok()?;
    let flipped = mapping.flipped();
    let bytes = renderer.map_texture(&mapping).ok()?;
    let width = u32::try_from(region.size.w).ok()?;
    let height = u32::try_from(region.size.h).ok()?;
    let row = width as usize * 4;
    let mut pixels = Vec::with_capacity(bytes.len());
    // Unflipped, the bottom row comes first, as GL reads it.
    let rows: Box<dyn Iterator<Item = &[u8]>> = if flipped {
        Box::new(bytes.chunks_exact(row))
    } else {
        Box::new(bytes.chunks_exact(row).rev())
    };
    for line in rows {
        pixels.extend_from_slice(line);
    }
    Some(Image {
        width,
        height,
        pixels,
    })
}

fn first_render_node() -> anyhow::Result<DrmNode> {
    let mut paths: Vec<_> = std::fs::read_dir("/dev/dri")
        .context("listing /dev/dri")?
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("renderD"))
        })
        .collect();
    paths.sort();
    paths
        .iter()
        .find_map(|path| DrmNode::from_path(path).ok())
        .ok_or_else(|| anyhow!("no GPU with a render node"))
}
