//! Outputs that are only memory, drawn by the GPU through its render node:
//! for tests, and for running where there is no display.

use anyhow::{Context, anyhow};
use smithay::{
    backend::{
        allocator::Fourcc,
        egl::{EGLDevice, EGLDisplay},
        renderer::{Bind, Offscreen, damage::OutputDamageTracker, gles::GlesTexture},
    },
    output::{Mode, Output, PhysicalProperties, Subpixel},
    utils::{Physical, Size, Transform},
};
use std::time::Instant;

use tracing::info;

use super::gpu::{Capture, Gpu, read};
use crate::{
    render::{
        self,
        glass::{self, Panes},
    },
    state::Shell,
};

const DEFAULT_SIZE: (i32, i32) = (1280, 720);
const REFRESH_MILLIHERTZ: i32 = 60_000;

pub struct Headless {
    pub gpu: Gpu,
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
        Ok(Self {
            gpu: Gpu::new(&display, node)?,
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
            .gpu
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
            .gpu
            .renderer
            .create_buffer(
                Fourcc::Abgr8888,
                mode.size.to_logical(1).to_buffer(1, Transform::Normal),
            )
            .context("making an output's image")?;
        screen.drawn = false;
        Ok(())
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
                &mut self.gpu.renderer,
                &self.gpu.assets,
                &screen.output,
                shell,
                now,
                // Only memory, the output shows the cursor only where a
                // picture of it asks for it.
                screen.captures.iter().any(|capture| capture.cursor),
            );
            glass::frost(
                &mut self.gpu.renderer,
                &self.gpu.assets.glass,
                &screen.output,
                &shell.glazed,
                shell.desktop.look.wallpaper.primary.into(),
                &mut screen.panes,
                &mut elements,
            );
            let age = usize::from(screen.drawn);
            let Ok(mut framebuffer) = self.gpu.renderer.bind(&mut screen.target) else {
                continue;
            };
            let rendered = screen.damage.render_output(
                &mut self.gpu.renderer,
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
                    .then(|| read(&mut self.gpu.renderer, &framebuffer, capture.region))
                    .flatten()
                    .ok_or("the frame could not be read back");
                (capture.done)(image);
            }
        }
        changed
    }
}
