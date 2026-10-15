//! Where outputs are drawn and input comes from.

pub mod flip_log;
pub mod gpu;
pub mod headless;
pub mod nested;
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "used by the display backend, which returns with Meridian's own KMS path"
    )
)]
mod rhythm;
#[expect(
    dead_code,
    reason = "used by the display backend, which returns with Meridian's own KMS path"
)]
mod signal;

use std::time::{Duration, Instant};

use anyhow::bail;
use smithay::{
    backend::drm::DrmDeviceFd,
    desktop::utils::OutputPresentationFeedback,
    input::keyboard::LedState,
    output::{Mode, Output},
    utils::{Physical, Size},
    wayland::{dmabuf::DmabufFeedback, presentation::Refresh},
};

pub use gpu::{BufferCopy, Capture, CaptureInto, Drawn, Gpu, Seen};
use headless::Headless;
use nested::Nested;

use crate::{outputs::gamma::Ramps, render::target::Target, settings::Input, state::Shell};

pub enum Backend {
    Headless(Box<Headless>),
    Nested(Box<Nested>),
}

#[expect(
    unused_variables,
    clippy::unused_self,
    clippy::unnecessary_wraps,
    clippy::needless_pass_by_value,
    reason = "the display backend uses what is passed, and returns with Meridian's own KMS path"
)]
impl Backend {
    pub fn gpu(&self) -> &Gpu {
        match self {
            Self::Headless(headless) => &headless.gpu,
            Self::Nested(nested) => &nested.gpu,
        }
    }

    /// The device a client's timelines for explicit sync are imported on.
    pub fn syncobj_device(&self) -> Option<DrmDeviceFd> {
        match self {
            Self::Headless(_) | Self::Nested(_) => None,
        }
    }

    pub fn gpu_mut(&mut self) -> &mut Gpu {
        match self {
            Self::Headless(headless) => &mut headless.gpu,
            Self::Nested(nested) => &mut nested.gpu,
        }
    }

    /// Makes an output of the given size, or a default one, where outputs
    /// are memory or windows, named `name` or numbered.
    pub fn add_output(
        &mut self,
        size: Option<Size<i32, Physical>>,
        name: Option<&str>,
    ) -> anyhow::Result<Output> {
        match self {
            Self::Headless(headless) => headless.add_output(size, name),
            Self::Nested(nested) => Ok(nested.add_output(size, name)),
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
        }
    }

    pub fn set_mode(&mut self, output: &Output, mode: Mode) -> anyhow::Result<()> {
        match self {
            Self::Headless(headless) => headless.set_mode(output, mode),
            Self::Nested(nested) => nested.set_mode(output, mode),
        }
    }

    pub fn capture(&mut self, output: &Output, capture: Capture) {
        match self {
            Self::Headless(headless) => headless.capture(output, capture),
            Self::Nested(nested) => nested.capture(output, capture),
        }
    }

    /// Draws what changed on every output, and hands out the pictures
    /// waiting for a frame. The outputs whose picture changed.
    pub fn render(&mut self, shell: &mut Shell, now: Instant) -> Vec<Output> {
        match self {
            Self::Headless(headless) => headless.render(shell, now),
            Self::Nested(nested) => nested.render(shell, now),
        }
    }

    /// Whether outputs are displays that show what is queued at their next
    /// refresh.
    pub fn refreshes(&self) -> bool {
        match self {
            Self::Headless(_) | Self::Nested(_) => false,
        }
    }

    /// Whether what is drawn is shown: not while the session's terminal is
    /// away.
    pub fn showing(&self) -> bool {
        match self {
            Self::Headless(_) | Self::Nested(_) => true,
        }
    }

    /// When a display holding what changed for a game's next frame shows it
    /// anyway, if one does.
    pub fn take_held(&mut self) -> Option<Instant> {
        match self {
            Self::Headless(_) | Self::Nested(_) => None,
        }
    }

    /// When a frame drawn on an output at `now` would be shown, how its
    /// display refreshes, and the refresh's sequence, where a display says
    /// when it refreshes.
    pub fn next_refresh(&self, output: &Output, now: Instant) -> Option<(Instant, Refresh, u64)> {
        match self {
            Self::Headless(_) | Self::Nested(_) => None,
        }
    }

    /// Writes an event of a `kind`, as `input`, into the pacing log, where
    /// one is kept.
    pub fn log_event(&mut self, kind: &str, what: std::fmt::Arguments<'_>) {
        match self {
            Self::Headless(headless) => headless.log_event(kind, what),
            Self::Nested(_) => {}
        }
    }

    /// Whether a pacing log is kept.
    pub fn logs_pacing(&self) -> bool {
        match self {
            Self::Headless(headless) => headless.logs_pacing(),
            Self::Nested(_) => false,
        }
    }

    /// Whether a frame drawn now could be shown: on displays that show
    /// what is queued at their next refresh, while one has shown its last.
    pub fn takes_frame(&self) -> bool {
        match self {
            Self::Headless(_) | Self::Nested(_) => true,
        }
    }

    /// When the next frame is best drawn, where displays refresh on a grid
    /// of their own: late enough to be fresh, early enough for a frame
    /// taking `draw` to make the refresh.
    pub fn frame_due(&self, now: Instant, draw: Option<Duration>) -> Option<Instant> {
        match self {
            Self::Headless(_) | Self::Nested(_) => None,
        }
    }

