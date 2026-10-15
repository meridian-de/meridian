//! Night light: the displays shown warmer, all the time or from one hour of
//! the day to another, fading in and out over half an hour, through each
//! display's gamma ramp so that it costs no drawing. A change moves to the
//! new warmth on a spring instead of snapping immediately, like the wallpaper.

use std::time::{Duration, Instant};

use smithay::reexports::calloop::timer::{TimeoutAction, Timer};

use crate::{
    animation::{Animated, Spring},
    settings::NightLight,
    state::State,
};

/// The warmth displays show as they are, in kelvin.
pub const NEUTRAL: u32 = 6500;
/// How often the warmth the hour asks for is looked at again.
pub const EVERY: Duration = Duration::from_mins(1);
const FADE_HOURS: f64 = 0.5;
const STEP: Duration = Duration::from_millis(33);

/// How far into the night `hour`, 0 to 24 with fractions, is as the
/// settings have it: 0 by day, 1 by night.
pub fn nightness(settings: &NightLight, hour: f64) -> f64 {
    if !settings.enabled {
        return 0.0;
    }
    let (from, to) = (settings.from % 24, settings.to % 24);
    if !settings.scheduled || from == to {
        return 1.0;
    }
    let (from, to) = (f64::from(from), f64::from(to));
    let night = (to - from).rem_euclid(24.0);
    let into = (hour - from).rem_euclid(24.0);
    if into < night {
        (into / FADE_HOURS).min(1.0)
    } else {
        (1.0 - (into - night) / FADE_HOURS).max(0.0)
    }
}

/// The warmth to show `nightness` into the night.
pub fn warmth(settings: &NightLight, nightness: f64) -> f64 {
    let neutral = f64::from(NEUTRAL);
    neutral - (neutral - f64::from(settings.temperature)) * nightness
}

/// How much of red, green and blue a display shows at a warmth, of what it
/// shows at [`NEUTRAL`], after the usual fit of the color of a black body.
pub fn gains(kelvin: f64) -> [f64; 3] {
    let color = |kelvin: f64| {
        let t = (kelvin / 100.0).clamp(10.0, 400.0);
        let red = if t <= 66.0 {
            255.0
        } else {
            329.698_727_446 * (t - 60.0).powf(-0.133_204_759_2)
        };
        let green = if t <= 66.0 {
            99.470_802_586_1 * t.ln() - 161.119_568_166_1
        } else {
            288.122_169_528_3 * (t - 60.0).powf(-0.075_514_849_2)
        };
        let blue = if t >= 66.0 {
            255.0
        } else if t <= 19.0 {
            0.0
        } else {
            138.517_731_223_1 * (t - 10.0).ln() - 305.044_792_730_7
        };
        [red, green, blue].map(|channel| channel.clamp(0.0, 255.0))
    };
    let (shown, neutral) = (color(kelvin), color(f64::from(NEUTRAL)));
    [0, 1, 2].map(|channel| (shown[channel] / neutral[channel]).min(1.0))
}

/// A gamma ramp of `size` entries for each of red, green and blue.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "used by the display backend, which returns with Meridian's own KMS path"
    )
)]
pub fn ramps(kelvin: f64, size: usize) -> [Vec<u16>; 3] {
    let last = size.saturating_sub(1).max(1) as f64;
    gains(kelvin).map(|gain| {
        (0..size)
            .map(|entry| (entry as f64 / last * gain * 65535.0).round() as u16)
            .collect()
    })
}

/// The warmth shown, and where it goes.
#[derive(Debug)]
pub struct Warmth {
    pub shown: f64,
    going: Animated,
    moving: bool,
}

impl Default for Warmth {
    fn default() -> Self {
        let neutral = f64::from(NEUTRAL);
        Self {
            shown: neutral,
            going: Animated::at(neutral),
            moving: false,
        }
    }
}

impl State {
    pub(crate) fn follow_night_light(&mut self) {
        let hour = glib::DateTime::now_local().map_or(12.0, |now| {
            f64::from(now.hour()) + f64::from(now.minute()) / 60.0
        });
        let settings = self.shell.desktop.night_light;
        let target = warmth(&settings, nightness(&settings, hour));
        let spring = self.shell.desktop.animations.spring(Spring::SLOW);
        let warmth = &mut self.shell.warmth;
        if (target - warmth.going.target()).abs() < 1.0 {
            return;
        }
        warmth.going = warmth.going.toward(target, spring, Instant::now());
        if warmth.moving {
            return;
        }
        warmth.moving = true;
        let started = self
            .loop_handle
            .insert_source(Timer::immediate(), |_, (), state| {
                if state.step_night_light() {
                    TimeoutAction::ToDuration(STEP)
                } else {
                    TimeoutAction::Drop
                }
            });
        if let Err(error) = started {
            tracing::warn!("night light cannot change: {error}");
            self.shell.warmth.moving = false;
        }
    }

    fn step_night_light(&mut self) -> bool {
        let warmth = &mut self.shell.warmth;
        let now = Instant::now();
        warmth.shown = warmth.going.value(now);
        warmth.moving = !warmth.going.done(now);
        let (shown, moving) = (warmth.shown, warmth.moving);
        self.backend.set_warmth(shown);
        moving
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scheduled(from: u32, to: u32) -> NightLight {
        NightLight {
            enabled: true,
            scheduled: true,
            from,
            to,
            ..NightLight::default()
        }
    }

    #[test]
    fn neutral_is_every_channel_whole() {
        let gains = gains(f64::from(NEUTRAL));
        assert!(
            gains.iter().all(|gain| (gain - 1.0).abs() < 1e-9),
            "{gains:?}"
        );
    }

    #[test]
    fn warmer_takes_blue_first_then_green() {
        let [red, green, blue] = gains(4000.0);
        assert!((red - 1.0).abs() < 1e-9);
        assert!(blue < green && green < 1.0, "{green} {blue}");
    }

    #[test]
    fn a_night_across_midnight_fades_in_and_out() {
        let settings = scheduled(20, 6);
        assert!((nightness(&settings, 12.0) - 0.0).abs() < 1e-9);
        assert!((nightness(&settings, 20.25) - 0.5).abs() < 1e-9);
        assert!((nightness(&settings, 2.0) - 1.0).abs() < 1e-9);
        assert!((nightness(&settings, 6.25) - 0.5).abs() < 1e-9);
        assert!((nightness(&settings, 7.0) - 0.0).abs() < 1e-9);
    }

    #[test]
    fn unscheduled_it_is_night_all_day() {
        let settings = NightLight {
            scheduled: false,
            ..scheduled(20, 6)
        };
        assert!((nightness(&settings, 12.0) - 1.0).abs() < 1e-9);
        assert!((warmth(&settings, 1.0) - f64::from(settings.temperature)).abs() < 1e-9);
    }

    #[test]
    fn a_ramp_runs_from_black_to_the_channels_gain() {
        let [red, _, blue] = ramps(4000.0, 256);
        assert_eq!((red[0], red[255]), (0, 65535));
        assert!(blue[255] < 65535 && blue[128] < blue[255]);
    }
}
