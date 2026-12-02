//! An output that is only memory, drawn by the GPU into images taken in
//! turn.

use std::{
    os::fd::AsFd,
    time::{Duration, Instant},
};

use anyhow::Context;
use meridian_vulkan::{Ended, Texture};
use wayland_server::Resource;

use super::gpu::{Capture, Frames, Gpu, captured_on, want_signalled_by};
use crate::{
    clock,
    dmabuf::Dmabuf,
    frames::tell_frame,
    geometry::{Physical, Rectangle, Size},
    outputs::Output,
    protocols::frames::meridian_output_frames_v1::MeridianOutputFramesV1,
    render::{glass::Panes, target::Target},
    renderer,
    scene::{self, Tracker},
    state::{FRAME, Shell, refresh_period},
};

/// How many images an output draws into in turn, as a display's swapchain
/// does, so that each frame is drawn over one a few frames old.
const IMAGES: usize = 3;
/// What a display's refresh can be, from 1000 Hz to 1 Hz, in nanoseconds.
const PERIODS_STEERED_TO: std::ops::RangeInclusive<u32> = 1_000_000..=1_000_000_000;

pub(super) struct MemoryScreen {
    pub output: Output,
    images: Images,
    damage: Tracker<Texture>,
    captures: Vec<Capture>,
    captured: Option<bool>,
    frames: Frames,
    pub panes: Panes,
    taker: Option<Taker>,
    /// The refreshes the taker has it on, while it says.
    pub steered: Option<Steered>,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Steered {
    /// One of them.
    pub tick: Instant,
    pub period: Duration,
    /// The one last drawn for.
    pub drawn: Option<Instant>,
}

impl Steered {
    fn next(&self, now: Instant) -> Instant {
        let Some(since) = now.checked_duration_since(self.tick) else {
            return self.tick;
        };
        let period = self.period.as_nanos().max(1);
        let periods = since.as_nanos() / period + 1;
        self.tick + Duration::from_nanos(u64::try_from(periods * period).unwrap_or(u64::MAX))
    }

    /// When to draw for the next refresh not drawn for, `lead` before it.
    pub fn due(&self, now: Instant, lead: Duration) -> Instant {
        let mut tick = self.next(now);
        if self.drawn == Some(tick) || tick.saturating_duration_since(now) < lead {
            tick += self.period;
        }
        tick.checked_sub(lead).map_or(now, |due| due.max(now))
    }

    /// The refresh a frame drawn at `now` is for.
    pub fn draw_for(&mut self, now: Instant) -> Instant {
        let tick = self.next(now);
        self.drawn = Some(tick);
        tick
    }

    /// Takes up what a client asks. A period no display has is not taken: frames
    /// drawn to it would hold up the whole session.
    pub fn steer(&mut self, period_ns: u32, shift_ns: i32) {
        if PERIODS_STEERED_TO.contains(&period_ns) {
            self.period = Duration::from_nanos(u64::from(period_ns));
        }
        let shift = Duration::from_nanos(u64::from(shift_ns.unsigned_abs())).min(self.period);
        self.tick = if shift_ns < 0 {
            self.tick.checked_sub(shift).unwrap_or(self.tick)
        } else {
            self.tick + shift
        };
    }
}

struct Taker {
    resource: MeridianOutputFramesV1,
    held: [Option<u32>; IMAGES],
    next_serial: u32,
    starved: bool,
}

impl MemoryScreen {
    pub(super) fn forget_contents(&mut self) {
        self.damage.reset();
    }

    pub(super) fn drop_gpu_caches(&mut self) {
        self.images.clear();
        self.damage.reset();
        self.frames.forget();
        self.panes.clear();
        self.fail_captures("the GPU reset");
    }

    pub(super) fn rebind_gpu(&mut self, gpu: &mut Gpu) -> anyhow::Result<()> {
        let size = self.images.size();
        let taker = self.taker.take_if(|taker| taker.resource.is_alive());
        self.images = Images::new(gpu, size)?;
        self.damage.reset();
        self.frames.forget();
        if let Some(taker) = taker {
            if gpu.node().is_some() {
                taker.resource.reset();
                self.give_frames(gpu, taker.resource)?;
            } else {
                self.steered = None;
                taker.resource.stopped();
            }
        }
        Ok(())
    }

