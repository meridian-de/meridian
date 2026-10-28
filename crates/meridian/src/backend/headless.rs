//! Outputs that are only memory, drawn by the GPU through its render node:
//! for tests, and for running where there is no display.

use std::{fs::File, os::fd::OwnedFd, time::Instant};

use anyhow::{Context, anyhow};
use meridian_vulkan::Texture;
use tracing::info;

use super::{
    flip_log::FlipLog,
    gpu::{Capture, Frames, Gpu, captured_on},
};
use crate::{
    geometry::{Physical, Rectangle, Size, Transform},
    outputs::{Mode, Output, PhysicalProperties, Subpixel},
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
/// How many images an output draws into in turn, as a display's swapchain
/// does, so that each frame is drawn over one a few frames old.
const IMAGES: usize = 3;

pub struct Headless {
    pub gpu: Gpu,
    outputs: Vec<Screen>,
    made: u32,
    log: Option<FlipLog>,
    away: bool,
}

struct Screen {
    output: Output,
    images: Images,
    damage: Tracker<Texture>,
    drawn: bool,
    captures: Vec<Capture>,
    captured: Option<bool>,
    frames: Frames,
    panes: Panes,
}

impl Headless {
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
        let images = Images::new(&mut self.gpu, size)?;
        self.outputs.push(Screen {
            damage: Tracker::default(),
            output: output.clone(),
            images,
            drawn: false,
            captures: Vec::new(),
            captured: None,
            frames: Frames::default(),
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
        screen.images = Images::new(&mut self.gpu, mode.size)?;
        screen.drawn = false;
        screen.frames.forget();
        Ok(())
    }

    /// What `output` holds as drawn frame by frame, damage on damage: the
    /// image its last frame was drawn into.
    pub fn drawn_image(&mut self, output: &Output) -> anyhow::Result<crate::control::Image> {
        let screen = self
            .outputs
            .iter()
            .find(|screen| screen.output == *output)
            .ok_or_else(|| anyhow!("{} is gone", output.name()))?;
        let texture = screen.images.last().context("nothing is drawn yet")?;
        let (width, height) = texture.size();
        let whole = Rectangle::from_size((width.cast_signed(), height.cast_signed()).into());
        renderer::read(&mut self.gpu.renderer, texture, whole).context("reading the image back")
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
        let mut captures = vec![capture];
        self.gpu.hand_out_drawn(
            &mut captures,
            &screen.frames,
            &Target::SDR,
            shell.blacks_out(output),
        );
        let left = !captures.is_empty();
        screen.captures.append(&mut captures);
        left
    }

    /// Takes in which outputs pictures are taken of frame after frame, and
    /// whether with the cursor.
    pub fn captured(&mut self, captured: &[(Output, bool)]) {
        for screen in &mut self.outputs {
            screen.captured = captured_on(captured, &screen.output);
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
                for capture in screen.captures.drain(..) {
                    capture.fail("the output is turned off");
                }
                screen.drawn = false;
                continue;
            }
            // Only memory, the output shows the cursor only where a picture
            // of it asks for it.
            let cursor = screen.captured == Some(true)
                || screen.captures.iter().any(|capture| capture.cursor);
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
            let (index, age) = screen.images.next();
            let target = screen.images.textures[index].clone();
            let (width, height) = target.size();
            let size =
                transform.transform_size(Size::from((width.cast_signed(), height.cast_signed())));
            let clear = shell.desktop.look.wallpaper.primary;
            screen.drawn = false;
            let drawn = screen.damage.changed_frame(elements, size, age, clear);
            if drawn.is_empty() {
                screen.drawn = true;
            } else {
                let rendered =
                    self.gpu
                        .renderer
                        .frame(&target, (width, height))
                        .and_then(|mut frame| {
                            scene::draw(&mut frame, &drawn, size, transform, clear)?;
                            frame.finish()
                        });
                match rendered {
                    Ok(_) => {
                        screen.images.drawn(index);
                        screen.drawn = true;
                        changed.push(screen.output.clone());
                        let cursor = match (cursor, painted.cursor.is_empty()) {
                            (true, true) => None,
                            (cursor, _) => Some(cursor),
                        };
                        screen.frames.drawn(
                            &target,
                            now,
                            screen.damage.last_damage(),
                            cursor,
                            transform,
                        );
                    }
                    Err(error) => {
                        tracing::warn!("{} could not be drawn: {error}", screen.output.name());
                        screen.damage.reset();
                        screen.images.forget();
                        screen.frames.forget();
                    }
                }
            }
            if screen.drawn {
                let blacked = shell.blacks_out(&screen.output);
                self.gpu.hand_out_drawn(
                    &mut screen.captures,
                    &screen.frames,
                    &Target::SDR,
                    blacked,
                );
                self.gpu.hand_out(
                    &mut screen.captures,
                    &screen.output,
                    &Target::SDR,
                    shell,
                    now,
                    &painted,
                    screen.frames.newest(),
                );
            }
        }
        changed
    }
}

struct Images {
    textures: Vec<Texture>,
    drawn: Vec<u64>,
    frames: u64,
}

impl Images {
    fn new(gpu: &mut Gpu, size: Size<i32, Physical>) -> anyhow::Result<Self> {
        let textures = (0..IMAGES)
            .map(|_| renderer::texture(&mut gpu.renderer, "output images", (size.w, size.h)))
            .collect::<Result<_, _>>()
            .context("making an output's images")?;
        Ok(Self {
            textures,
            drawn: vec![0; IMAGES],
            frames: 0,
        })
    }

    fn next(&self) -> (usize, usize) {
        let index = (0..IMAGES)
            .min_by_key(|&index| self.drawn[index])
            .unwrap_or(0);
        let drawn = self.drawn[index];
        let age = if drawn == 0 {
            0
        } else {
            usize::try_from(self.frames + 1 - drawn).unwrap_or(0)
        };
        (index, age)
    }

    fn drawn(&mut self, index: usize) {
        self.frames += 1;
        self.drawn[index] = self.frames;
    }

    fn forget(&mut self) {
        self.drawn.fill(0);
    }

    fn last(&self) -> Option<&Texture> {
        (0..IMAGES)
            .filter(|&index| self.drawn[index] != 0)
            .max_by_key(|&index| self.drawn[index])
            .map(|index| &self.textures[index])
    }
}
