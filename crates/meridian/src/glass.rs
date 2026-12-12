//! Glass: parts of surfaces that what is behind them shows through,
//! blurred, as through a pane of frosted glass. Meridian's own
//! components set theirs on their canvases; apps asking for what is behind
//! them blurred, over ext-background-effect, get plain panes of it. The
//! renderer draws both.

use std::cell::Cell;

use meridian_style::{Choices, Scheme, Style, Tier};
use wayland_server::{Resource, protocol::wl_surface::WlSurface};

use crate::{
    background_effect::blur_region_of,
    compositor::{RegionAttributes, with_states},
    geometry::{Logical, Rectangle, Size},
    scene,
    state::State,
};

pub use crate::render::glass::{Contrast, Shape};

/// How many times what is behind is halved at most: the blur reaches about
/// twice as many pixels as it ends up smaller.
pub const MAX_FROST: u32 = 6;
const DEFAULT_FROST: u32 = 4;
// Caps client blur panes per surface to bound per-frame glass elements and draws.
pub(crate) const MAX_BLUR_SHAPES: usize = 32;

/// The look of a card the shell draws, with glass and without, in
/// Meridian's style, for what Meridian draws itself.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CardGlass {
    /// Premultiplied.
    pub tint: [f32; 4],
    /// Premultiplied: the tint of a part on it selected, its text's color
    /// at 0.1, and the rim of a part set into it, as that one.
    pub selected: [f32; 4],
    pub inset_rim: [f32; 4],
    /// What is drawn on it: its text and icons.
    pub ink: [f32; 4],
    pub contrast: Contrast,
    /// Without glass: the card, and its rim.
    pub plain: [f32; 4],
    pub plain_rim: [f32; 4],
    /// Premultiplied: the tint of glass across all of an output.
    pub backdrop: [f32; 4],
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct CardGlassKey {
    dark: bool,
    accent: u32,
    glass_tint: u32,
    surface_tint: u32,
}

thread_local! {
    static CARD_GLASS_CACHE: Cell<Option<(CardGlassKey, CardGlass)>> = const { Cell::new(None) };
}

impl CardGlass {
    pub fn of(dark: bool) -> Self {
        let defaults = Choices::default();
        Self::cached(
            dark,
            defaults.accent,
            defaults.glass_tint,
            defaults.surface_tint,
        )
    }

    /// As [`CardGlass::of`] the look's style, its tints mixed with the
    /// accent as far as the look has them.
    pub fn for_look(look: &crate::settings::Look) -> Self {
        Self::cached(look.dark, look.accent, look.glass_tint, look.surface_tint)
    }

    fn cached(dark: bool, accent: u32, glass_tint: f32, surface_tint: f32) -> Self {
        let key = CardGlassKey {
            dark,
            accent,
            glass_tint: glass_tint.to_bits(),
            surface_tint: surface_tint.to_bits(),
        };
        CARD_GLASS_CACHE.with(|cache| {
            if let Some((cached_key, card)) = cache.get()
                && cached_key == key
            {
                return card;
            }
            let card = Self::in_style(&Style::new(Choices {
                scheme: if dark { Scheme::Dark } else { Scheme::Light },
                accent,
                glass_tint,
                surface_tint,
                ..Choices::default()
            }));
            cache.set(Some((key, card)));
            card
        })
    }

    fn in_style(style: &Style) -> Self {
        let card = style.glass(Tier::Card);
        Self {
            tint: premultiplied(card.fill),
            selected: premultiplied(meridian_style::alpha(card.foreground, 0.1)),
            inset_rim: premultiplied(style.inset().rim),
            ink: card.foreground,
            contrast: if card.dark_content {
                Contrast::Light
            } else {
                Contrast::Dark
            },
            plain: style.overlay.background,
            plain_rim: style.overlay.rim,
            backdrop: premultiplied(style.glass(Tier::Backdrop).fill),
        }
    }

    /// The glass across all of an output of `size`, blurred the most.
    pub fn across(&self, size: Size<i32, Logical>) -> Glass {
        Glass {
            frost: MAX_FROST,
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

pub(crate) fn premultiplied([red, green, blue, alpha]: meridian_style::Color) -> [f32; 4] {
    [red * alpha, green * alpha, blue * alpha, alpha]
}

/// The glass of a surface.
#[derive(Debug, Clone, PartialEq)]
pub struct Glass {
    pub shapes: Vec<Shape>,
    pub contrast: Contrast,
    /// From 1 to [`MAX_FROST`].
    pub frost: u32,
    /// Whether its edges bend what is behind: not those of a region an app
    /// asked to have blurred, which is cut into rectangles that are not
    /// shapes of its own, and whose app asked for a blur alone.
    pub bends: bool,
}

impl Default for Glass {
    fn default() -> Self {
        Self {
            shapes: Vec::new(),
            contrast: Contrast::None,
            frost: DEFAULT_FROST,
            bends: true,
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
            bends: false,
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
                    bends: true,
                })
            })
            .flatten()
        })
    })
}