    /// The buffers a window covering an output is best handed over in, and
    /// those for every other surface, where they differ.
    pub fn dmabuf_feedback(&self, output: &Output) -> Option<(&DmabufFeedback, &DmabufFeedback)> {
        match self {
            Self::Headless(_) | Self::Nested(_) => None,
        }
    }

    /// Whether a frame waits for an output's display to show it.
    pub fn awaits_frame_on(&self, output: &Output) -> bool {
        match self {
            Self::Headless(_) => false,
            Self::Nested(nested) => nested.awaits_frame_on(output),
        }
    }

    /// Keeps what clients asked to hear of the frame queued on an output
    /// until its display shows it; gives it back, to be told at once, where
    /// no frame waits to be shown.
    pub fn hold_feedback(
        &mut self,
        output: &Output,
        feedback: OutputPresentationFeedback,
    ) -> Option<OutputPresentationFeedback> {
        match self {
            Self::Headless(_) | Self::Nested(_) => Some(feedback),
        }
    }

    /// Whether an output's refresh rate can follow what is drawn.
    pub fn has_variable_refresh_rate(&self, output: &Output) -> bool {
        match self {
            // No output it makes has one.
            Self::Headless(_) => false,
            // Its window is shown as the host paces it.
            Self::Nested(_) => true,
        }
    }

    /// Lets an output's refresh rate follow what is drawn, or not. False
    /// when it cannot.
    pub fn use_variable_refresh_rate(&mut self, output: &Output, on: bool) -> bool {
        match self {
            Self::Headless(_) => !on,
            Self::Nested(_) => true,
        }
    }

    /// Whether an output shows 10 bits a color channel; none where it
    /// cannot.
    pub fn ten_bit(&self, output: &Output) -> Option<bool> {
        match self {
            Self::Headless(_) | Self::Nested(_) => None,
        }
    }

    /// Shows 10 bits a color channel on an output, or 8.
    pub fn set_ten_bit(&mut self, output: &Output, on: bool) -> anyhow::Result<()> {
        match self {
            Self::Headless(_) | Self::Nested(_) => {
                bail!("{} cannot show 10 bits a channel", output.name())
            }
        }
    }

    /// Whether an output shows HDR; none where it cannot.
    pub fn hdr(&self, output: &Output) -> Option<bool> {
        match self {
            Self::Headless(_) | Self::Nested(_) => None,
        }
    }

    /// The peak an output in HDR is drawn up to and the one without one
    /// set, in cd/m², and whether its EDID gives that; none where it cannot
    /// show HDR.
    pub fn hdr_peak(&self, output: &Output) -> Option<(f64, f64, bool)> {
        match self {
            Self::Headless(_) | Self::Nested(_) => None,
        }
    }

    /// What an output is drawn in.
    pub fn target(&self, output: &Output) -> Target {
        match self {
            Self::Headless(_) | Self::Nested(_) => Target::SDR,
        }
    }

    /// How much of its light an output in HDR shows, from 0 to 1; none
    /// where it cannot show HDR.
    pub fn picture_brightness(&self, output: &Output) -> Option<f64> {
        match self {
            Self::Headless(_) | Self::Nested(_) => None,
        }
    }

    /// Dims the picture of an output in HDR, for a display whose own
    /// brightness cannot be set.
    pub fn set_picture_brightness(&mut self, output: &Output, level: f64) -> anyhow::Result<()> {
        match self {
            Self::Headless(_) | Self::Nested(_) => bail!("{} cannot show HDR", output.name()),
        }
    }

    /// Switches an output to HDR or back.
    pub fn set_hdr(&mut self, output: &Output, on: bool) -> anyhow::Result<()> {
        match self {
            Self::Headless(_) | Self::Nested(_) => bail!("{} cannot show HDR", output.name()),
        }
    }

    /// Where SDR white sits in HDR, in cd/m², and the peak each output is
    /// drawn up to in place of its EDID's.
    pub fn set_hdr_levels(&mut self, sdr_white: f64, peak: impl Fn(&Output) -> Option<f64>) {}

    /// Flips an output's display at its next frame even if nothing in it
    /// changed.
    pub fn flip_next_frame(&mut self, output: &Output) {}

    /// Switches to another virtual terminal, where there are any.
    pub fn change_vt(&mut self, vt: i32) {}

    /// Sets the mice and touchpads up as the settings say.
    pub fn configure_devices(&mut self, input: &Input) {}

    /// Shows the displays at a warmth, in kelvin, where their gamma ramps
    /// can be set.
    pub fn set_warmth(&mut self, kelvin: f64) {}

    /// How many entries each of an output's gamma ramps has; none where an
    /// app cannot set them.
    pub fn gamma_size(&self, output: &Output) -> Option<usize> {
        match self {
            Self::Headless(headless) => headless.gamma_size(output),
            Self::Nested(_) => None,
        }
    }

    /// Shows an output through an app's gamma ramps, or with none at the
    /// night light's warmth again; false where they could not be set.
    pub fn set_gamma(&mut self, output: &Output, ramps: Option<Ramps>) -> bool {
        match self {
            Self::Headless(headless) => headless.gamma_size(output).is_some(),
            Self::Nested(_) => false,
        }
    }

    /// Lights the keyboards' lock lights as the seat's keyboard has them.
    pub fn update_leds(&mut self, leds: LedState) {}
}
