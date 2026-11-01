//! An output that is only memory, drawn by the GPU into images taken in
//! turn.

use std::time::Instant;

use anyhow::Context;
use meridian_vulkan::{Ended, Texture};

use super::gpu::{Capture, Frames, Gpu, captured_on};
use crate::{
    geometry::{Physical, Rectangle, Size},
    outputs::Output,
    render::{glass::Panes, target::Target},
    renderer,
    scene::{self, Tracker},
    state::Shell,
};

/// How many images an output draws into in turn, as a display's swapchain
/// does, so that each frame is drawn over one a few frames old.
const IMAGES: usize = 3;

pub(super) struct MemoryScreen {
    pub output: Output,
    images: Images,
    damage: Tracker<Texture>,
    captures: Vec<Capture>,
    captured: Option<bool>,
    frames: Frames,
    pub panes: Panes,
}

impl MemoryScreen {
    pub fn new(gpu: &mut Gpu, output: Output, size: Size<i32, Physical>) -> anyhow::Result<Self> {
        Ok(Self {
            output,
            images: Images::new(gpu, size)?,
            damage: Tracker::default(),
            captures: Vec::new(),
            captured: None,
            frames: Frames::default(),
            panes: Panes::default(),
        })
    }

    pub fn resize(&mut self, gpu: &mut Gpu, size: Size<i32, Physical>) -> anyhow::Result<()> {
        self.images = Images::new(gpu, size)?;
        self.frames.forget();
        Ok(())
    }

    /// What it holds as drawn frame by frame, damage on damage: the image
    /// its last frame was drawn into.
    pub fn drawn_image(&self, gpu: &mut Gpu) -> anyhow::Result<crate::control::Image> {
        let texture = self.images.last().context("nothing is drawn yet")?;
        let (width, height) = texture.size();
        let whole = Rectangle::from_size((width.cast_signed(), height.cast_signed()).into());
        renderer::read(&mut gpu.renderer, texture, whole).context("reading the image back")
    }

    /// Hands a picture its last frame if that shows what it asks for, else
    /// keeps it for the next frame: whether that has to be drawn for it.
    pub fn capture(&mut self, gpu: &mut Gpu, capture: Capture, shell: &Shell) -> bool {
        let mut captures = vec![capture];
        gpu.hand_out_drawn(
            &mut captures,
            &self.frames,
            &Target::SDR,
            shell.blacks_out(&self.output),
        );
        let left = !captures.is_empty();
        self.captures.append(&mut captures);
        left
    }

    /// Takes in whether pictures of it are taken frame after frame, and
    /// whether with the cursor.
    pub fn captured(&mut self, captured: &[(Output, bool)]) {
        self.captured = captured_on(captured, &self.output);
    }

    pub fn waits_on_captures(&self) -> bool {
        !self.captures.is_empty()
    }

    pub fn fail_captures(&mut self, why: &'static str) {
        for capture in self.captures.drain(..) {
            capture.fail(why);
        }
    }

    /// Draws what changed as of `at` and hands out the pictures waiting for
    /// a frame. The drawing that ended up in an image, if anything changed.
    pub fn draw(
        &mut self,
        gpu: &mut Gpu,
        shell: &mut Shell,
        now: Instant,
        at: Instant,
    ) -> Option<Ended> {
        // Only memory, the output shows the cursor only where a picture of
        // it asks for it.
        let cursor =
            self.captured == Some(true) || self.captures.iter().any(|capture| capture.cursor);
        let mut painted = gpu.output_elements(
            &self.output,
            &Target::SDR,
            shell,
            at,
            cursor,
            &mut self.panes,
        );
        let elements = if self.captures.is_empty() {
            std::mem::take(&mut painted.elements)
        } else {
            painted.elements.clone()
        };
        let transform = self.output.current_transform();
        let (index, age) = self.images.next();
        let target = self.images.textures[index].clone();
        let (width, height) = target.size();
        let size =
            transform.transform_size(Size::from((width.cast_signed(), height.cast_signed())));
        let clear = shell.desktop.look.wallpaper.primary;
        let drawn = self.damage.changed_frame(elements, size, age, clear);
        let mut ended = None;
        if !drawn.is_empty() {
            let rendered = gpu
                .renderer
                .frame(&target, (width, height))
                .and_then(|mut frame| {
                    scene::draw(&mut frame, &drawn, size, transform, clear)?;
                    frame.finish()
                });
            match rendered {
                Ok(finished) => {
                    ended = Some(finished);
                    self.images.drawn(index);
                    let cursor = match (cursor, painted.cursor.is_empty()) {
                        (true, true) => None,
                        (cursor, _) => Some(cursor),
                    };
                    self.frames
                        .drawn(&target, now, self.damage.last_damage(), cursor, transform);
                }
                Err(error) => {
                    tracing::warn!("{} could not be drawn: {error}", self.output.name());
                    self.damage.reset();
                    self.images.forget();
                    self.frames.forget();
                    return None;
                }
            }
        }
        let blacked = shell.blacks_out(&self.output);
        gpu.hand_out_drawn(&mut self.captures, &self.frames, &Target::SDR, blacked);
        gpu.hand_out(
            &mut self.captures,
            &self.output,
            &Target::SDR,
            shell,
            now,
            &painted,
            self.frames.newest(),
        );
        ended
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
