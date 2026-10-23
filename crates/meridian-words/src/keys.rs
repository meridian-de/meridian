//! Where a layout's letter keys are.

use std::collections::HashMap;

use unicode_normalization::UnicodeNormalization;

/// A point, in whatever units the keys are placed in.
pub type Point = (f32, f32);

/// The middles of a layout's letter keys and how wide a key is, in any
/// units the glides over them are in too.
#[derive(Debug, Clone, Default)]
pub struct Keys {
    centres: HashMap<char, Point>,
    width: f32,
}

impl Keys {
    pub fn new(width: f32) -> Self {
        Self {
            centres: HashMap::new(),
            width: width.max(f32::EPSILON),
        }
    }

    /// Places the key typing `letter`, in either case, with its middle at
    /// `centre`.
    pub fn place(&mut self, letter: char, centre: Point) {
        for lower in letter.to_lowercase() {
            self.centres.insert(lower, centre);
        }
    }

    pub fn width(&self) -> f32 {
        self.width
    }

    /// The middle of the key typing `letter`, or the one for the letter
    /// without its accent where there is no key for it.
    pub fn centre(&self, letter: char) -> Option<Point> {
        let lower = letter.to_lowercase().next()?;
        self.centres.get(&lower).copied().or_else(|| {
            let base = lower.nfd().next()?;
            self.centres.get(&base).copied()
        })
    }

    pub(crate) fn near(&self, at: Point, reach: f32) -> Vec<char> {
        let most = reach * self.width;
        self.centres
            .iter()
            .filter(|&(_, &centre)| distance(centre, at) <= most)
            .map(|(&letter, _)| letter)
            .collect()
    }
}

pub(crate) fn distance(one: Point, other: Point) -> f32 {
    (one.0 - other.0).hypot(one.1 - other.1)
}
