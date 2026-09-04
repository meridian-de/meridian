//! The GPU every output is drawn with, and what it draws besides them:
//! pictures of windows and the pixels of client buffers.

use std::time::Instant;

use anyhow::{Context, anyhow};
use smithay::{
    backend::{
        allocator::{Fourcc, dmabuf::Dmabuf, format::FormatSet},
        drm::DrmNode,
        egl::{EGLContext, EGLDevice, EGLDisplay},
        renderer::{
            Bind, Color32F, ExportMem, Frame, ImportDma, ImportMemWl, Offscreen, Renderer,
            RendererSuper, Texture, TextureMapping,
            damage::OutputDamageTracker,
            element::{
                Kind, RenderElement,
                surface::{WaylandSurfaceRenderElement, render_elements_from_surface_tree},
            },
            gles::{GlesRenderer, GlesTexture},
            utils::draw_render_elements,
        },
    },
    output::Output,
    reexports::wayland_server::protocol::wl_buffer::WlBuffer,
    utils::{Logical, Physical, Point, Rectangle, Size, Transform},
    wayland::dmabuf::{DmabufFeedback, DmabufFeedbackBuilder},
};

use crate::{
    control::Image,
    render::{
        self, Assets, OutputElement,
        glass::{self, Panes},
        snapshot::{self, Snapshot},
    },
    state::Shell,
    window::{Window, WindowId},
};

pub struct Gpu {
    pub renderer: GlesRenderer,
    node: DrmNode,
    pub assets: Assets,
}

/// A picture of an output waiting for its next frame, of this region in
/// output pixels, handed to `done` or why there is none.
pub struct Capture {
    pub region: Rectangle<i32, Physical>,
    /// Whether the cursor is drawn into it.
    pub cursor: bool,
    pub done: Box<dyn FnOnce(Result<Image, &'static str>)>,
}

impl Gpu {
    /// Draws with a GLES renderer on `display`, whose GPU has `node`.
    pub fn new(display: &EGLDisplay, node: DrmNode) -> anyhow::Result<Self> {
        let context = EGLContext::new(display).context("creating an EGL context")?;
        // SAFETY: the context was made for this renderer alone, which is only
        // used from this thread.
        let mut renderer =
            unsafe { GlesRenderer::new(context) }.context("starting the GLES renderer")?;
        Ok(Self {
            assets: Assets::new(&mut renderer)?,
            renderer,
            node,
        })
    }

    /// Draws with the first GPU that has a render node.
    pub fn any() -> anyhow::Result<Self> {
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
        Self::new(&display, node)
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

    pub fn dmabuf_formats(&self) -> FormatSet {
        self.renderer.dmabuf_formats()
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

    /// A picture of a window as it is, titlebar and all, this size.
    pub fn picture(
        &mut self,
        shell: &mut Shell,
        id: WindowId,
        size: Size<i32, Logical>,
    ) -> Option<Image> {
        let blocked = shell.modal_child(id).is_some();
        let window = shell.windows.iter_mut().find(|window| window.id == id)?;
        let mut texture = snapshot::picture(
            &mut self.renderer,
            &self.assets,
            &shell.desktop.look,
            window,
            blocked,
            size,
        )
        .inspect_err(|error| tracing::warn!("could not draw a picture of a window: {error}"))
        .ok()?;
        let target = self.renderer.bind(&mut texture).ok()?;
        read(
            &mut self.renderer,
            &target,
            Rectangle::from_size((size.w, size.h).into()),
        )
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
    pub fn window_image(&mut self, window: &Window) -> Option<Image> {
        let geometry = window.surface.geometry();
        let size: Size<i32, Physical> = (geometry.size.w, geometry.size.h).into();
        if size.w <= 0 || size.h <= 0 {
            return None;
        }
        let elements: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
            render_elements_from_surface_tree(
                &mut self.renderer,
                window.wl_surface(),
                Point::from((-geometry.loc.x, -geometry.loc.y)),
                1.0,
                1.0,
                Kind::Unspecified,
            );
        self.draw_and_read(size, Color32F::TRANSPARENT, &elements)
    }

    /// What an output shows at `now`, glass panes frosted, the cursor only
    /// when asked for.
    pub fn output_elements(
        &mut self,
        output: &Output,
        shell: &mut Shell,
        now: Instant,
        cursor: bool,
        panes: &mut Panes,
    ) -> Vec<OutputElement> {
        let mut elements =
            render::output_elements(&mut self.renderer, &self.assets, output, shell, now, cursor);
        glass::frost(
            &mut self.renderer,
            &self.assets.glass,
            output,
            &shell.glazed,
            shell.desktop.look.wallpaper.primary.into(),
            panes,
            &mut elements,
        );
        elements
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
        let mut texture: GlesTexture = self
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
    /// show, or, left without the cursor, what the output shows at `now`
    /// without it.
    pub fn hand_out(
        &mut self,
        captures: &mut Vec<Capture>,
        output: &Output,
        shell: &mut Shell,
        now: Instant,
        elements: &[OutputElement],
        panes: &mut Panes,
    ) {
        let clear: Color32F = shell.desktop.look.wallpaper.primary.into();
        for capture in captures.drain(..) {
            let image = if capture.cursor {
                self.output_image(output, clear, elements, capture.region)
            } else {
                let bare = self.output_elements(output, shell, now, false, panes);
                self.output_image(output, clear, &bare, capture.region)
            };
            (capture.done)(image.ok_or("the frame could not be read back"));
        }
    }

    fn draw_and_read<E>(
        &mut self,
        size: Size<i32, Physical>,
        clear: Color32F,
        elements: &[E],
    ) -> Option<Image>
    where
        E: RenderElement<GlesRenderer>,
    {
        let mut texture: GlesTexture = self
            .renderer
            .create_buffer(Fourcc::Abgr8888, (size.w, size.h).into())
            .ok()?;
        let mut target = self.renderer.bind(&mut texture).ok()?;
        let whole = Rectangle::from_size(size);
        {
            let mut frame = self
                .renderer
                .render(&mut target, size, Transform::Normal)
                .ok()?;
            frame.clear(clear, &[whole]).ok()?;
            draw_render_elements::<GlesRenderer, _, _>(&mut frame, 1.0, elements, &[whole]).ok()?;
            let _ = frame.finish().ok()?;
        }
        read(&mut self.renderer, &target, whole)
    }
}

/// The pixels of `region` of what `framebuffer` holds, top row first.
pub fn read(
    renderer: &mut GlesRenderer,
    framebuffer: &<GlesRenderer as RendererSuper>::Framebuffer<'_>,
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
