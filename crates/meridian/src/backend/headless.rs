//! Outputs that are only memory, drawn by the GPU through its render node:
//! for tests, and for running where there is no display.

use std::{
    fs::File,
    os::fd::OwnedFd,
    time::{Duration, Instant},
};

use anyhow::anyhow;
use tracing::info;

use super::{
    flip_log::FlipLog,
    gpu::{Capture, Gpu},
    memory::MemoryScreen,
};
use crate::{
    geometry::{Physical, Size, Transform},
    outputs::{Mode, Output, PhysicalProperties, Subpixel},
    protocols::frames::meridian_output_frames_v1::MeridianOutputFramesV1,
    state::Shell,
};

const DEFAULT_SIZE: (i32, i32) = (1280, 720);
const REFRESH_MILLIHERTZ: i32 = 60_000;
/// How many entries an output's gamma ramps have: it takes them as a
/// display does, though nothing of them shows in memory.
const GAMMA_SIZE: usize = 256;
const STEERED_DRAW: Duration = Duration::from_millis(2);
const STEERED_MARGIN: Duration = Duration::from_millis(2);

pub struct Headless {
    pub gpu: Gpu,
    outputs: Vec<MemoryScreen>,
    made: u32,
    log: Option<FlipLog>,
    away: bool,
}

impl Headless {
    /// Has every display drawn again in full.
    pub fn forget_contents(&mut self) {
        for screen in &mut self.outputs {
            screen.forget_contents();
        }
    }

    /// Drops every GPU texture and cached backdrop held across headless outputs.
    pub fn drop_gpu_caches(&mut self) {
        for screen in &mut self.outputs {
            screen.drop_gpu_caches();
        }
        self.gpu.drop_caches();
    }

    /// Recreates the Vulkan renderer and rebinds all headless outputs.
    pub fn recover_gpu(&mut self, software_only: bool) -> anyhow::Result<()> {
        self.drop_gpu_caches();
        let mut gpu = if software_only {
            Gpu::vulkan(None)?
        } else {
            Gpu::any()?
        };
        if self.logs_pacing() {
            gpu.renderer.time_passes(true);
        }
        self.gpu = gpu;
        for screen in &mut self.outputs {
            screen.rebind_gpu(&mut self.gpu)?;
        }
        Ok(())
    }

    /// What each display keeps of the glass on it.
    pub fn panes(&self) -> impl Iterator<Item = &crate::render::glass::Panes> {
        self.outputs.iter().map(|screen| &screen.panes)
    }

    pub fn panes_mut(&mut self) -> impl Iterator<Item = &mut crate::render::glass::Panes> {
        self.outputs.iter_mut().map(|screen| &mut screen.panes)
    }

    /// The render node, for clients' timelines of explicit sync to be
    /// imported on.
    pub fn syncobj_device(&self) -> Option<OwnedFd> {
        let path = self.gpu.node()?.dev_path()?;
        let file = File::options()
            .read(true)
            .write(true)
            .open(&path)
            .inspect_err(|error| tracing::warn!("no explicit sync on {}: {error}", path.display()))
            .ok()?;
        Some(OwnedFd::from(file))
    }

