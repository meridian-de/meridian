use anyhow::anyhow;
use meridian_kms as kms;

use super::super::signal;
use super::{EIGHT_BIT_FORMATS, TEN_BIT_FORMATS, Tty, fourccs_for, screen::Screen};
use crate::{
    night_light,
    outputs::{Mode, Output, gamma::Ramps},
    render::target::Target,
};

impl Tty {
    /// Shows every display at a warmth, through its LUT, but those an app
    /// set the ramps of.
    pub fn set_warmth(&mut self, kelvin: f64) {
        self.warmth = kelvin;
        for screen in &mut self.screens {
            shade(screen, kelvin);
        }
        self.wake();
    }

    pub fn gamma_size(&self, output: &Output) -> Option<usize> {
        let screen = self.screen(output)?;
        let size = screen.crtc.gamma_length;
        (size > 0 && screen.crtc.props.get("GAMMA_LUT").is_some()).then_some(size as usize)
    }

    /// Shows a display through an app's gamma ramps, or with none at the
    /// night light's warmth again. Refused in HDR, whose LUT makes the
    /// signal.
    pub fn set_gamma(&mut self, output: &Output, ramps: Option<Ramps>) -> bool {
        let warmth = self.warmth;
        let Some(screen) = self.screen_mut(output) else {
            return false;
        };
        if ramps.is_some() && screen.hdr_on() {
            return false;
        }
        screen.gamma = ramps;
        let shaded = shade(screen, warmth);
        self.wake();
        shaded
    }

    /// Shows a mode the display lists, in buffers of its size.
    pub fn set_mode(&mut self, output: &Output, mode: Mode) -> anyhow::Result<()> {
        if let Some(display) = self
            .virtuals
            .iter_mut()
            .find(|display| display.output() == output)
        {
            return display.screen.resize(&mut self.gpu, mode.size);
        }
        let ask = self.session.is_active();
        let index = self
            .screens
            .iter()
            .position(|screen| screen.output == *output)
            .ok_or_else(|| anyhow!("{} is gone", output.name()))?;
        let screen = &mut self.screens[index];
        let listed = screen
            .modes
            .iter()
            .copied()
            .find(|&listed| Mode::from(listed) == mode)
            .ok_or_else(|| anyhow!("{} does not list that mode", output.name()))?;
        let before = screen.wanted.mode;
        screen.wanted.mode = Some(listed);
        screen.refresh_policy.set_configured(listed);
        let fourccs = fourccs_for(screen.ten_bit == Some(true));
        if let Err(error) = screen.make_swapchain(&self.device, &mut self.gpu, fourccs, ask) {
            screen.wanted.mode = before;
            if let Some(previous) = before {
                screen.refresh_policy.set_configured(previous);
            }
            return Err(error);
        }
        Ok(())
    }

    /// Whether an output's connector and CRTC let its refresh rate follow
    /// what is drawn.
    pub fn has_variable_refresh_rate(&self, output: &Output) -> bool {
        self.screen(output).is_some_and(|screen| {
            screen.connector.vrr_capable() && screen.crtc.props.get("VRR_ENABLED").is_some()
        })
    }

    /// Lets an output's refresh rate follow what is drawn from its next
    /// frame on, or not. False when it cannot.
    pub fn use_variable_refresh_rate(&mut self, output: &Output, on: bool) -> bool {
        if on && !self.has_variable_refresh_rate(output) {
            return false;
        }
        let Some(screen) = self.screen_mut(output) else {
            return false;
        };
        screen.wanted.vrr = on;
        true
    }

    /// Whether an output shows 10 bits a color channel; none where it
    /// cannot.
    pub fn ten_bit(&self, output: &Output) -> Option<bool> {
        self.screen(output)?.ten_bit
    }

    /// Shows 10 bits a color channel on an output, or 8, the link to its
    /// display held to 8 as well.
    pub fn set_ten_bit(&mut self, output: &Output, on: bool) -> anyhow::Result<()> {
        if !self.session.is_active() {
            return Err(anyhow!("the displays are with another session"));
        }
        let index = self
            .screens
            .iter()
            .position(|screen| screen.output == *output)
            .ok_or_else(|| anyhow!("{} is gone", output.name()))?;
        let screen = &mut self.screens[index];
        if screen.ten_bit.is_none() {
            return Err(anyhow!("{} cannot show 10 bits a channel", output.name()));
        }
        if !on && screen.hdr_on() {
            return Err(anyhow!("{} shows HDR, which needs 10 bits", output.name()));
        }
        let wanted: &[u32] = if on {
            &TEN_BIT_FORMATS[..2]
        } else {
            &EIGHT_BIT_FORMATS
        };
        if !screen
            .fourcc()
            .is_some_and(|fourcc| wanted.contains(&fourcc))
        {
            screen
                .make_swapchain(&self.device, &mut self.gpu, wanted, true)
                .map_err(|_| {
                    anyhow!(
                        "{} cannot be shown in {} bits a channel",
                        output.name(),
                        if on { 10 } else { 8 }
                    )
                })?;
        }
        screen.ten_bit = Some(on);
        if let Some((low, high)) = screen
            .connector
            .props
            .get("max bpc")
            .and_then(kms::Prop::range)
        {
            screen.wanted.max_bpc = Some(if on { high } else { 8.clamp(low, high) });
        }
        Ok(())
    }

