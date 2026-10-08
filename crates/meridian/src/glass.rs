//! `meridian_glass_v1`: parts of the shell's surfaces that what is behind them
//! shows through, blurred, as through a pane of frosted
//! glass. What a surface asks for is kept with it, applied on its commits;
//! the renderer draws it. Apps asking for what is behind them blurred, over
//! ext-background-effect, get plain panes of it.

use smithay::{
    reexports::wayland_server::{
        Client, DataInit, DisplayHandle, New, Resource, WEnum, backend::ClientId,
        protocol::wl_surface::WlSurface,
    },
    utils::{Logical, Rectangle, Size},
    wayland::{
        Dispatch2, GlobalDispatch2,
        background_effect::{BackgroundEffectSurfaceCachedState, ExtBackgroundEffectHandler},
        compositor::{Cacheable, RectangleKind, RegionAttributes, with_states},
    },
};

use crate::{
    protocols::glass::{
        meridian_glass_manager_v1::{self, MeridianGlassManagerV1},
        meridian_glass_v1::{self, MeridianGlassV1},
    },
    security::unsandboxed,
    state::State,
};

const VERSION: u32 = 2;
/// How many times what is behind is halved at most: the blur reaches about
/// twice as many pixels as it ends up smaller.
pub const MOST_FROST: u32 = 6;
const DEFAULT_FROST: u32 = 4;

/// The look of a card the shell draws, with glass and without, as
/// data/glass.css gives it, for what Meridian draws itself.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CardGlass {
    /// Premultiplied.
    pub tint: [f32; 4],
    /// Premultiplied: its rim, and the shine inside it along the top and
    /// the bottom.
    pub rim: [[f32; 4]; 3],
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
        if dark {
            Self {
                // #1c1c20 at 0.15.
                tint: [0.0165, 0.0165, 0.0188, 0.15],
                rim: [[0.12; 4], [0.2; 4], [0.05; 4]],
                selected: [0.1, 0.1, 0.1, 0.1],
                contrast: Contrast::Dark,
                // #36363a and #424247.
                plain: [0.212, 0.212, 0.227, 1.0],
                plain_rim: [0.259, 0.259, 0.278, 1.0],
                // #101014 at 0.25.
                backdrop: [0.0157, 0.0157, 0.0196, 0.25],
            }
        } else {
            Self {
                // #fbfbfd at 0.05.
                tint: [0.0492, 0.0492, 0.0496, 0.05],
                // Black at 0.08, white at 0.5, none.
                rim: [[0.0, 0.0, 0.0, 0.08], [0.5; 4], [0.0; 4]],
                // #1c1c20 at 0.1.
                selected: [0.011, 0.011, 0.0125, 0.1],
                contrast: Contrast::Light,
                // White, and black at 0.1.
                plain: [1.0, 1.0, 1.0, 1.0],
                plain_rim: [0.0, 0.0, 0.0, 0.1],
                // #fbfbfd at 0.08.
                backdrop: [0.0787, 0.0787, 0.0794, 0.08],
            }
        }
    }

    /// As [`CardGlass::of`] the look's style, its tints mixed with the
    /// accent as far as the look has them.
    pub fn for_look(look: &crate::settings::Look) -> Self {
        let mut card = Self::of(look.dark);
        if look.glass_tint > 0.0 {
            for tint in [&mut card.tint, &mut card.backdrop] {
                *tint = tinted(*tint, look.accent, look.glass_tint);
            }
        }
        card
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

fn tinted(tint: [f32; 4], accent: [f32; 4], amount: f32) -> [f32; 4] {
    let mix = |channel: usize| tint[channel] * (1.0 - amount) + accent[channel] * amount;
    [mix(0), mix(1), mix(2), tint[3] * (1.0 - amount) + amount]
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
    fn commit(&mut self, _display: &DisplayHandle) -> Self {
        self.clone()
    }

    fn merge_into(self, into: &mut Self, _display: &DisplayHandle) {
        *into = self;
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
        let mut effect = states
            .cached_state
            .get::<BackgroundEffectSurfaceCachedState>();
        let shapes = blurred(effect.current().blur_region.as_ref()?);
        (!shapes.is_empty()).then(|| Glass {
            shapes,
            ..Glass::default()
        })
    })
}

fn blurred(region: &RegionAttributes) -> Vec<Shape> {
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
    rects
        .into_iter()
        .filter(|rect| !rect.is_empty())
        .map(|rect| Shape {
            rect,
            radii: [0; 4],
            opacity: 1.0,
        })
        .collect()
}

impl ExtBackgroundEffectHandler for State {
    fn set_blur_region(&mut self, surface: WlSurface, _: RegionAttributes) {
        self.shell.glazed.retain(Resource::is_alive);
        if !self.shell.glazed.contains(&surface) {
            self.shell.glazed.push(surface);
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

impl GlobalDispatch2<MeridianGlassManagerV1, State> for ManagerGlobal {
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

impl Dispatch2<MeridianGlassManagerV1, State> for Manager {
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
            if state.shell.glazed.contains(&surface) {
                resource.post_error(
                    meridian_glass_manager_v1::Error::GlassExists,
                    "the surface already has glass",
                );
                return;
            }
            data_init.init(id, Pane(surface.clone()));
            state.shell.glazed.push(surface);
        }
    }
}

#[derive(Debug)]
struct Pane(WlSurface);

impl Dispatch2<MeridianGlassV1, State> for Pane {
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

    fn destroyed(&self, state: &mut State, _client: ClientId, _resource: &MeridianGlassV1) {
        state.shell.glazed.retain(|surface| *surface != self.0);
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
            accent: meridian_accent::rgba(0x1f9e7a),
            ..Look::default()
        };
        assert_eq!(CardGlass::for_look(&look), CardGlass::of(true));
        look.glass_tint = meridian_accent::glass_tint(1.0);
        let (plain, tinted) = (CardGlass::of(true), CardGlass::for_look(&look));
        for (plain, tinted) in [(plain.tint, tinted.tint), (plain.backdrop, tinted.backdrop)] {
            assert!(tinted[3] > plain[3] && tinted[3] < plain[3] + 0.2);
            assert!(tinted[1] > tinted[0] && tinted[1] > plain[1]);
        }
        assert_eq!(plain.rim, tinted.rim);
        assert_eq!(
            plain.plain.map(f32::to_bits),
            tinted.plain.map(f32::to_bits)
        );
    }
}
