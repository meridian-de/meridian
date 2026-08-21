//! Outputs that are only memory, drawn by the GPU through its render node:
//! for tests, and for running where there is no display.

use anyhow::{Context, anyhow};
use smithay::{
    backend::{
        allocator::Fourcc,
        egl::{EGLContext, EGLDevice, EGLDisplay},
        renderer::{
            Bind, ExportMem, Offscreen,
            damage::OutputDamageTracker,
            gles::{GlesRenderer, GlesTexture},
        },
    },
    output::{Mode, Output, PhysicalProperties, Subpixel},
    utils::{Physical, Rectangle, Size, Transform},
};
use std::time::Instant;

use tracing::info;

use crate::{
    control::{Image, Reply, Response},
    render::{self, Assets, snapshot::Snapshot},
    state::Shell,
    window::WindowId,
};

const DEFAULT_SIZE: (i32, i32) = (1280, 720);
const REFRESH_MILLIHERTZ: i32 = 60_000;

pub struct Headless {
    renderer: GlesRenderer,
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
}

/// A screenshot waiting for the next frame, of this region in output pixels.
pub struct Capture {
    pub region: Rectangle<i32, Physical>,
    pub reply: Reply,
}

impl Headless {
    pub fn new() -> anyhow::Result<Self> {
        let device = EGLDevice::enumerate()
            .context("listing EGL devices")?
            .find(|device| device.try_get_render_node().ok().flatten().is_some())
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
            outputs: Vec::new(),
            made: 0,
        })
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

    pub fn capture(&mut self, output: &Output, capture: Capture) {
        match self
            .outputs
            .iter_mut()
            .find(|screen| &screen.output == output)
        {
            Some(screen) => screen.captures.push(capture),
            None => capture.reply.send(Response::error("the output is gone")),
        }
    }

    /// Draws what changed on every output, and hands out the screenshots
    /// waiting for a frame.
    pub fn render(&mut self, shell: &mut Shell, now: Instant) {
        for screen in &mut self.outputs {
            if !shell.outputs.contains(&screen.output) || shell.unlit.contains(&screen.output) {
                for capture in screen.captures.drain(..) {
                    capture
                        .reply
                        .send(Response::error("the output is turned off"));
                }
                screen.drawn = false;
                continue;
            }
            let elements = render::output_elements(
                &mut self.renderer,
                &self.assets,
                &screen.output,
                shell,
                now,
            );
            let age = usize::from(screen.drawn);
            let Ok(mut framebuffer) = self.renderer.bind(&mut screen.target) else {
                continue;
            };
            let rendered = screen
                .damage
                .render_output(
                    &mut self.renderer,
                    &mut framebuffer,
                    age,
                    &elements,
                    shell.desktop.look.wallpaper.primary,
                )
                .is_ok();
            screen.drawn = rendered;
            for capture in screen.captures.drain(..) {
                let image = rendered
                    .then(|| read(&mut self.renderer, &framebuffer, capture.region))
                    .flatten()
                    .ok_or("the frame could not be read back");
                capture.reply.send(match image {
                    Ok(image) => Response::Screenshot(image),
                    Err(message) => Response::error(message),
                });
            }
        }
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
