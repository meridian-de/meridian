//! Where outputs are drawn and input comes from.

pub mod flip_log;
pub mod gpu;
pub mod headless;
mod memory;
pub mod nested;
mod rhythm;
mod signal;
pub mod tty;

use std::{
    os::fd::OwnedFd,
    time::{Duration, Instant},
};

use anyhow::bail;

use crate::{
    dmabuf::Feedback,
    geometry::{Physical, Size},
    outputs::{Mode, Output, gamma::Ramps},
    performance::Draws,
    presentation::{Presented, Refresh},
    protocols::frames::meridian_output_frames_v1::MeridianOutputFramesV1,
    render::target::Target,
    seat::keyboard::LedState,
    settings::Input,
    state::Shell,
};

pub use gpu::{BufferCopy, Capture, CaptureInto, Drawn, Gpu, Seen};
use headless::Headless;
use nested::Nested;
use tty::Tty;

/// When the frame at hand was asked for: first since the last, and the
/// time it was to be drawn at.
#[derive(Debug, Clone, Copy, Default)]
pub struct Asked {
    pub first: Option<Instant>,
    pub due: Option<Instant>,
}

/// The pointer as the frame at hand is drawn: whether the cursor may show
/// where it is ahead of the rest of the frame, and whether it moved since
/// the frame before.
#[derive(Debug, Clone, Copy, Default)]
pub struct Pointing {
    pub leads: bool,
    pub moved: bool,
}

/// When a frame started on an output would be shown, whether that output
/// follows its clients' pace, and the lead used to pick that target.
#[derive(Debug, Clone, Copy)]
pub struct RefreshTarget {
    pub shown: Instant,
    pub period: Duration,
    pub variable: bool,
    pub lead_ahead: Duration,
    pub lead_least: Duration,
}

pub enum Backend {
    Headless(Box<Headless>),
    Nested(Box<Nested>),
    Tty(Box<Tty>),
}

impl Backend {
    pub fn gpu(&self) -> &Gpu {
        match self {
            Self::Headless(headless) => &headless.gpu,
            Self::Nested(nested) => &nested.gpu,
            Self::Tty(tty) => &tty.gpu,
        }
    }

    pub fn warms_on_idle(&self) -> bool {
        !matches!(self, Self::Headless(_))
    }

    /// Whether the device's vibration motor is there to be felt.
    pub fn has_motor(&self) -> bool {
        matches!(self, Self::Tty(tty) if tty.motor.is_some())
    }

    /// Plays `feel` on the device's vibration motor, where it has one.
    pub fn feel(&mut self, feel: crate::haptics::Feel) {
        if let Self::Tty(tty) = self
            && let Some(motor) = &mut tty.motor
        {
            motor.play(feel);
        }
    }

    /// Stops `feel` playing on the device's vibration motor.
    pub fn stop_feeling(&self, feel: crate::haptics::Feel) {
        if let Self::Tty(tty) = self
            && let Some(motor) = &tty.motor
        {
            motor.stop(feel);
        }
    }

    /// Has the device's vibration motor as strong as `strength` of the
    /// most.
    pub fn set_motor_strength(&mut self, strength: f64) {
        if let Self::Tty(tty) = self
            && let Some(motor) = &mut tty.motor
        {
            motor.set_strength(strength);
        }
    }

    /// The device a client's timelines for explicit sync are imported on.
    pub fn syncobj_device(&self) -> Option<OwnedFd> {
        match self {
            Self::Headless(headless) => headless.syncobj_device(),
            Self::Nested(_) => None,
            Self::Tty(tty) => tty.syncobj_device(),
        }
    }

    /// When the first of what is kept for reuse, the GPU's spares and the
    /// backdrops of glass gone, is let go of.
    pub fn kept_until(&self) -> Option<Instant> {
        let panes: Vec<&crate::render::glass::Panes> = match self {
            Self::Headless(headless) => headless.panes().collect(),
            Self::Nested(nested) => nested.panes().collect(),
            Self::Tty(tty) => tty.panes().collect(),
        };
        panes
            .into_iter()
            .filter_map(crate::render::glass::Panes::spare_until)
            .chain(self.gpu().renderer.spares_until())
            .min()
    }

