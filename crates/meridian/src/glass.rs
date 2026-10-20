//! `meridian_glass_v1`: parts of the shell's surfaces that what is behind them
//! shows through, blurred, as through a pane of frosted
//! glass. What a surface asks for is kept with it, applied on its commits;
//! the renderer draws it. Apps asking for what is behind them blurred, over
//! ext-background-effect, get plain panes of it.

use meridian_style::{Choices, Scheme, Style, Tier};
use wayland_server::{
    Client, DataInit, DisplayHandle, New, Resource, WEnum, backend::ClientId,
    protocol::wl_surface::WlSurface,
};

use crate::{
    background_effect::blur_region_of,
    compositor::{Cacheable, RectangleKind, RegionAttributes, with_states},
    dispatch::{Binds, Requests},
    extension::attach,
    geometry::{Logical, Rectangle, Size},
    protocols::glass::{
        meridian_glass_manager_v1::{self, MeridianGlassManagerV1},
        meridian_glass_v1::{self, MeridianGlassV1},
    },
    scene,
    security::unsandboxed,
    state::State,
};

const VERSION: u32 = 2;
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

/// The glass of a surface, double-buffered with the rest of its state.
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

impl Cacheable for Glass {
    fn commit(&mut self) -> Self {
        self.clone()
    }
}

/// The glass a surface shows, if any of it is.
pub fn glass_of(surface: &WlSurface) -> Option<Glass> {
    with_states(surface, |states| {
        let mut cached = states.cached_state.get::<Glass>();
        let current = cached.current();
        if !current.shapes.is_empty() {
            return Some(current.clone());
        }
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
                let first = canvas.glass.first()?;
                Some(Glass {
                    shapes: canvas.glass.iter().map(|pane| pane.shape).collect(),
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

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, MeridianGlassManagerV1, _>(VERSION, ManagerGlobal);
}

fn change_pending(surface: &WlSurface, change: impl FnOnce(&mut Glass)) {
    if surface.is_alive() {
        with_states(surface, |states| {
            change(states.cached_state.get::<Glass>().pending());
        });
    }
}

fn add(
    surface: &WlSurface,
    (x, y, width, height): (i32, i32, i32, i32),
    radii: [i32; 4],
    opacity: f64,
) {
    let opacity = opacity.clamp(0.0, 1.0) as f32;
    if width <= 0 || height <= 0 || opacity <= 0.0 {
        return;
    }
    let radii = radii.map(|radius| radius.clamp(-height / 2, width.min(height) / 2));
    change_pending(surface, |glass| {
        glass.shapes.push(Shape {
            rect: Rectangle::new((x, y).into(), (width, height).into()),
            radii,
            opacity,
        });
    });
}

#[derive(Debug)]
struct ManagerGlobal;

impl Binds<MeridianGlassManagerV1> for ManagerGlobal {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<MeridianGlassManagerV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Manager);
    }

    fn can_view(&self, client: &Client) -> bool {
        unsandboxed(client)
    }
}

#[derive(Debug)]
struct Manager;

impl Requests<MeridianGlassManagerV1> for Manager {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &MeridianGlassManagerV1,
        request: meridian_glass_manager_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        if let meridian_glass_manager_v1::Request::GetGlass { id, surface } = request {
            let object = data_init.init(id, Pane(surface.clone()));
            if !attach(&surface, &object) {
                resource.post_error(
                    meridian_glass_manager_v1::Error::GlassExists,
                    "the surface already has glass",
                );
                return;
            }
            state.glaze(&surface);
        }
    }
}

#[derive(Debug)]
struct Pane(WlSurface);

impl Requests<MeridianGlassV1> for Pane {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &MeridianGlassV1,
        request: meridian_glass_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        match request {
            meridian_glass_v1::Request::Clear => change_pending(&self.0, |glass| {
                glass.shapes.clear();
            }),
            meridian_glass_v1::Request::Add {
                x,
                y,
                width,
                height,
                radius,
                opacity,
            } => add(&self.0, (x, y, width, height), [radius.max(0); 4], opacity),
            meridian_glass_v1::Request::AddCorners {
                x,
                y,
                width,
                height,
                top_left,
                top_right,
                bottom_right,
                bottom_left,
                opacity,
            } => add(
                &self.0,
                (x, y, width, height),
                [top_left, top_right, bottom_right, bottom_left],
                opacity,
            ),
            meridian_glass_v1::Request::SetContrast { contrast } => {
                let contrast = match contrast {
                    WEnum::Value(meridian_glass_v1::Contrast::Dark) => Contrast::Dark,
                    WEnum::Value(meridian_glass_v1::Contrast::Light) => Contrast::Light,
                    _ => Contrast::None,
                };
                change_pending(&self.0, |glass| glass.contrast = contrast);
            }
            meridian_glass_v1::Request::SetFrost { frost } => {
                change_pending(&self.0, |glass| glass.frost = frost.clamp(1, MOST_FROST));
            }
            meridian_glass_v1::Request::Destroy => {}
        }
    }

    fn destroyed(&self, _state: &mut State, _client: ClientId, _resource: &MeridianGlassV1) {
        if self.0.is_alive() {
            with_states(&self.0, |states| {
                let mut cached = states.cached_state.get::<Glass>();
                *cached.pending() = Glass::default();
                *cached.current() = Glass::default();
            });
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
