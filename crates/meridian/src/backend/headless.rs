//! Outputs that are only memory, drawn by the GPU through its render node:
//! for tests, and for running where there is no display.

use anyhow::{Context, anyhow};
use smithay::{
    backend::{
        allocator::{Fourcc, dmabuf::Dmabuf, format::FormatSet},
        drm::DrmNode,
        egl::{EGLContext, EGLDevice, EGLDisplay},
        renderer::{
            Bind, Color32F, ExportMem, Frame, ImportDma, ImportMemWl, Offscreen, Renderer,
            damage::OutputDamageTracker,
            element::{
                Kind,
                surface::{WaylandSurfaceRenderElement, render_elements_from_surface_tree},
            },
            gles::{GlesRenderer, GlesTexture},
            utils::draw_render_elements,
        },
    },
    output::{Mode, Output, PhysicalProperties, Subpixel},
    reexports::wayland_server::protocol::wl_buffer::WlBuffer,
    utils::{Logical, Physical, Point, Rectangle, Size, Transform},
    wayland::dmabuf::{DmabufFeedback, DmabufFeedbackBuilder},
};
use std::time::Instant;

use tracing::info;

use crate::{
    control::Image,
    render::{
        self, Assets,
        glass::{self, Panes},
        snapshot::{self, Snapshot},
    },
    state::Shell,
    window::{Window, WindowId},
};

const DEFAULT_SIZE: (i32, i32) = (1280, 720);
const REFRESH_MILLIHERTZ: i32 = 60_000;

pub struct Headless {
    renderer: GlesRenderer,
    node: DrmNode,
    assets: Assets,
    outputs: Vec<Screen>,
    made: u32,
}

struct Screen {
    output: Output,
    target: GlesTexture,
    damage: OutputDamageTracker,
    drawn: bool,
    captures: Vec<Capture>,
    panes: Panes,
}

/// A picture of an output waiting for its next frame, of this region in
/// output pixels, handed to `done` or why there is none.
pub struct Capture {
    pub region: Rectangle<i32, Physical>,
    /// Whether the cursor is drawn into it.
    pub cursor: bool,
    pub done: Box<dyn FnOnce(Result<Image, &'static str>)>,
}

impl Headless {
    pub fn new() -> anyhow::Result<Self> {
        let (device, node) = EGLDevice::enumerate()
            .context("listing EGL devices")?
            .find_map(|device| {
                let node = device.try_get_render_node().ok().flatten()?;
                Some((device, node))
            })
            .ok_or_else(|| anyhow!("no GPU with a render node"))?;
        info!(node = ?device.render_device_path().ok(), "drawing headless outputs");
        // SAFETY: the display is only used from this thread, with its context.
        let display = unsafe { EGLDisplay::new(device) }.context("opening the EGL display")?;
        let context = EGLContext::new(&display).context("creating an EGL context")?;
        // SAFETY: the context was made for this renderer alone.
        let mut renderer =
            unsafe { GlesRenderer::new(context) }.context("starting the GLES renderer")?;
        Ok(Self {
            assets: Assets::new(&mut renderer)?,
            renderer,
            node,
            outputs: Vec::new(),
            made: 0,
        })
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

    /// Makes an output of the given size, or a default one.
    pub fn add_output(&mut self, size: Option<Size<i32, Physical>>) -> anyhow::Result<Output> {
        self.made += 1;
        let size = size.unwrap_or_else(|| DEFAULT_SIZE.into());
        let output = Output::new(
            format!("HEADLESS-{}", self.made),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: String::new(),
                model: String::new(),
                serial_number: String::new(),
            },
        );
        let mode = Mode {
            size,
            refresh: REFRESH_MILLIHERTZ,
        };
        output.change_current_state(Some(mode), Some(Transform::Normal), None, None);
        output.set_preferred(mode);
        let target = self
            .renderer
            .create_buffer(
                Fourcc::Abgr8888,
                size.to_logical(1).to_buffer(1, Transform::Normal),
            )
            .context("making an output's image")?;
        self.outputs.push(Screen {
            damage: OutputDamageTracker::from_output(&output),
            output: output.clone(),
            target,
            drawn: false,
            captures: Vec::new(),
            panes: Panes::default(),
        });
        Ok(output)
    }

    pub fn remove_output(&mut self, output: &Output) {
        self.outputs.retain(|screen| screen.output != *output);
    }