    /// Lets go of what was kept for reuse its while, drawn or not.
    pub fn let_go_of_kept(&mut self, now: Instant) {
        let panes: Vec<&mut crate::render::glass::Panes> = match self {
            Self::Headless(headless) => headless.panes_mut().collect(),
            Self::Nested(nested) => nested.panes_mut().collect(),
            Self::Tty(tty) => tty.panes_mut().collect(),
        };
        for panes in panes {
            panes.let_go_of_spare(now);
        }
        self.gpu().renderer.let_go_of_spares(now);
    }

    /// Lets go of all that is kept for reuse, for memory that runs short.
    pub fn let_go_of_all_kept(&mut self) {
        let panes: Vec<&mut crate::render::glass::Panes> = match self {
            Self::Headless(headless) => headless.panes_mut().collect(),
            Self::Nested(nested) => nested.panes_mut().collect(),
            Self::Tty(tty) => tty.panes_mut().collect(),
        };
        for panes in panes {
            panes.let_go_of_spare_at_once();
        }
        self.gpu().renderer.let_go_of_all_spares();
    }

    pub fn gpu_mut(&mut self) -> &mut Gpu {
        match self {
            Self::Headless(headless) => &mut headless.gpu,
            Self::Nested(nested) => &mut nested.gpu,
            Self::Tty(tty) => &mut tty.gpu,
        }
    }

    /// Drops every GPU texture and cached backdrop held inside the backend.
    pub fn drop_gpu_caches(&mut self) {
        match self {
            Self::Headless(headless) => headless.drop_gpu_caches(),
            Self::Nested(nested) => nested.drop_gpu_caches(),
            Self::Tty(tty) => tty.drop_gpu_caches(),
        }
    }

    /// Recreates the Vulkan renderer and rebinds backend targets after a device loss.
    pub fn recover_gpu(&mut self, software_only: bool) -> anyhow::Result<()> {
        match self {
            Self::Headless(headless) => headless.recover_gpu(software_only),
            Self::Nested(nested) => nested.recover_gpu(software_only),
            Self::Tty(tty) => tty.recover_gpu(software_only),
        }
    }

    /// Makes an output that is memory or a window, of the given size and
    /// refresh rate in millihertz or default ones, named `name` or numbered.
    /// A window is shown as its host paces it, whatever the rate asked for.
    pub fn add_output(
        &mut self,
        size: Option<Size<i32, Physical>>,
        refresh: Option<i32>,
        name: Option<&str>,
    ) -> anyhow::Result<Output> {
        match self {
            Self::Headless(headless) => headless.add_output(size, refresh, name),
            Self::Nested(nested) => Ok(nested.add_output(size, name)),
            Self::Tty(tty) => tty.add_output(size, refresh, name),
        }
    }

    /// Takes away an output that is memory or a window.
    pub fn remove_output(&mut self, output: &Output) -> anyhow::Result<()> {
        match self {
            Self::Headless(headless) => {
                headless.remove_output(output);
                Ok(())
            }
            Self::Nested(nested) => {
                nested.remove_output(output);
                Ok(())
            }
            Self::Tty(tty) => tty.remove_output(output),
        }
    }

    /// The device number of the GPU the session is drawn on.
    pub fn gpu_device(&self) -> Option<libc::dev_t> {
        let gpu = match self {
            Self::Headless(headless) => &headless.gpu,
            Self::Nested(_) => return None,
            Self::Tty(tty) => &tty.gpu,
        };
        gpu.node().map(|node| node.dev_id())
    }

    /// Hands `taker` the frames of an output that is only memory. False
    /// when it is not, or something already takes them.
    pub fn give_frames(&mut self, output: &Output, taker: &MeridianOutputFramesV1) -> bool {
        match self {
            Self::Headless(headless) => headless.give_frames(output, taker),
            Self::Nested(_) => false,
            Self::Tty(tty) => tty.give_frames(output, taker),
        }
    }

