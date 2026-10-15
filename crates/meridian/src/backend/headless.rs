//! Outputs that are only memory, drawn by the GPU through its render node:
//! for tests, and for running where there is no display.

use anyhow::{Context, anyhow};
use meridian_vulkan::Texture;
use smithay::{
    output::{Mode, Output, PhysicalProperties, Subpixel},
    utils::{Physical, Size, Transform},
};
use std::time::Instant;

use tracing::info;

use super::{
    flip_log::FlipLog,
    gpu::{Capture, Gpu},
};
use crate::{
    render::{glass::Panes, target::Target},
    renderer,
    scene::{self, Tracker},
    state::Shell,
};

const DEFAULT_SIZE: (i32, i32) = (1280, 720);
const REFRESH_MILLIHERTZ: i32 = 60_000;
/// How many entries an output's gamma ramps have: it takes them as a
/// display does, though nothing of them shows in memory.
const GAMMA_SIZE: usize = 256;

pub struct Headless {
    pub gpu: Gpu,
    outputs: Vec<Screen>,
    made: u32,
    log: Option<FlipLog>,
}

struct Screen {
    output: Output,
    target: Texture,
    damage: Tracker<Texture>,
    drawn: bool,
    captures: Vec<Capture>,
    panes: Panes,
}

impl Headless {
    pub fn new(log: Option<FlipLog>) -> anyhow::Result<Self> {
        info!("drawing headless outputs");
        Ok(Self {
            gpu: Gpu::any()?,
            outputs: Vec::new(),
            made: 0,
            log,
        })
    }

    pub fn log_event(&mut self, kind: &str, what: std::fmt::Arguments<'_>) {
        if let Some(log) = &mut self.log
            && let Err(error) = log.event(kind, what)
        {
            tracing::warn!("the pacing log stops: {error}");
            self.log = None;
        }
    }

    pub fn logs_pacing(&self) -> bool {
        self.log.is_some()
    }

    /// Makes an output of the given size, or a default one, named `name` or
    /// numbered.
    pub fn add_output(
        &mut self,
        size: Option<Size<i32, Physical>>,
        name: Option<&str>,
    ) -> anyhow::Result<Output> {
        self.made += 1;
        let size = size.unwrap_or_else(|| DEFAULT_SIZE.into());
        let output = Output::new(
            name.map_or_else(|| format!("HEADLESS-{}", self.made), str::to_owned),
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
        let target = renderer::texture(&mut self.gpu.renderer, (size.w, size.h))
            .context("making an output's image")?;
        self.outputs.push(Screen {
            damage: Tracker::default(),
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

    pub fn gamma_size(&self, output: &Output) -> Option<usize> {
        self.outputs
            .iter()
            .any(|screen| screen.output == *output)
            .then_some(GAMMA_SIZE)
    }

    /// Gives an output a mode of its own choosing: any size will do for one
    /// that is only memory.
    pub fn set_mode(&mut self, output: &Output, mode: Mode) -> anyhow::Result<()> {
        let screen = self
            .outputs
            .iter_mut()
            .find(|screen| screen.output == *output)
            .ok_or_else(|| anyhow!("{} is gone", output.name()))?;
        screen.target = renderer::texture(&mut self.gpu.renderer, (mode.size.w, mode.size.h))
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
            None => capture.fail("the output is gone"),
        }
    }

    /// Draws what changed on every output, and hands out the pictures
    /// waiting for a frame. The outputs whose picture changed.
    pub fn render(&mut self, shell: &mut Shell, now: Instant) -> Vec<Output> {
        let mut changed = Vec::new();
        for screen in &mut self.outputs {
            if !shell.outputs.contains(&screen.output) || shell.unlit.contains(&screen.output) {
                for capture in screen.captures.drain(..) {
                    capture.fail("the output is turned off");
                }
                screen.drawn = false;
                continue;
            }
            // Only memory, the output shows the cursor only where a picture
            // of it asks for it.
            let cursor = screen.captures.iter().any(|capture| capture.cursor);
            let mut painted = self.gpu.output_elements(
                &screen.output,
                &Target::SDR,
                shell,
                now,
                cursor,
                &mut screen.panes,
            );
            let elements = if screen.captures.is_empty() {
                std::mem::take(&mut painted.elements)
            } else {
                painted.elements.clone()
            };
            let transform = screen.output.current_transform();
            let (width, height) = screen.target.size();
            let size =
                transform.transform_size(Size::from((width.cast_signed(), height.cast_signed())));
            let age = usize::from(screen.drawn);
            let clear = shell.desktop.look.wallpaper.primary;
            screen.drawn = false;
            let drawn = screen.damage.frame(elements, size, age, clear);
            if drawn.is_empty() {
                screen.drawn = true;
            } else {
                let rendered = self
                    .gpu
                    .renderer
                    .frame(&screen.target, (width, height))
                    .and_then(|mut frame| {
                        scene::draw(&mut frame, &drawn, size, transform, clear)?;
                        frame.finish()
                    });
                match rendered {
                    Ok(_) => {
                        screen.drawn = true;
                        changed.push(screen.output.clone());
                    }
                    Err(error) => {
                        tracing::warn!("{} could not be drawn: {error}", screen.output.name());
                        screen.damage.reset();
                    }
                }
            }
            if screen.drawn {
                self.gpu.hand_out(
                    &mut screen.captures,
                    &screen.output,
                    &Target::SDR,
                    shell,
                    now,
                    &painted,
                );
            }
        }
        changed
    }
}
