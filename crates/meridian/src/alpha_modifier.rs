//! alpha-modifier: a surface drawn more see-through than its pixels say, as
//! players fade their controls.

use smithay::{
    reexports::{
        wayland_protocols::wp::alpha_modifier::v1::server::{
            wp_alpha_modifier_surface_v1::{self, WpAlphaModifierSurfaceV1},
            wp_alpha_modifier_v1::{self, WpAlphaModifierV1},
        },
        wayland_server::{
            Client, DataInit, DisplayHandle, New, Resource, protocol::wl_surface::WlSurface,
        },
    },
    wayland::{
        Dispatch2, GlobalDispatch2,
        compositor::{Cacheable, SurfaceData, with_states},
    },
};

use crate::{extension::attach, state::State};

const VERSION: u32 = 1;

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, WpAlphaModifierV1, _>(VERSION, Modifier);
}

#[derive(Debug, Clone, Copy)]
struct Multiplier(u32);

impl Default for Multiplier {
    fn default() -> Self {
        Self(u32::MAX)
    }
}

impl Cacheable for Multiplier {
    fn commit(&mut self, _display: &DisplayHandle) -> Self {
        *self
    }

    fn merge_into(self, into: &mut Self, _display: &DisplayHandle) {
        *into = self;
    }
}

/// What a surface's alpha is multiplied by, from 0 to 1.
pub fn multiplier_of(states: &SurfaceData) -> f32 {
    let multiplier = states.cached_state.get::<Multiplier>().current().0;
    (f64::from(multiplier) / f64::from(u32::MAX)) as f32
}

#[derive(Debug)]
struct Modifier;

impl GlobalDispatch2<WpAlphaModifierV1, State> for Modifier {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<WpAlphaModifierV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Modifier);
    }
}

impl Dispatch2<WpAlphaModifierV1, State> for Modifier {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        resource: &WpAlphaModifierV1,
        request: wp_alpha_modifier_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        let wp_alpha_modifier_v1::Request::GetSurface { id, surface } = request else {
            return;
        };
        let object = data_init.init(id, Modifying(surface.clone()));
        if !attach(&surface, &object) {
            resource.post_error(
                wp_alpha_modifier_v1::Error::AlreadyConstructed,
                "the surface has an alpha modifier",
            );
        }
    }
}

#[derive(Debug)]
struct Modifying(WlSurface);

impl Modifying {
    fn set(&self, multiplier: u32) {
        with_states(&self.0, |states| {
            states.cached_state.get::<Multiplier>().pending().0 = multiplier;
        });
    }
}

impl Dispatch2<WpAlphaModifierSurfaceV1, State> for Modifying {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        resource: &WpAlphaModifierSurfaceV1,
        request: wp_alpha_modifier_surface_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        match request {
            wp_alpha_modifier_surface_v1::Request::SetMultiplier { .. } if !self.0.is_alive() => {
                resource.post_error(
                    wp_alpha_modifier_surface_v1::Error::NoSurface,
                    "the surface was destroyed",
                );
            }
            wp_alpha_modifier_surface_v1::Request::SetMultiplier { factor } => self.set(factor),
            // Opaque again from the next commit; destroying the modifier
            // after its surface is no error.
            wp_alpha_modifier_surface_v1::Request::Destroy if self.0.is_alive() => {
                self.set(u32::MAX);
            }
            _ => {}
        }
    }
}