    /// Lets go of a frame handed over: whether a frame now has an image it
    /// was waiting for.
    pub fn frame_released(&mut self, output: &Output, serial: u32) -> bool {
        match self {
            Self::Headless(headless) => headless.frame_released(output, serial),
            Self::Nested(_) => false,
            Self::Tty(tty) => tty.frame_released(output, serial),
        }
    }

    /// Moves the refreshes of an output whose frames are taken.
    pub fn steer_frames(&mut self, output: &Output, period_ns: u32, shift_ns: i32) {
        match self {
            Self::Headless(headless) => headless.steer_frames(output, period_ns, shift_ns),
            Self::Nested(_) => {}
            Self::Tty(tty) => tty.steer_frames(output, period_ns, shift_ns),
        }
    }

    /// Stops handing an output's frames to `taker`, if it took them: whether
    /// it did.
    pub fn take_frames_back(&mut self, output: &Output, taker: &MeridianOutputFramesV1) -> bool {
        match self {
            Self::Headless(headless) => headless.take_frames_back(output, taker),
            Self::Nested(_) => false,
            Self::Tty(tty) => tty.take_frames_back(output, taker),
        }
    }

    pub fn set_mode(&mut self, output: &Output, mode: Mode) -> anyhow::Result<()> {
        match self {
            Self::Headless(headless) => headless.set_mode(output, mode),
            Self::Nested(nested) => nested.set_mode(output, mode),
            Self::Tty(tty) => tty.set_mode(output, mode),
        }
    }

    /// Hands a picture of an output the frame it shows if that shows
    /// what the picture asks for, else keeps it for the next frame:
    /// whether that has to be drawn for it.
    pub fn capture(&mut self, output: &Output, capture: Capture, shell: &Shell) -> bool {
        match self {
            Self::Headless(headless) => headless.capture(output, capture, shell),
            Self::Nested(nested) => {
                nested.capture(output, capture);
                true
            }
            Self::Tty(tty) => tty.capture(output, capture, shell),
        }
    }

    /// Takes in which outputs pictures are taken of frame after frame, and
    /// whether with the cursor.
    pub fn captured(&mut self, captured: &[(Output, bool)]) {
        match self {
            Self::Headless(headless) => headless.captured(captured),
            Self::Nested(_) => {}
            Self::Tty(tty) => tty.captured(captured),
        }
    }

    /// Draws what changed on every output, those `later` aside, and hands
    /// out the pictures waiting for a frame. The outputs whose picture
    /// changed.
    pub fn render(
        &mut self,
        shell: &mut Shell,
        now: Instant,
        asked: Asked,
        pointing: Pointing,
        later: &[Output],
    ) -> Vec<Output> {
        match self {
            Self::Headless(headless) => headless.render(shell, now),
            Self::Nested(nested) => nested.render(shell, now),
            Self::Tty(tty) => tty.render(shell, now, asked, pointing, later),
        }
    }

    /// The displays a frame drawn at `now` leaves to their own deadlines,
    /// where displays refresh on a grid of their own: those not due yet
    /// while another's deadline has come, frames taking as long as `draws`
    /// tells. Each with its deadline, where a frame was asked for it that
    /// it has not drawn: by this frame, when `asked`, or by one before.
    pub fn left_for_later(
        &self,
        now: Instant,
        draws: Draws,
        asked: bool,
        cursor_only: bool,
    ) -> Vec<(Output, Option<Instant>)> {
        match self {
            Self::Headless(_) | Self::Nested(_) => Vec::new(),
            Self::Tty(tty) => tty.left_for_later(now, draws, asked, cursor_only),
        }
    }

    /// The pointer moved, where the cursor may show ahead of the frame
    /// drawn (`leads`).
    pub fn pointer_moved(&mut self, shell: &Shell, leads: bool) {
        if let Self::Tty(tty) = self {
            tty.pointer_moved(shell, leads);
        }
    }

