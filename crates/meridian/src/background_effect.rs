//! ext-background-effect: what is behind a surface blurred within a region
//! of it, as an app asks; the glass renderer draws it as plain panes.

use wayland_protocols::ext::background_effect::v1::server::{
    ext_background_effect_manager_v1::{self, Capability, ExtBackgroundEffectManagerV1},
    ext_background_effect_surface_v1::{self, ExtBackgroundEffectSurfaceV1},
};
use wayland_server::{
    Client, DataInit, DisplayHandle, New, Resource, protocol::wl_surface::WlSurface,
};

use crate::{
    compositor::{Cacheable, RegionAttributes, SurfaceData, region_of, with_states},
    dispatch::{Binds, Requests},
    extension::attach,
    glass::MAX_BLUR_SHAPES,
    state::State,
};

const VERSION: u32 = 1;

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, ExtBackgroundEffectManagerV1, _>(VERSION, Manager);
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Blur(Option<RegionAttributes>);

impl Cacheable for Blur {
    fn commit(&mut self) -> Self {
        self.clone()
    }
}

/// The region of a surface what is behind is blurred in, if any.
pub fn blur_region_of(states: &SurfaceData) -> Option<RegionAttributes> {
    states.cached_state.get::<Blur>().current().0.clone()
}

#[derive(Debug)]
struct Manager;

impl Binds<ExtBackgroundEffectManagerV1> for Manager {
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

    fn can_view(&self, _client: &Client) -> bool {
        true
    }
}

impl Requests<ExtBackgroundEffectManagerV1> for Manager {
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

impl Requests<ExtBackgroundEffectSurfaceV1> for Effect {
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
                region.as_ref().map(region_of).map(bounded)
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

fn bounded(region: RegionAttributes) -> RegionAttributes {
    if region.rects().nth(MAX_BLUR_SHAPES).is_none() {
        return region;
    }
    RegionAttributes::from_rects(
        region
            .rects()
            .filter(|rect| {
                rect.loc.x.saturating_add(rect.size.w) > 0
                    && rect.loc.y.saturating_add(rect.size.h) > 0
            })
            .take(MAX_BLUR_SHAPES),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::Rectangle;

    #[test]
    fn a_blur_region_with_many_rectangles_is_bounded_and_drops_negative_ones() {
        let mut rects: Vec<_> = (0..64)
            .map(|row| Rectangle::new((-10, row * 2).into(), (5, 1).into()))
            .collect();
        rects.extend((0..128).map(|at| {
            let x = (at % 16) * 2;
            let y = (at / 16) * 2;
            Rectangle::new((x, y).into(), (1, 1).into())
        }));
        let stored = bounded(RegionAttributes::from_rects(rects));
        assert_eq!(stored.rect_count(), MAX_BLUR_SHAPES);
        assert!(
            stored
                .rects()
                .all(|rect| rect.loc.x >= 0 && rect.loc.y >= 0)
        );

        let small = RegionAttributes::from_rects([
            Rectangle::new((-10, 0).into(), (50, 20).into()),
            Rectangle::new((0, 30).into(), (40, 20).into()),
        ]);
        assert_eq!(bounded(small.clone()), small);
    }
}
