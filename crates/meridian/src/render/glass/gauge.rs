//! How light what is behind part of a canvas is, for a bar with no plate
//! to draw its text light or dark over: what is behind drawn again on its
//! own where it changed, halved on the GPU down to a few texels, and read
//! back once the GPU is done with it, never waited for.

use std::time::{Duration, Instant};

use meridian_vulkan::{Readback, Region, Renderer, VulkanError};

use super::backdrop::Backdrop;
use crate::{
    geometry::{Physical, Rectangle},
    render::OutputElement,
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

#[derive(Debug)]
pub struct Gauge {
    backdrop: Backdrop,
    reading: Option<Readback>,
    read_at: Option<Instant>,
    /// What is behind changed since it was last read.
    stale: bool,
    told: Option<u8>,
}

impl Gauge {
    pub fn new(
        renderer: &mut Renderer,
        area: Rectangle<i32, Physical>,
    ) -> Result<Self, VulkanError> {
        Ok(Self {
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
    /// is done with, and starts another once what is behind changed and
    /// none ran lately: the lightness to tell, when it moved far enough.
    pub fn measure(
        &mut self,
        renderer: &mut Renderer,
        below: &[OutputElement],
        clear: [f32; 4],
        now: Instant,
    ) -> Option<u8> {
        match self.backdrop.update(renderer, below, clear) {
            Ok(changed) => self.stale |= changed,
            Err(error) => {
                tracing::warn!("cannot draw what is behind a gauge: {error}");
                return None;
            }
        }
        let mut told = None;
        if let Some(reading) = self
            .reading
            .take_if(|reading| reading.ready().unwrap_or(true))
        {
            match reading.rgba() {
                Ok(pixels) => {
                    let light = lightness(&pixels);
                    if self.told.is_none_or(|was| was.abs_diff(light) >= STEP) {
                        self.told = Some(light);
                        told = Some(light);
                    }
                }
                Err(error) => tracing::warn!("cannot read what is behind a gauge: {error}"),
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
            match renderer.read(smallest, region) {
                Ok(reading) => {
                    self.reading = Some(reading);
                    self.read_at = Some(now);
                    self.stale = false;
                }
                Err(error) => tracing::warn!("cannot read what is behind a gauge: {error}"),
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

/// The mean lightness of `pixels`, RGBA in light, as the eye judges it:
/// each one's luminance taken back to the curve displays encode with, and
/// those averaged, so that a thin bright edge does not outweigh the dark
/// most of it is.
fn lightness(pixels: &[u8]) -> u8 {
    let (sum, count) = pixels
        .chunks_exact(4)
        .fold((0.0, 0_u32), |(sum, count), pixel| {
            let [red, green, blue] = [pixel[0], pixel[1], pixel[2]].map(f64::from);
            let luminance = (0.2126 * red + 0.7152 * green + 0.0722 * blue) / 255.0;
            (sum + luminance.clamp(0.0, 1.0).powf(1.0 / 2.2), count + 1)
        });
    if count == 0 {
        return 0;
    }
    (sum / f64::from(count) * 255.0).round() as u8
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
        assert_eq!(lightness(&[255, 255, 255, 255]), 255);
        assert_eq!(lightness(&[0, 0, 0, 255]), 0);
        let grey = lightness(&[56, 56, 56, 255]);
        assert!((120..=136).contains(&grey), "{grey}");
        let half = lightness(&[0, 0, 0, 255, 255, 255, 255, 255]);
        assert_eq!(half, 128, "black beside white");
    }
}