    /// Whether the cursor on `output` currently rides a hardware plane.
    pub fn cursor_on_plane(&self, output: &Output) -> bool {
        match self {
            Self::Headless(_) | Self::Nested(_) => false,
            Self::Tty(tty) => tty.cursor_on_plane(output),
        }
    }

    /// Whether outputs are displays that show what is queued at their next
    /// refresh.
    pub fn refreshes(&self) -> bool {
        match self {
            Self::Headless(_) | Self::Nested(_) => false,
            Self::Tty(_) => true,
        }
    }

    /// Whether what is drawn is shown: not while the session's terminal is
    /// away.
    pub fn showing(&self) -> bool {
        match self {
            Self::Headless(headless) => headless.showing(),
            Self::Nested(_) => true,
            Self::Tty(tty) => tty.showing(),
        }
    }

    /// When a display holding what changed for a game's next frame shows it
    /// anyway, if one does.
    pub fn take_held(&mut self) -> Option<Instant> {
        match self {
            Self::Headless(_) | Self::Nested(_) => None,
            Self::Tty(tty) => tty.take_held(),
        }
    }

    /// When a frame drawn on an output at `now` would be shown, how its
    /// display refreshes, and the refresh's sequence, where a display says
    /// when it refreshes.
    pub fn next_refresh(&self, output: &Output, now: Instant) -> Option<(Instant, Refresh, u64)> {
        match self {
            Self::Headless(_) | Self::Nested(_) => None,
            Self::Tty(tty) => tty.next_refresh(output, now),
        }
    }

    /// Target scanout time and lead for a frame started on `output` at `now`.
    pub fn refresh_target(
        &self,
        output: &Output,
        now: Instant,
        draws: Draws,
        cursor_only: bool,
    ) -> Option<RefreshTarget> {
        match self {
            Self::Headless(_) | Self::Nested(_) => None,
            Self::Tty(tty) => tty.refresh_target(output, now, draws, cursor_only),
        }
    }

    /// The time frame callbacks told on an output at `now` carry, where a
    /// display says when it refreshes.
    pub fn callback_time(&mut self, output: &Output, now: Instant) -> Option<Instant> {
        match self {
            Self::Headless(_) | Self::Nested(_) => None,
            Self::Tty(tty) => tty.callback_time(output, now),
        }
    }

    /// Writes an event of a `kind`, as `input`, into the pacing log, where
    /// one is kept.
    pub fn log_event(&mut self, kind: &str, what: std::fmt::Arguments<'_>) {
        match self {
            Self::Headless(headless) => headless.log_event(kind, what),
            Self::Nested(_) => {}
            Self::Tty(tty) => tty.log_event(kind, what),
        }
    }

    /// Whether a pacing log is kept.
    pub fn logs_pacing(&self) -> bool {
        match self {
            Self::Headless(headless) => headless.logs_pacing(),
            Self::Nested(_) => false,
            Self::Tty(tty) => tty.logs_pacing(),
        }
    }

    /// Whether a frame drawn now could be shown: on displays that show
    /// what is queued at their next refresh, while one has shown its last,
    /// or frames take longer than one at a time leaves them, as `draws`
    /// tells.
    pub fn takes_frame(&self, draws: Draws) -> bool {
        match self {
            Self::Headless(_) | Self::Nested(_) => true,
            Self::Tty(tty) => tty.takes_frame(draws),
        }
    }

    /// When the next frame is best drawn, where displays refresh on a grid
    /// of their own: late enough to be fresh, early enough for frames
    /// taking as long as `draws` tells to make the refresh.
    pub fn frame_due(&self, now: Instant, draws: Draws, cursor_only: bool) -> Option<Instant> {
        match self {
            Self::Headless(headless) => headless.frame_due(now, draws.longest),
            Self::Nested(_) => None,
            Self::Tty(tty) => tty.frame_due(now, draws, cursor_only),
        }
    }

    /// What the GPU itself took over the run with timeline `ticket`.
    pub fn gpu_took(&mut self, ticket: u64, took: Duration) {
        if let Self::Tty(tty) = self {
            tty.gpu_took(ticket, took);
        }
    }

