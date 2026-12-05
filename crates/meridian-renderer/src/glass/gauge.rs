//! How light what is behind part of a canvas is, for a bar with no plate
//! to draw its text light or dark over, or the color along the top of a
//! window, for a bar to take: what is there drawn again on its own where
//! it changed, halved on the GPU down to a few texels, and read back once
//! the GPU is done with it, never waited for.

use std::time::{Duration, Instant};

use meridian_vulkan::{Readback, Region, Renderer, VulkanError};

use super::backdrop::Backdrop;
use crate::{
    OutputElement,
    geometry::{Physical, Rectangle},
};

/// What is behind is read at most this often while it keeps changing; the
/// last change is read once this is over.
const EVERY: Duration = Duration::from_millis(100);
/// It is halved until its longest side is this many texels or fewer: few
/// to read, each from little enough around it that a bright edge stays
/// apart from the dark beside it.
const TEXELS: i32 = 32;
/// How far the lightness moves, of 255, before it is told again.
const STEP: u8 = 13;

/// What a gauge makes of what it reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Measure {
    /// How light it is, the same in all three channels.
    Light,
    /// The color most of it is, told whenever it changes at all: a bar
    /// filled with it has to meet what it is taken from without a seam.
    Tint,
}

#[derive(Debug)]
pub struct Gauge {
    measure: Measure,
    backdrop: Backdrop,
    reading: Option<Readback>,
    read_at: Option<Instant>,
    /// What is there changed since it was last read.
    stale: bool,
    told: Option<[u8; 3]>,
}

impl Gauge {
    /// A gauge taking `measure` of what is behind `area`.
    ///
    /// # Errors
    /// When the GPU has no memory for its pictures.
    pub fn new(
        renderer: &mut Renderer,
        area: Rectangle<i32, Physical>,
        measure: Measure,
    ) -> Result<Self, VulkanError> {
        Ok(Self {
            measure,
            backdrop: Backdrop::halved(renderer, area, halvings(area))?,
            reading: None,
            read_at: None,
            stale: true,
            told: None,
        })
    }

    pub fn area(&self) -> Rectangle<i32, Physical> {
        self.backdrop.area
    }

    /// Draws what changed of what is `below`, takes up a reading the GPU
    /// is done with, and starts another once what is there changed and
    /// none ran lately: what to tell, when it moved far enough.
    pub fn measure(
        &mut self,
        renderer: &mut Renderer,
        below: &[OutputElement],
        clear: [f32; 4],
        now: Instant,
    ) -> Option<[u8; 3]> {
        if renderer.device_lost() {
            self.reading = None;
            return None;
        }
        let area = self.backdrop.area;
        match self.backdrop.update(renderer, below, area, clear) {
            Ok(changed) => self.stale |= changed,
            Err(error) => {
                if !error.is_device_lost() {
                    tracing::warn!("cannot draw what is behind a gauge: {error}");
                }
                return None;
            }
        }
        let mut told = None;
        if let Some(reading) = self
            .reading
            .take_if(|reading| reading.ready().unwrap_or(true))
        {
            match reading.halves() {
                Ok(texels) => {
                    let (read, step) = match self.measure {
                        Measure::Light => ([lightness(&texels); 3], STEP),
                        Measure::Tint => (tint(&texels), 1),
                    };
                    let moved = |was: [u8; 3]| {
                        was.iter()
                            .zip(read)
                            .any(|(was, read)| was.abs_diff(read) >= step)
                    };
                    if self.told.is_none_or(moved) {
                        self.told = Some(read);
                        told = Some(read);
                    }
                }
                Err(error) if !error.is_device_lost() => {
                    tracing::warn!("cannot read what is behind a gauge: {error}");
                }
                Err(_) => return None,
            }
        }
        if self.stale && self.reading.is_none() && self.read_at.is_none_or(|at| now >= at + EVERY) {
            let smallest = self.backdrop.smallest();
            let (width, height) = smallest.size();
            let region = Region {
                x: 0,
                y: 0,
                width,
                height,
            };
            match renderer.read_halves(smallest, region) {
                Ok(reading) => {
                    self.reading = Some(reading);
                    self.read_at = Some(now);
                    self.stale = false;
                }
                Err(error) if !error.is_device_lost() => {
                    tracing::warn!("cannot read what is behind a gauge: {error}");
                }
                Err(_) => {}
            }
        }
        told
    }

    /// When it wants a frame: the next while a reading runs, and once its
    /// while is over when what is behind changed since it was read.
    pub fn due(&self) -> Option<Instant> {
        if self.reading.is_some() {
            return self.read_at;
        }
        self.stale
            .then(|| self.read_at.map(|at| at + EVERY))
            .flatten()
    }
}

fn halvings(area: Rectangle<i32, Physical>) -> u32 {
    let mut longest = area.size.w.max(area.size.h).max(1);
    let mut times = 0;
    while longest > TEXELS {
        longest = (longest + 1) / 2;
        times += 1;
    }
    times.max(1)
}

fn luminance([red, green, blue, _]: [f32; 4]) -> f32 {
    0.2126 * red + 0.7152 * green + 0.0722 * blue
}

/// The mean lightness of `texels`, RGBA in light, as the eye judges it:
/// each one's luminance taken back to the curve displays encode with, and
/// those averaged, so that a thin bright edge does not outweigh the dark
/// most of it is.
fn lightness(texels: &[[f32; 4]]) -> u8 {
    if texels.is_empty() {
        return 0;
    }
    let sum: f32 = texels
        .iter()
        .map(|&texel| luminance(texel).clamp(0.0, 1.0).powf(1.0 / 2.2))
        .sum();
    let mean = sum / texels.len() as f32;
    (mean * 255.0).round() as u8
}

fn tint(texels: &[[f32; 4]]) -> [u8; 3] {
    let mut sorted = texels.to_vec();
    sorted.sort_by(|a, b| luminance(*a).total_cmp(&luminance(*b)));
    let Some(&[red, green, blue, _]) = sorted.get(sorted.len() / 2) else {
        return [0; 3];
    };
    [red, green, blue].map(encoded)
}

fn encoded(light: f32) -> u8 {
    let encoded = light.clamp(0.0, 1.0).powf(1.0 / 2.2);
    (encoded * 255.0).round() as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wide_bar_is_halved_down_to_a_few_texels() {
        let bar = Rectangle::new((0, 0).into(), (1200, 120).into());
        assert_eq!(halvings(bar), 6);
        let small = Rectangle::new((0, 0).into(), (4, 4).into());
        assert_eq!(halvings(small), 1);
    }

    #[test]
    fn mid_grey_in_light_is_judged_about_half_as_light_as_white() {
        assert_eq!(lightness(&[[1.0; 4]]), 255);
        assert_eq!(lightness(&[[0.0, 0.0, 0.0, 1.0]]), 0);
        let grey = lightness(&[[0.22, 0.22, 0.22, 1.0]]);
        assert!((120..=136).contains(&grey), "{grey}");
        let half = lightness(&[[0.0, 0.0, 0.0, 1.0], [1.0; 4]]);
        assert_eq!(half, 128, "black beside white");
    }

    #[test]
    fn a_header_s_tint_is_its_own_colour_past_what_is_on_it() {
        // #242424 in light, a white title and a blue button among it.
        let header = [0.0134, 0.0134, 0.0134, 1.0];
        let mut texels = vec![header; 7];
        texels.push([1.0; 4]);
        texels.push([0.0, 0.1, 0.9, 1.0]);
        assert_eq!(tint(&texels), [36, 36, 36]);
        assert_eq!(tint(&[]), [0, 0, 0]);
    }
}