    /// Gives an output a mode of its own choosing: any size will do for one
    /// that is only memory.
    pub fn set_mode(&mut self, output: &Output, mode: Mode) -> anyhow::Result<()> {
        let screen = self
            .outputs
            .iter_mut()
            .find(|screen| screen.output == *output)
            .ok_or_else(|| anyhow!("{} is gone", output.name()))?;
        screen.target = self
            .renderer
            .create_buffer(
                Fourcc::Abgr8888,
                mode.size.to_logical(1).to_buffer(1, Transform::Normal),
            )
            .context("making an output's image")?;
        screen.drawn = false;
        Ok(())
    }

    /// A window drawn as it is, at the largest scale it can be shown at.
    pub fn snapshot(&mut self, shell: &mut Shell, id: WindowId) -> Option<Snapshot> {
        let blocked = shell.modal_child(id).is_some();
        let scale = self
            .outputs
            .iter()
            .map(|screen| screen.output.current_scale().fractional_scale())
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
        let size = smithay::backend::renderer::Texture::size(&texture);
        let target = self.renderer.bind(&mut texture).ok()?;
        read(
            &mut self.renderer,
            &target,
            Rectangle::from_size((size.w, size.h).into()),
        )
    }

    pub fn capture(&mut self, output: &Output, capture: Capture) {
        match self
            .outputs
            .iter_mut()
            .find(|screen| &screen.output == output)
        {
            Some(screen) => screen.captures.push(capture),
            None => (capture.done)(Err("the output is gone")),
        }
    }

    /// Draws what changed on every output, and hands out the pictures
    /// waiting for a frame. The outputs whose picture changed.
    pub fn render(&mut self, shell: &mut Shell, now: Instant) -> Vec<Output> {
        let mut changed = Vec::new();
        for screen in &mut self.outputs {
            if !shell.outputs.contains(&screen.output) || shell.unlit.contains(&screen.output) {
                for capture in screen.captures.drain(..) {
                    (capture.done)(Err("the output is turned off"));
                }
                screen.drawn = false;
                continue;
            }
            let mut elements = render::output_elements(
                &mut self.renderer,
                &self.assets,
                &screen.output,
                shell,
                now,
                // Only memory, the output shows the cursor only where a
                // picture of it asks for it.
                screen.captures.iter().any(|capture| capture.cursor),
            );
            glass::frost(
                &mut self.renderer,
                &self.assets.glass,
                &screen.output,
                &shell.glazed,
                shell.desktop.look.wallpaper.primary.into(),
                &mut screen.panes,
                &mut elements,
            );
            let age = usize::from(screen.drawn);
            let Ok(mut framebuffer) = self.renderer.bind(&mut screen.target) else {
                continue;
            };
            let rendered = screen.damage.render_output(
                &mut self.renderer,
                &mut framebuffer,
                age,
                &elements,
                shell.desktop.look.wallpaper.primary,
            );
            if rendered
                .as_ref()
                .is_ok_and(|result| result.damage.is_some_and(|damage| !damage.is_empty()))
            {
                changed.push(screen.output.clone());
            }
            screen.drawn = rendered.is_ok();
            for capture in screen.captures.drain(..) {
                let image = screen
                    .drawn
                    .then(|| read(&mut self.renderer, &framebuffer, capture.region))
                    .flatten()
                    .ok_or("the frame could not be read back");
                (capture.done)(image);
            }
        }
        changed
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
            frame.clear(Color32F::TRANSPARENT, &[whole]).ok()?;
            draw_render_elements::<GlesRenderer, _, _>(&mut frame, 1.0, &elements, &[whole])
                .ok()?;
            let _ = frame.finish().ok()?;
        }
        read(&mut self.renderer, &target, whole)
    }
}

fn read(
    renderer: &mut GlesRenderer,
    framebuffer: &<GlesRenderer as smithay::backend::renderer::RendererSuper>::Framebuffer<'_>,
    region: Rectangle<i32, Physical>,
) -> Option<Image> {
    let buffer_region = Rectangle::new(
        (region.loc.x, region.loc.y).into(),
        (region.size.w, region.size.h).into(),
    );
    let mapping = renderer
        .copy_framebuffer(framebuffer, buffer_region, Fourcc::Abgr8888)
        .ok()?;
    let flipped = smithay::backend::renderer::TextureMapping::flipped(&mapping);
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
