//! Glass: what is behind a pane drawn again on its own, as far out as the
//! blur reaches, blurred, and shown under the pane cut to its shape.

pub mod backdrop;
pub mod chain;
pub mod gauge;
pub mod pane;

pub use self::pane::{Contrast, Placed, Shape};
use crate::geometry::{Physical, Rectangle};

/// What is behind is drawn this much further out than the blur reaches, so
/// that glass growing a little, as a dock does while its icons grow, keeps
/// what it has.
pub const SLACK: i32 = 32;
const CLEAREST: f64 = 3.0;
const MIN_HALVINGS: f64 = 0.45;

/// How far around it what is behind glass is blurred into it, in output
/// pixels.
pub fn reach(halvings: u32) -> i32 {
    2 << halvings
}

/// How many times what is behind glass of `frost` is halved, and how far
/// each pass spreads, as clear as `clarity`, from 0 to 1, has it: the blur
/// loses up to `CLEAREST` halvings, and a part of one by spreading less, so
/// that it thins out smoothly.
pub fn thinned(frost: u32, clarity: f64) -> (u32, f32) {
    let halvings = (f64::from(frost) - CLEAREST * clarity.clamp(0.0, 1.0)).max(MIN_HALVINGS);
    let whole = halvings.ceil().max(1.0);
    (whole as u32, 2f64.powf(halvings - whole) as f32)
}

pub fn grown(rect: Rectangle<i32, Physical>, by: i32) -> Rectangle<i32, Physical> {
    Rectangle::new(
        (rect.loc.x - by, rect.loc.y - by).into(),
        (rect.size.w + 2 * by, rect.size.h + 2 * by).into(),
    )
}

/// An area at least as large, whole times as wide and high as unit where
/// that fits within limit, about the same middle.
pub fn evened(
    area: Rectangle<i32, Physical>,
    unit: i32,
    limit: Rectangle<i32, Physical>,
) -> Rectangle<i32, Physical> {
    let span = |start: i32, size: i32, low: i32, length: i32| {
        let wanted = ((size + unit - 1) / unit * unit).min(length);
        let start = (start - (wanted - size) / 2).clamp(low, low + length - wanted);
        (start, wanted)
    };
    let (x, w) = span(area.loc.x, area.size.w, limit.loc.x, limit.size.w);
    let (y, h) = span(area.loc.y, area.size.h, limit.loc.y, limit.size.h);
    Rectangle::new((x, y).into(), (w, h).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evened_areas_halve_evenly_and_stay_on_the_output() {
        let output = Rectangle::from_size((800, 500).into());
        let area = evened(Rectangle::new((5, 7).into(), (100, 30).into()), 16, output);
        assert_eq!(area.size, (112, 32).into());
        assert!(output.contains_rect(area));

        let at_edge = evened(Rectangle::new((780, 0).into(), (20, 20).into()), 16, output);
        assert_eq!(at_edge, Rectangle::new((768, 0).into(), (32, 32).into()));
    }

    #[test]
    fn clearer_glass_is_halved_fewer_times_and_spreads_less() {
        let near = |(halvings, spread): (u32, f32), wanted: (u32, f32)| {
            halvings == wanted.0 && (spread - wanted.1).abs() < 1e-6
        };
        assert!(near(thinned(4, 0.0), (4, 1.0)));
        assert!(near(thinned(4, 0.5), (3, 2f32.powf(-0.5))));
        assert!(near(thinned(4, 1.0), (1, 1.0)));
        assert!(near(thinned(3, 1.0), (1, 2f32.powf(-0.55))));
        // Never less than one halving at its minimum spread, and no clearer than the clearest.
        assert!(near(thinned(1, 1.0), (1, 2f32.powf(-0.55))));
        assert!(near(thinned(4, 3.0), (1, 1.0)));
    }

    #[test]
    fn an_output_too_small_to_even_takes_all_of_it() {
        let output = Rectangle::from_size((50, 50).into());
        let area = evened(output, 64, output);
        assert_eq!(area, output);
    }
}
