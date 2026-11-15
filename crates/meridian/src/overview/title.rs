//! The selected window's title, set in a pill.

use meridian_text::Font;

use crate::{
    geometry::{Logical, Size},
    scene::Id,
    typeset::{Text, Typesetter, one_line},
};

/// The title's pill: text inset, how far below the window, how wide at most.
pub const TITLE_PAD_X: f64 = 12.0;
pub const TITLE_PAD_Y: f64 = 6.0;
pub const TITLE_BELOW: f64 = 10.0;
/// Premultiplied.
pub const TITLE_PILL: [f32; 4] = [0.0, 0.0, 0.0, 0.6];
const TITLE_MAX_WIDTH: f64 = 360.0;

/// The selected window's title, set in a pill.
#[derive(Debug)]
pub struct Title {
    /// The text alone; the GPU paints the pill under it, if any.
    pub text: Text,
    /// Premultiplied.
    pub ink: [f32; 4],
    pub size: Size<i32, Logical>,
    pub pill: Id,
}

pub(crate) const WHITE_INK: [f32; 4] = [1.0, 1.0, 1.0, 1.0];
pub(crate) const DARK_INK: [f32; 4] = [0.11, 0.11, 0.125, 1.0];

pub(crate) fn set_title(typesetter: &Typesetter, title: &str, font: &Font, ink: [f32; 4]) -> Title {
    let text = typesetter.set(
        &one_line(title),
        font,
        Some(TITLE_MAX_WIDTH - 2.0 * TITLE_PAD_X),
    );
    let width = (text.size.w + 2.0 * TITLE_PAD_X).ceil() as i32;
    let height = (text.size.h + 2.0 * TITLE_PAD_Y).ceil() as i32;
    Title {
        text,
        ink,
        size: (width, height).into(),
        pill: Id::new(),
    }
}