    pub fn new(log: Option<FlipLog>) -> anyhow::Result<Self> {
        info!("drawing headless outputs");
        Ok(Self {
            gpu: Gpu::any()?,
            outputs: Vec::new(),
            made: 0,
            away: false,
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
        refresh: Option<i32>,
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
            refresh: refresh.unwrap_or(REFRESH_MILLIHERTZ),
        };
        output.change_current_state(Some(mode), Some(Transform::Normal), None, None);
        output.set_preferred(mode);
        self.outputs
            .push(MemoryScreen::new(&mut self.gpu, output.clone(), size)?);
        Ok(output)
    }

    pub fn remove_output(&mut self, output: &Output) {
        if let Some(index) = self
            .outputs
            .iter()
            .position(|screen| screen.output == *output)
        {
            self.outputs.remove(index).stop_frames();
        }
    }

    fn screen_mut(&mut self, output: &Output) -> Option<&mut MemoryScreen> {
        self.outputs
            .iter_mut()
            .find(|screen| screen.output == *output)
    }

    pub fn give_frames(&mut self, output: &Output, taker: &MeridianOutputFramesV1) -> bool {
        let Some(index) = self
            .outputs
            .iter()
            .position(|screen| screen.output == *output)
        else {
            return false;
        };
        self.outputs[index]
            .give_frames(&mut self.gpu, taker.clone())
            .inspect_err(|error| tracing::warn!("{} gives no frames: {error:#}", output.name()))
            .unwrap_or(false)
    }

    pub fn frame_released(&mut self, output: &Output, serial: u32) -> bool {
        self.screen_mut(output)
            .is_some_and(|screen| screen.frame_released(serial))
    }

    pub fn steer_frames(&mut self, output: &Output, period_ns: u32, shift_ns: i32) {
        if let Some(screen) = self.screen_mut(output) {
            screen.steer(period_ns, shift_ns);
        }
    }

    /// When to draw next for what is on a clock of its own; nothing else here is.
    pub fn frame_due(&self, now: Instant, draw: Option<Duration>) -> Option<Instant> {
        let lead = draw.unwrap_or(STEERED_DRAW) * 3 / 2 + STEERED_MARGIN;
        self.outputs
            .iter()
            .filter_map(|screen| screen.steered)
            .map(|steered| steered.due(now, lead))
            .min()
    }

    pub fn take_frames_back(&mut self, output: &Output, taker: &MeridianOutputFramesV1) -> bool {
        let Some(index) = self
            .outputs
            .iter()
            .position(|screen| screen.output == *output)
        else {
            return false;
        };
        self.outputs[index]
            .take_frames_back(&mut self.gpu, taker)
            .inspect_err(|error| {
                tracing::warn!("{} has no images left: {error:#}", output.name());
            })
            .unwrap_or(false)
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
        self.outputs
            .iter_mut()
            .find(|screen| screen.output == *output)
            .ok_or_else(|| anyhow!("{} is gone", output.name()))?
            .resize(&mut self.gpu, mode.size)
    }

    /// What `output` holds as drawn frame by frame, damage on damage: the
    /// image its last frame was drawn into.
    pub fn drawn_image(&mut self, output: &Output) -> anyhow::Result<crate::control::Image> {
        self.outputs
            .iter()
            .find(|screen| screen.output == *output)
            .ok_or_else(|| anyhow!("{} is gone", output.name()))?
            .drawn_image(&mut self.gpu)
    }

    /// Hands a picture the output's last frame if that shows what it asks
    /// for, else keeps it for the next frame: whether that has to be drawn
    /// for it.
    pub fn capture(&mut self, output: &Output, capture: Capture, shell: &Shell) -> bool {
        let Some(screen) = self
            .outputs
            .iter_mut()
            .find(|screen| &screen.output == output)
        else {
            capture.fail("the output is gone");
            return false;
        };
        screen.capture(&mut self.gpu, capture, shell)
    }

    /// Takes in which outputs pictures are taken of frame after frame, and
    /// whether with the cursor.
    pub fn captured(&mut self, captured: &[(Output, bool)]) {
        for screen in &mut self.outputs {
            screen.captured(captured);
        }
    }

    /// Draws what changed on every output, and hands out the pictures
    /// waiting for a frame. The outputs whose picture changed.
    pub fn showing(&self) -> bool {
        !self.away
    }

    pub fn set_away(&mut self, away: bool) {
        self.away = away;
    }

    pub fn render(&mut self, shell: &mut Shell, now: Instant) -> Vec<Output> {
        let mut changed = Vec::new();
        for screen in &mut self.outputs {
            if self.away
                || !shell.outputs.contains(&screen.output)
                || shell.unlit.contains(&screen.output)
            {
                screen.fail_captures("the output is turned off");
                continue;
            }
            let at = screen
                .steered
                .as_mut()
                .map_or(now, |steered| steered.draw_for(now));
            if screen.draw(&mut self.gpu, shell, now, at).is_some() {
                changed.push(screen.output.clone());
            }
        }
        changed
    }
}
