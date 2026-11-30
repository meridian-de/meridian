//! `color-representation-v1`: clients say how a YUV buffer holds its colors,
//! so that it reads back as the colors they were turned from.

use meridian_vulkan::{Encoding, Matrix};
use wayland_protocols::wp::color_representation::v1::server::{
    wp_color_representation_manager_v1::{self, WpColorRepresentationManagerV1},
    wp_color_representation_surface_v1::{
        self, AlphaMode, Coefficients, Range, WpColorRepresentationSurfaceV1,
    },
};
use wayland_server::{
    Client, DataInit, DisplayHandle, New, Resource, WEnum, protocol::wl_surface::WlSurface,
};

use crate::{
    compositor::{Cacheable, SurfaceData, with_states},
    dispatch::{Binds, Requests},
    extension::{attach, attached},
    state::State,
};

const VERSION: u32 = 1;

const COEFFICIENTS: [(Coefficients, Matrix); 3] = [
    (Coefficients::Bt601, Matrix::Bt601),
    (Coefficients::Bt709, Matrix::Bt709),
    (Coefficients::Bt2020, Matrix::Bt2020),
];

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, WpColorRepresentationManagerV1, _>(VERSION, Manager);
}

/// What a surface said of its colors, from its commit on.
#[derive(Debug, Clone, Copy, Default)]
pub struct Said(Option<Encoding>);

impl Cacheable for Said {
    fn commit(&mut self) -> Self {
        *self
    }
}

/// How the surface's buffer holds its colors.
pub fn encoding_of(states: &SurfaceData) -> Encoding {
    states
        .cached_state
        .get::<Said>()
        .current()
        .0
        .unwrap_or_default()
}

/// Checks what the surface said as its state is applied, against whether
/// its buffer is YUV, while it has one.
pub fn check(states: &SurfaceData, yuv: Option<bool>) {
    let said = states.cached_state.get::<Said>().current().0;
    if said.is_some()
        && yuv == Some(false)
        && let Some(object) = attached::<WpColorRepresentationSurfaceV1>(states)
    {
        object.post_error(
            wp_color_representation_surface_v1::Error::PixelFormat,
            "YUV coefficients were set on a surface whose buffer holds RGB",
        );
    }
}

#[derive(Debug)]
struct Manager;

impl Binds<WpColorRepresentationManagerV1> for Manager {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<WpColorRepresentationManagerV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        let manager = data_init.init(resource, Manager);
        manager.supported_alpha_mode(AlphaMode::PremultipliedElectrical);
        for (coefficients, _) in COEFFICIENTS {
            for range in [Range::Limited, Range::Full] {
                manager.supported_coefficients_and_ranges(coefficients, range);
            }
        }
        manager.done();
    }

    fn can_view(&self, _client: &Client) -> bool {
        true
    }
}

impl Requests<WpColorRepresentationManagerV1> for Manager {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        resource: &WpColorRepresentationManagerV1,
        request: wp_color_representation_manager_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        let wp_color_representation_manager_v1::Request::GetSurface { id, surface } = request
        else {
            return;
        };
        let object = data_init.init(id, Representing(surface.clone()));
        if !attach(&surface, &object) {
            resource.post_error(
                wp_color_representation_manager_v1::Error::SurfaceExists,
                "the surface has a color representation already",
            );
        }
    }
}

#[derive(Debug)]
struct Representing(WlSurface);

impl Representing {
    fn set(&self, said: Option<Encoding>) {
        with_states(&self.0, |states| {
            states.cached_state.get::<Said>().pending().0 = said;
        });
    }
}

fn encoding(coefficients: WEnum<Coefficients>, range: WEnum<Range>) -> Option<Encoding> {
    let (WEnum::Value(coefficients), WEnum::Value(range)) = (coefficients, range) else {
        return None;
    };
    let matrix = COEFFICIENTS
        .iter()
        .find(|(known, _)| *known == coefficients)?
        .1;
    Some(Encoding {
        matrix,
        full_range: range == Range::Full,
    })
}

impl Requests<WpColorRepresentationSurfaceV1> for Representing {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        resource: &WpColorRepresentationSurfaceV1,
        request: wp_color_representation_surface_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        use wp_color_representation_surface_v1::{Error, Request};
        match request {
            // Forgotten from the next commit; destroying it after its surface
            // is no error.
            Request::Destroy => {
                if self.0.is_alive() {
                    self.set(None);
                }
            }
            _ if !self.0.is_alive() => {
                resource.post_error(Error::Inert, "the surface was destroyed");
            }
            Request::SetAlphaMode { alpha_mode } => {
                if alpha_mode != WEnum::Value(AlphaMode::PremultipliedElectrical) {
                    resource.post_error(Error::AlphaMode, "only premultiplied alpha is drawn");
                }
            }
            Request::SetCoefficientsAndRange {
                coefficients,
                range,
            } => match encoding(coefficients, range) {
                Some(said) => self.set(Some(said)),
                None => {
                    resource.post_error(Error::Coefficients, "not among those advertised");
                }
            },
            // Also where chroma lies, which moves it half a pixel of chroma
            // at most and nothing shown here relies on.
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_is_advertised_is_an_encoding() {
        assert_eq!(
            encoding(
                WEnum::Value(Coefficients::Bt601),
                WEnum::Value(Range::Limited)
            ),
            Some(Encoding {
                matrix: Matrix::Bt601,
                full_range: false
            })
        );
        assert_eq!(
            encoding(
                WEnum::Value(Coefficients::Identity),
                WEnum::Value(Range::Full)
            ),
            None
        );
        assert_eq!(
            encoding(WEnum::Unknown(99), WEnum::Value(Range::Full)),
            None
        );
    }
}