fn blurred(region: &RegionAttributes, size: Size<i32, Logical>) -> Vec<Shape> {
    let surface = Rectangle::from_size(size);
    region
        .rects()
        .filter_map(|rect| rect.intersection(surface))
        .filter(|rect| !rect.is_empty())
        .take(MAX_BLUR_SHAPES)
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
    use crate::{compositor::RectangleKind, settings::Look};

    #[test]
    fn a_blur_region_of_many_rectangles_is_capped_within_the_surface() {
        let mut ops: Vec<(RectangleKind, Rectangle<i32, Logical>)> = (0..1024)
            .map(|at| {
                let x = (at % 32) * 2;
                let y = (at / 32) * 2;
                (
                    RectangleKind::Add,
                    Rectangle::new((x, y).into(), (1, 1).into()),
                )
            })
            .collect();
        ops.push((
            RectangleKind::Add,
            Rectangle::new((-20, 0).into(), (20, 20).into()),
        ));
        ops.push((
            RectangleKind::Subtract,
            Rectangle::new((0, 0).into(), (10, 10).into()),
        ));
        let region = RegionAttributes::from_ops(ops);
        let surface = Rectangle::from_size((400, 300).into());
        let shapes = blurred(&region, surface.size);
        assert_ne!(shapes, []);
        assert!(
            shapes.len() <= MAX_BLUR_SHAPES,
            "{} blur shapes",
            shapes.len()
        );
        assert!(
            shapes
                .iter()
                .all(|shape| surface.contains_rect(shape.rect) && region.contains(shape.rect.loc))
        );
    }

    #[test]
    fn the_accent_is_laid_over_glass_s_tint_but_not_its_rims() {
        let mut look = Look {
            dark: true,
            accent: 0x1f9e7a,
            glass_tint: 0.0,
            ..Look::default()
        };
        let plain = CardGlass::for_look(&look);
        let untinted = CardGlass::for_look(&Look {
            dark: true,
            glass_tint: 0.0,
            ..Look::default()
        });
        assert_eq!(
            plain.tint.map(f32::to_bits),
            untinted.tint.map(f32::to_bits)
        );
        look.glass_tint = meridian_accent::glass_tint(1.0);
        let tinted = CardGlass::for_look(&look);
        for (plain, tinted) in [(plain.tint, tinted.tint), (plain.backdrop, tinted.backdrop)] {
            assert!(tinted[3] > plain[3] && tinted[3] < plain[3] + 0.2);
            assert!(tinted[1] > tinted[0] && tinted[1] > plain[1]);
        }
        assert_eq!(
            plain.inset_rim.map(f32::to_bits),
            tinted.inset_rim.map(f32::to_bits)
        );
        assert_eq!(
            plain.plain_rim.map(f32::to_bits),
            tinted.plain_rim.map(f32::to_bits)
        );
        assert_eq!(
            plain.plain.map(f32::to_bits),
            tinted.plain.map(f32::to_bits)
        );
    }

    #[test]
    fn card_glass_cache_reuses_hits_and_invalidates_per_look_field() {
        let mut look = Look::default();
        let light = CardGlass::for_look(&look);
        assert_eq!(light, CardGlass::of(false));
        assert_eq!(CardGlass::for_look(&look), light);

        look.dark = true;
        let dark = CardGlass::for_look(&look);
        assert_eq!(dark, CardGlass::of(true));
        assert_ne!(dark, light);
        assert_eq!(CardGlass::for_look(&look), dark);

        look.glass_tint = meridian_accent::glass_tint(1.0);
        let glass_tinted = CardGlass::for_look(&look);
        assert_ne!(
            glass_tinted.tint.map(f32::to_bits),
            dark.tint.map(f32::to_bits)
        );
        assert_eq!(CardGlass::for_look(&look), glass_tinted);

        look.accent = 0x1f9e7a;
        let reaccented = CardGlass::for_look(&look);
        assert_ne!(
            reaccented.tint.map(f32::to_bits),
            glass_tinted.tint.map(f32::to_bits)
        );
        assert_eq!(CardGlass::for_look(&look), reaccented);

        look.surface_tint = meridian_accent::surface_tint(1.0);
        let surface_tinted = CardGlass::for_look(&look);
        assert_ne!(
            surface_tinted.plain.map(f32::to_bits),
            reaccented.plain.map(f32::to_bits)
        );
        assert_eq!(CardGlass::for_look(&look), surface_tinted);
    }
}