    pub fn target(&self, output: &Output) -> Target {
        self.screen(output)
            .map_or(Target::SDR, |screen| screen.target)
    }

    /// Whether an output shows HDR; none where it cannot.
    pub fn hdr(&self, output: &Output) -> Option<bool> {
        self.screen(output)?.hdr.as_ref().map(|hdr| hdr.on)
    }

    /// The peak an output in HDR is drawn up to, in cd/m², the one it is
    /// drawn up to without one set, and whether its EDID gives that; none
    /// where it cannot show HDR.
    pub fn hdr_peak(&self, output: &Output) -> Option<(f64, f64, bool)> {
        let hdr = self.screen(output)?.hdr.as_ref()?;
        Some((hdr.levels().1, hdr.info.peak, hdr.info.peak_said))
    }

    /// How much of its light an output in HDR shows, from 0 to 1; none
    /// where it cannot show HDR.
    pub fn picture_brightness(&self, output: &Output) -> Option<f64> {
        Some(self.screen(output)?.hdr.as_ref()?.picture)
    }

    /// Dims the picture of an output in HDR to `level` of its light.
    pub fn set_picture_brightness(&mut self, output: &Output, level: f64) -> anyhow::Result<()> {
        let warmth = self.warmth;
        let screen = self
            .screen_mut(output)
            .ok_or_else(|| anyhow!("{} is gone", output.name()))?;
        let Some(hdr) = &mut screen.hdr else {
            return Err(anyhow!("{} cannot show HDR", output.name()));
        };
        hdr.picture = level.clamp(0.0, 1.0);
        if screen.hdr_on() {
            shade(screen, warmth);
            self.wake();
        }
        Ok(())
    }

    /// Switches an output to HDR, 10 bits a channel and all, or back. A
    /// modeset.
    pub fn set_hdr(&mut self, output: &Output, on: bool) -> anyhow::Result<()> {
        if !self.session.is_active() {
            return Err(anyhow!("the displays are with another session"));
        }
        let index = self
            .screens
            .iter()
            .position(|screen| screen.output == *output)
            .ok_or_else(|| anyhow!("{} is gone", output.name()))?;
        if self.screens[index].hdr.is_none() {
            return Err(anyhow!("{} cannot show HDR", output.name()));
        }
        if on {
            self.set_ten_bit(output, true)?;
        }
        let screen = &mut self.screens[index];
        if let Some(hdr) = &mut screen.hdr {
            hdr.on = on;
        }
        signal_hdr(screen);
        screen.retarget(self.sdr_white);
        shade(screen, self.warmth);
        Ok(())
    }

    /// Where SDR white sits on the outputs in HDR, in cd/m², and the peak
    /// each is drawn up to in place of its EDID's, as `peak` has it.
    pub fn set_hdr_levels(&mut self, sdr_white: f64, peak: impl Fn(&Output) -> Option<f64>) {
        self.sdr_white = sdr_white;
        for screen in &mut self.screens {
            let wanted = peak(&screen.output);
            let Some(hdr) = &mut screen.hdr else {
                continue;
            };
            hdr.peak = wanted;
            screen.retarget(sdr_white);
            if screen.hdr_on() {
                shade(screen, self.warmth);
            }
        }
    }
}

/// Takes the signal as whoever had the display last left it, so that going
/// between the login screen and a session does not blank it: HDR stays HDR
/// where it is shown at 10 bits, else goes back to SDR. The display is
/// shaded at `warmth`.
pub(super) fn adopt(screen: &mut Screen, sdr_white: f64, warmth: f64) {
    let signalled = signal::signalled(&screen.connector);
    let shown = signalled && screen.ten_bit == Some(true);
    if let Some(hdr) = &mut screen.hdr {
        hdr.on = shown;
    }
    if signalled || screen.hdr_on() {
        signal_hdr(screen);
    }
    screen.retarget(sdr_white);
    shade(screen, warmth);
}

fn signal_hdr(screen: &mut Screen) {
    let on = screen.hdr.as_ref().filter(|hdr| hdr.on);
    screen.wanted.colorspace = signal::colorspace(&screen.connector, on.is_some());
    screen.wanted.metadata = on.map(|hdr| signal::metadata(&hdr.info));
}

fn shade(screen: &mut Screen, kelvin: f64) -> bool {
    if screen.crtc.props.get("GAMMA_LUT").is_none() {
        return false;
    }
    if let Some(hdr) = screen.hdr.as_ref().filter(|hdr| hdr.on) {
        let gains = night_light::gains(kelvin).map(|gain| gain * hdr.picture);
        let lut = signal::pq_lut(&screen.crtc, hdr.levels(), gains);
        let shaded = lut.is_some();
        screen.wanted.lut = lut;
        return shaded;
    }
    if let Some(ramps) = &screen.gamma {
        screen.wanted.lut = Some(signal::ramps_lut(ramps));
        return true;
    }
    let size = screen.crtc.gamma_length as usize;
    // At no warmth the picture goes through as it is.
    screen.wanted.lut = (size > 0 && kelvin < f64::from(night_light::NEUTRAL))
        .then(|| signal::ramps_lut(&night_light::ramps(kelvin, size)));
    true
}
