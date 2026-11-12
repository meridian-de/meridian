//! Glass: parts of surfaces that what is behind them shows through,
//! blurred, as through a pane of frosted glass. Meridian's own
//! components set theirs on their canvases; apps asking for what is behind
//! them blurred, over ext-background-effect, get plain panes of it. The
//! renderer draws both.

use meridian_style::{Choices, Scheme, Style, Tier};
use wayland_server::{Resource, protocol::wl_surface::WlSurface};

use crate::{
    background_effect::blur_region_of,
    compositor::{RectangleKind, RegionAttributes, with_states},
    geometry::{Logical, Rectangle, Size},
    scene,
    state::State,
};
/// How many times what is behind is halved at most: the blur reaches about
/// twice as many pixels as it ends up smaller.
pub const MOST_FROST: u32 = 6;
const DEFAULT_FROST: u32 = 4;

/// The look of a card the shell draws, with glass and without, in
/// Meridian's style, for what Meridian draws itself.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CardGlass {
    /// Premultiplied.
    pub tint: [f32; 4],
    /// Premultiplied: its rim all round.
    pub rim: [f32; 4],
    /// Premultiplied: the tint of a part on it selected, its text's color
    /// at 0.1.
    pub selected: [f32; 4],
    pub contrast: Contrast,
    /// Without glass: the card, and its rim.
    pub plain: [f32; 4],
    pub plain_rim: [f32; 4],
    /// Premultiplied: the tint of glass across all of an output.
    pub backdrop: [f32; 4],
}

impl CardGlass {
    pub fn of(dark: bool) -> Self {
        Self::in_style(&Style::new(Choices {
            scheme: if dark { Scheme::Dark } else { Scheme::Light },
            ..Choices::default()
        }))
    }

    /// As [`CardGlass::of`] the look's style, its tints mixed with the
    /// accent as far as the look has them.
    pub fn for_look(look: &crate::settings::Look) -> Self {
        Self::in_style(&Style::new(Choices {
            scheme: if look.dark {
                Scheme::Dark
            } else {
                Scheme::Light
            },
            accent: look.accent,
            glass_tint: look.glass_tint,
            ..Choices::default()
        }))
    }

    fn in_style(style: &Style) -> Self {
        let card = style.glass(Tier::Card);
        Self {
            tint: premultiplied(card.fill),
            rim: premultiplied(card.rim),
            selected: premultiplied(meridian_style::alpha(card.foreground, 0.1)),
            contrast: if card.dark_content {
                Contrast::Light
            } else {
                Contrast::Dark
            },
            plain: style.card.background,
            plain_rim: style.card.rim,
            backdrop: premultiplied(style.glass(Tier::Backdrop).fill),
        }
    }

    /// The glass across all of an output of `size`, blurred the most.
    pub fn across(&self, size: Size<i32, Logical>) -> Glass {
        Glass {
            frost: MOST_FROST,
            ..self.under(size, 0)
        }
    }

    /// The glass under a card of `size` rounded by `radius`.
    pub fn under(&self, size: Size<i32, Logical>, radius: i32) -> Glass {
        Glass {
            shapes: vec![Shape {
                rect: Rectangle::from_size(size),
                radii: [radius; 4],
                opacity: 1.0,
            }],
            contrast: self.contrast,
            ..Glass::default()
        }
    }
}

fn premultiplied([red, green, blue, alpha]: meridian_style::Color) -> [f32; 4] {
    [red * alpha, green * alpha, blue * alpha, alpha]
}

/// What shows through glass is kept within reach of what goes over it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Contrast {
    #[default]
    None,
    /// Light content goes over it: what shows through is kept dark enough.
    Dark,
    /// Dark content goes over it: what shows through is kept light enough.
    Light,
}

/// A rounded rectangle of glass, in the surface's coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shape {
    pub rect: Rectangle<i32, Logical>,
    /// Top left, top right, bottom right, bottom left. A negative one
    /// flares out past the side along the edge above or below it.
    pub radii: [i32; 4],
    /// Below 1, what is behind shows through the blur too.
    pub opacity: f32,
}

/// The glass of a surface.
#[derive(Debug, Clone, PartialEq)]
pub struct Glass {
    pub shapes: Vec<Shape>,
    pub contrast: Contrast,
    /// From 1 to [`MOST_FROST`].
    pub frost: u32,
}

impl Default for Glass {
    fn default() -> Self {
        Self {
            shapes: Vec::new(),
            contrast: Contrast::None,
            frost: DEFAULT_FROST,
        }
    }
}

/// The glass a surface shows, if any of it is: the region it asked to have
/// blurred behind it.
pub fn glass_of(surface: &WlSurface) -> Option<Glass> {
    with_states(surface, |states| {
        let size = scene::view_of(states)?.dst;
        let shapes = blurred(&blur_region_of(states)?, size);
        (!shapes.is_empty()).then(|| Glass {
            shapes,
            ..Glass::default()
        })
    })
}

/// The glass a picture of a surface keeps as it shows last: the surface's
/// own, or its canvas' panes, whose look the first of them gives.
pub fn pictured_glass(surface: &WlSurface) -> Option<Glass> {
    glass_of(surface).or_else(|| {
        with_states(surface, |states| {
            crate::canvas::with_canvas(states, |canvas| {
                let first = canvas.model.glass.first()?;
                Some(Glass {
                    shapes: canvas.model.glass.iter().map(|pane| pane.shape).collect(),
                    contrast: first.contrast,
                    frost: first.frost,
                })
            })
            .flatten()
        })
    })
}

fn blurred(region: &RegionAttributes, size: Size<i32, Logical>) -> Vec<Shape> {
    let mut rects: Vec<Rectangle<i32, Logical>> = Vec::new();
    for &(kind, rect) in &region.rects {
        match kind {
            RectangleKind::Add => rects.push(rect),
            RectangleKind::Subtract => {
                rects = rects
                    .into_iter()
                    .flat_map(|kept| kept.subtract_rect(rect))
                    .collect();
            }
        }
    }
    let surface = Rectangle::from_size(size);
    rects
        .into_iter()
        .filter_map(|rect| rect.intersection(surface))
        .filter(|rect| !rect.is_empty())
        .map(|rect| Shape {
            rect,
            radii: [0; 4],
            opacity: 1.0,
        })
        .collect()
}

impl State {
    pub(crate) fn glaze(&mut self, surface: &WlSurface) {
        self.shell.glazed.retain(Resource::is_alive);
        if !self.shell.glazed.contains(surface) {
            self.shell.glazed.push(surface.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Look;

    #[test]
    fn the_accent_is_laid_over_glass_s_tint_but_not_its_rims() {
        let mut look = Look {
            dark: true,
            accent: 0x1f9e7a,
            ..Look::default()
        };
        assert_eq!(CardGlass::for_look(&look), CardGlass::of(true));
        look.glass_tint = meridian_accent::glass_tint(1.0);
        let (plain, tinted) = (CardGlass::of(true), CardGlass::for_look(&look));
        for (plain, tinted) in [(plain.tint, tinted.tint), (plain.backdrop, tinted.backdrop)] {
            assert!(tinted[3] > plain[3] && tinted[3] < plain[3] + 0.2);
            assert!(tinted[1] > tinted[0] && tinted[1] > plain[1]);
        }
        assert_eq!(plain.rim.map(f32::to_bits), tinted.rim.map(f32::to_bits));
        assert_eq!(
            plain.plain.map(f32::to_bits),
            tinted.plain.map(f32::to_bits)
        );
    }
}