    /// The GPU timeline ticket of the display frame last rendered, if any.
    pub fn take_ticket(&mut self) -> Option<u64> {
        match self {
            Self::Headless(_) | Self::Nested(_) => None,
            Self::Tty(tty) => tty.take_ticket(),
        }
    }

    /// The frame about to be drawn waits on the GPU for clients' buffers
    /// taken before they were drawn.
    pub fn waits_on_clients(&mut self) {
        if let Self::Tty(tty) = self {
            tty.waits_on_clients();
        }
    }

    /// An update was applied: at once, or once its buffer was ready or its
    /// barrier lowered.
    pub fn update_let_through(&mut self) {
        if let Self::Tty(tty) = self {
            tty.update_let_through();
        }
    }

    /// The buffers a window covering an output is best handed over in, and
    /// those for every other surface, where they differ.
    pub fn dmabuf_feedback(&self, output: &Output) -> Option<(&Feedback, &Feedback)> {
        match self {
            Self::Headless(_) | Self::Nested(_) => None,
            Self::Tty(tty) => tty.dmabuf_feedback(output),
        }
    }

    /// Whether a frame waits for an output's display to show it.
    pub fn awaits_frame_on(&self, output: &Output) -> bool {
        match self {
            Self::Headless(_) => false,
            Self::Nested(nested) => nested.awaits_frame_on(output),
            Self::Tty(tty) => tty.awaits_frame_on(output),
        }
    }

    /// Whether a frame drawn now on an output follows one still to be shown
    /// there, frames taking as long as `draws` tells.
    pub fn draws_ahead_on(&self, output: &Output, draws: Draws) -> bool {
        match self {
            Self::Headless(_) | Self::Nested(_) => false,
            Self::Tty(tty) => tty.draws_ahead_on(output, draws),
        }
    }

    /// Keeps what clients asked to hear of the frame queued on an output
    /// until its display shows it; gives it back, to be told at once, where
    /// no frame waits to be shown.
    pub fn hold_feedback(&mut self, output: &Output, feedback: Presented) -> Option<Presented> {
        match self {
            Self::Headless(_) | Self::Nested(_) => Some(feedback),
            Self::Tty(tty) => tty.hold_feedback(output, feedback),
        }
    }

    /// Whether an output's refresh rate can follow what is drawn.
    pub fn has_variable_refresh_rate(&self, output: &Output) -> bool {
        match self {
            // No output it makes has one.
            Self::Headless(_) => false,
            // Its window is shown as the host paces it.
            Self::Nested(_) => true,
            Self::Tty(tty) => tty.has_variable_refresh_rate(output),
        }
    }

    /// Lets an output's refresh rate follow what is drawn, or not. False
    /// when it cannot.
    pub fn use_variable_refresh_rate(&mut self, output: &Output, on: bool) -> bool {
        match self {
            Self::Headless(_) => !on,
            Self::Nested(_) => true,
            Self::Tty(tty) => tty.use_variable_refresh_rate(output, on),
        }
    }

    /// Whether an output shows 10 bits a color channel; none where it
    /// cannot.
    pub fn ten_bit(&self, output: &Output) -> Option<bool> {
        match self {
            Self::Headless(_) | Self::Nested(_) => None,
            Self::Tty(tty) => tty.ten_bit(output),
        }
    }

    /// Shows 10 bits a color channel on an output, or 8.
    pub fn set_ten_bit(&mut self, output: &Output, on: bool) -> anyhow::Result<()> {
        match self {
            Self::Headless(_) | Self::Nested(_) => {
                bail!("{} cannot show 10 bits a channel", output.name())
            }
            Self::Tty(tty) => tty.set_ten_bit(output, on),
        }
    }

    /// Whether an output shows HDR; none where it cannot.
    pub fn hdr(&self, output: &Output) -> Option<bool> {
        match self {
            Self::Headless(_) | Self::Nested(_) => None,
            Self::Tty(tty) => tty.hdr(output),
        }
    }

