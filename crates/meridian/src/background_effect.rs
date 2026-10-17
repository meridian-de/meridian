//! ext-background-effect: what is behind a surface blurred within a region
//! of it, as an app asks; the glass renderer draws it as plain panes.

use smithay::{
    reexports::{
        wayland_protocols::ext::background_effect::v1::server::{
            ext_background_effect_manager_v1::{self, Capability, ExtBackgroundEffectManagerV1},
            ext_background_effect_surface_v1::{self, ExtBackgroundEffectSurfaceV1},
        },
        wayland_server::{
            Client, DataInit, DisplayHandle, New, Resource, protocol::wl_surface::WlSurface,
        },
    },
    wayland::{
        Dispatch2, GlobalDispatch2,
        compositor::{
            Cacheable, RegionAttributes, SurfaceData, get_region_attributes, with_states,
        },
    },
};

use crate::{extension::attach, state::State};

const VERSION: u32 = 1;

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, ExtBackgroundEffectManagerV1, _>(VERSION, Manager);
}

#[derive(Debug, Clone, Default)]
struct Blur(Option<RegionAttributes>);

impl Cacheable for Blur {
    fn commit(&mut self, _display: &DisplayHandle) -> Self {
        self.clone()
    }

    fn merge_into(self, into: &mut Self, _display: &DisplayHandle) {
        *into = self;
    }
}

/// The region of a surface what is behind is blurred in, if any.
pub fn blur_region_of(states: &SurfaceData) -> Option<RegionAttributes> {
    states.cached_state.get::<Blur>().current().0.clone()
}

#[derive(Debug)]
struct Manager;

impl GlobalDispatch2<ExtBackgroundEffectManagerV1, State> for Manager {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<ExtBackgroundEffectManagerV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init
            .init(resource, Manager)
            .capabilities(Capability::Blur);
    }
}

impl Dispatch2<ExtBackgroundEffectManagerV1, State> for Manager {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        resource: &ExtBackgroundEffectManagerV1,
        request: ext_background_effect_manager_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        let ext_background_effect_manager_v1::Request::GetBackgroundEffect { id, surface } =
            request
        else {
            return;
        };
        let object = data_init.init(id, Effect(surface.clone()));
        if !attach(&surface, &object) {
            resource.post_error(
                ext_background_effect_manager_v1::Error::BackgroundEffectExists,
                "the surface has a background effect",
            );
        }
    }
}

#[derive(Debug)]
struct Effect(WlSurface);

impl Dispatch2<ExtBackgroundEffectSurfaceV1, State> for Effect {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &ExtBackgroundEffectSurfaceV1,
        request: ext_background_effect_surface_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        let surface = &self.0;
        let region = match request {
            ext_background_effect_surface_v1::Request::SetBlurRegion { .. }
                if !surface.is_alive() =>
            {
                resource.post_error(
                    ext_background_effect_surface_v1::Error::SurfaceDestroyed,
                    "the surface was destroyed",
                );
                return;
            }
            ext_background_effect_surface_v1::Request::SetBlurRegion { region } => {
                region.as_ref().map(get_region_attributes)
            }
            // Unblurred from the next commit; destroying the effect after
            // its surface is no error.
            ext_background_effect_surface_v1::Request::Destroy if surface.is_alive() => None,
            _ => return,
        };
        if region.is_some() {
            state.glaze(surface);
        }
        with_states(surface, |states| {
            states.cached_state.get::<Blur>().pending().0 = region;
        });
    }
}