    pub fn new(gpu: &mut Gpu, output: Output, size: Size<i32, Physical>) -> anyhow::Result<Self> {
        Ok(Self {
            output,
            images: Images::new(gpu, size)?,
            damage: Tracker::default(),
            captures: Vec::new(),
            captured: None,
            frames: Frames::default(),
            panes: Panes::default(),
            taker: None,
            steered: None,
        })
    }

    pub fn resize(&mut self, gpu: &mut Gpu, size: Size<i32, Physical>) -> anyhow::Result<()> {
        let taker = self.taker.take_if(|taker| taker.resource.is_alive());
        self.images = Images::new(gpu, size)?;
        self.frames.forget();
        if let Some(taker) = taker {
            taker.resource.reset();
            self.give_frames(gpu, taker.resource)?;
        }
        Ok(())
    }

    /// Draws into images shared with `resource` from now on, and tells them.
    /// False when something already takes its frames.
    pub fn give_frames(
        &mut self,
        gpu: &mut Gpu,
        resource: MeridianOutputFramesV1,
    ) -> anyhow::Result<bool> {
        if self
            .taker
            .as_ref()
            .is_some_and(|taker| taker.resource.is_alive())
        {
            return Ok(false);
        }
        let node = gpu.node().context("no GPU to share images on")?;
        let size = self.images.size();
        self.images = Images::shared(gpu, size)?;
        self.frames.forget();
        self.damage.reset();
        resource.device(node.dev_id().to_ne_bytes().to_vec());
        for (index, dmabuf) in (0u32..).zip(self.images.shared.iter().flatten()) {
            let format = dmabuf.format();
            let dmabuf_size = dmabuf.size();
            resource.image(
                index,
                dmabuf_size.w.cast_unsigned(),
                dmabuf_size.h.cast_unsigned(),
                format.fourcc,
                (format.modifier >> 32) as u32,
                format.modifier as u32,
            );
            for plane in dmabuf.planes() {
                resource.plane(plane.fd.as_fd(), plane.offset, plane.stride);
            }
        }
        resource.done();
        self.taker = Some(Taker {
            resource,
            held: [None; IMAGES],
            next_serial: 0,
            starved: false,
        });
        Ok(true)
    }

    /// Lets go of the frame told as `serial`: whether a frame now has an
    /// image it was waiting for.
    pub fn frame_released(&mut self, serial: u32) -> bool {
        let Some(taker) = &mut self.taker else {
            return false;
        };
        for held in &mut taker.held {
            if *held == Some(serial) {
                *held = None;
                return std::mem::take(&mut taker.starved);
            }
        }
        false
    }

    /// Draws into images of its own again, if `resource` took its frames:
    /// whether it did.
    pub fn take_frames_back(
        &mut self,
        gpu: &mut Gpu,
        resource: &MeridianOutputFramesV1,
    ) -> anyhow::Result<bool> {
        if self
            .taker
            .take_if(|taker| taker.resource == *resource)
            .is_none()
        {
            return Ok(false);
        }
        self.steered = None;
        self.images = Images::new(gpu, self.images.size())?;
        self.frames.forget();
        self.damage.reset();
        Ok(true)
    }

    pub fn stop_frames(&mut self) {
        self.steered = None;
        if let Some(taker) = self.taker.take() {
            taker.resource.stopped();
        }
    }