    /// The peak an output in HDR is drawn up to and the one without one
    /// set, in cd/m², and whether its EDID gives that; none where it cannot
    /// show HDR.
    pub fn hdr_peak(&self, output: &Output) -> Option<(f64, f64, bool)> {
        match self {
            Self::Headless(_) | Self::Nested(_) => None,
            Self::Tty(tty) => tty.hdr_peak(output),
        }
    }

    /// What an output is drawn in.
    pub fn target(&self, output: &Output) -> Target {
        match self {
            Self::Headless(_) | Self::Nested(_) => Target::SDR,
            Self::Tty(tty) => tty.target(output),
        }
    }

    /// How much of its light an output in HDR shows, from 0 to 1; none
    /// where it cannot show HDR.
    pub fn picture_brightness(&self, output: &Output) -> Option<f64> {
        match self {
            Self::Headless(_) | Self::Nested(_) => None,
            Self::Tty(tty) => tty.picture_brightness(output),
        }
    }

    /// Dims the picture of an output in HDR, for a display whose own
    /// brightness cannot be set.
    pub fn set_picture_brightness(&mut self, output: &Output, level: f64) -> anyhow::Result<()> {
        match self {
            Self::Headless(_) | Self::Nested(_) => bail!("{} cannot show HDR", output.name()),
            Self::Tty(tty) => tty.set_picture_brightness(output, level),
        }
    }

    /// Switches an output to HDR or back.
    pub fn set_hdr(&mut self, output: &Output, on: bool) -> anyhow::Result<()> {
        match self {
            Self::Headless(_) | Self::Nested(_) => bail!("{} cannot show HDR", output.name()),
            Self::Tty(tty) => tty.set_hdr(output, on),
        }
    }

    /// Where SDR white sits in HDR, in cd/m², and the peak each output is
    /// drawn up to in place of its EDID's.
    pub fn set_hdr_levels(&mut self, sdr_white: f64, peak: impl Fn(&Output) -> Option<f64>) {
        if let Self::Tty(tty) = self {
            tty.set_hdr_levels(sdr_white, peak);
        }
    }

    /// Has every output drawn again in full: for what changes how
    /// everything is drawn without changing what is drawn.
    pub fn forget_contents(&mut self) {
        match self {
            Self::Headless(headless) => headless.forget_contents(),
            Self::Nested(nested) => nested.forget_contents(),
            Self::Tty(tty) => tty.forget_contents(),
        }
    }

    /// Switches to another virtual terminal, where there are any.
    pub fn change_vt(&mut self, vt: i32) {
        if let Self::Tty(tty) = self {
            tty.change_vt(vt);
        }
    }

    /// Sets the mice and touchpads up as the settings say.
    pub fn configure_devices(&mut self, input: &Input) {
        if let Self::Tty(tty) = self {
            tty.configure_devices(input);
        }
    }

    /// Shows the displays at a warmth, in kelvin, where their gamma ramps
    /// can be set.
    pub fn set_warmth(&mut self, kelvin: f64) {
        if let Self::Tty(tty) = self {
            tty.set_warmth(kelvin);
        }
    }

    /// How many entries each of an output's gamma ramps has; none where an
    /// app cannot set them.
    pub fn gamma_size(&self, output: &Output) -> Option<usize> {
        match self {
            Self::Headless(headless) => headless.gamma_size(output),
            Self::Nested(_) => None,
            Self::Tty(tty) => tty.gamma_size(output),
        }
    }

    /// Shows an output through an app's gamma ramps, or with none at the
    /// night light's warmth again; false where they could not be set.
    pub fn set_gamma(&mut self, output: &Output, ramps: Option<Ramps>) -> bool {
        match self {
            Self::Headless(headless) => headless.gamma_size(output).is_some(),
            Self::Nested(_) => false,
            Self::Tty(tty) => tty.set_gamma(output, ramps),
        }
    }

    /// Lights the keyboards' lock lights as the seat's keyboard has them.
    pub fn update_leds(&mut self, leds: LedState) {
        if let Self::Tty(tty) = self {
            tty.update_leds(leds);
        }
    }
}