    /// Moves its refreshes as what takes its frames says, if anything does.
    pub fn steer(&mut self, period_ns: u32, shift_ns: i32) {
        if self.taker.is_none() {
            return;
        }
        let period = refresh_period(&self.output).unwrap_or(FRAME);
        self.steered
            .get_or_insert_with(|| Steered {
                tick: Instant::now(),
                period,
                drawn: None,
            })
            .steer(period_ns, shift_ns);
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
        let held = self
            .taker
            .as_ref()
            .map_or([None; IMAGES], |taker| taker.held);
        let Some((index, age)) = self.images.next(&held) else {
            if let Some(taker) = &mut self.taker {
                taker.starved = true;
            }
            return None;
        };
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
        let target = self.images.textures.get(index).cloned()?;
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
                    // No commit to a card tells the GPU when a frame for a
                    // tick is wanted.
                    if at > now
                        && let Some(fence) = finished.sync_file()
                    {
                        want_signalled_by(fence, at);
                    }
                    ended = Some(finished);
                    self.images.drawn(index);
                    let cursor = match (cursor, painted.cursor.is_empty()) {
                        (true, true) => None,
                        (cursor, _) => Some(cursor),
                    };
                    self.frames
                        .drawn(&target, now, self.damage.last_damage(), cursor, transform);
                    if !shell.holds_frames_back(&self.output)
                        && let (Some(taker), Some(ended)) = (&mut self.taker, &ended)
                    {
                        taker.next_serial = taker.next_serial.wrapping_add(1);
                        taker.held[index] = Some(taker.next_serial);
                        tell_frame(
                            &taker.resource,
                            ended.sync_file(),
                            taker.next_serial,
                            u32::try_from(index).unwrap_or(0),
                            clock::of(at),
                        );
                    }
                }
                Err(error) => {
                    if !error.is_device_lost() {
                        tracing::warn!("{} could not be drawn: {error}", self.output.name());
                    }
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
    shared: Option<Vec<Dmabuf>>,
    drawn: Vec<u64>,
    frames: u64,
    size: Size<i32, Physical>,
}

impl Images {
    fn new(gpu: &mut Gpu, size: Size<i32, Physical>) -> anyhow::Result<Self> {
        let textures = (0..IMAGES)
            .map(|_| renderer::texture(&mut gpu.renderer, "output images", (size.w, size.h)))
            .collect::<Result<_, _>>()
            .context("making an output's images")?;
        Ok(Self {
            textures,
            shared: None,
            drawn: vec![0; IMAGES],
            frames: 0,
            size,
        })
    }

    fn shared(gpu: &mut Gpu, size: Size<i32, Physical>) -> anyhow::Result<Self> {
        let (buffers, textures) = (0..IMAGES)
            .map(|_| gpu.shared_target((size.w, size.h)))
            .collect::<anyhow::Result<(Vec<_>, Vec<_>)>>()
            .context("making an output's shared images")?;
        Ok(Self {
            textures,
            shared: Some(buffers),
            drawn: vec![0; IMAGES],
            frames: 0,
            size,
        })
    }

    fn size(&self) -> Size<i32, Physical> {
        self.size
    }

    fn next(&self, held: &[Option<u32>; IMAGES]) -> Option<(usize, usize)> {
        let index = (0..IMAGES)
            .filter(|&index| held[index].is_none())
            .min_by_key(|&index| self.drawn[index])?;
        let drawn = self.drawn[index];
        let age = if drawn == 0 {
            0
        } else {
            usize::try_from(self.frames + 1 - drawn).unwrap_or(0)
        };
        Some((index, age))
    }

    fn drawn(&mut self, index: usize) {
        self.frames += 1;
        self.drawn[index] = self.frames;
    }

    fn forget(&mut self) {
        self.drawn.fill(0);
    }

    fn clear(&mut self) {
        self.textures.clear();
        self.shared = None;
        self.drawn.fill(0);
        self.frames = 0;
    }

    fn last(&self) -> Option<&Texture> {
        (0..IMAGES)
            .filter(|&index| self.drawn[index] != 0)
            .max_by_key(|&index| self.drawn[index])
            .and_then(|index| self.textures.get(index))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_period_no_display_has_is_not_steered_to() {
        const PERIOD: Duration = Duration::from_millis(10);
        let now = Instant::now();
        let mut steered = Steered {
            tick: now,
            period: PERIOD,
            drawn: None,
        };
        steered.steer(1, 0);
        assert_eq!(steered.period, PERIOD);
        steered.steer(u32::MAX, i32::MAX);
        assert_eq!(steered.period, PERIOD);
        assert_eq!(steered.tick, now + PERIOD, "moved by a period at most");
        steered.steer(5_000_000, 0);
        assert_eq!(steered.period, Duration::from_millis(5));
    }
}
