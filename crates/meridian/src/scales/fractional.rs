//! wp-fractional-scale: the scale a surface is best drawn at, in 120ths,
//! for scales between whole ones.

use std::sync::Mutex;

use wayland_protocols::wp::fractional_scale::v1::server::{
    wp_fractional_scale_manager_v1::{self, WpFractionalScaleManagerV1},
    wp_fractional_scale_v1::{self, WpFractionalScaleV1},
};
use wayland_server::{Client, DataInit, DisplayHandle, New, Resource};

use crate::{
    compositor::{SurfaceData, with_states},
    dispatch::{Binds, Requests},
    extension::{attach, attached},
    outputs::Output,
    state::State,
};

const VERSION: u32 = 1;

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, WpFractionalScaleManagerV1, _>(VERSION, Manager);
}

#[derive(Debug, Default)]
struct Preferred(Mutex<Option<u32>>);

fn in_120ths(scale: f64) -> u32 {
    (scale * 120.0).round() as u32
}

/// Tells a surface the scale it is best drawn at, when that changed.
pub fn prefer(states: &SurfaceData, scale: f64) {
    let scale = in_120ths(scale);
    states.data_map.insert_if_missing(Preferred::default);
    let preferred = states
        .data_map
        .get::<Preferred>()
        .expect("the preferred scale");
    let mut preferred = preferred.0.lock().expect("the preferred scale");
    if *preferred == Some(scale) {
        return;
    }
    *preferred = Some(scale);
    if let Some(object) = attached::<WpFractionalScaleV1>(states) {
        object.preferred_scale(scale);
    }
}

/// The scale a surface was last told it is best drawn at.
pub fn preferred(states: &SurfaceData) -> Option<f64> {
    let preferred = states.data_map.get::<Preferred>()?;
    let scale = (*preferred.0.lock().expect("the preferred scale"))?;
    Some(f64::from(scale) / 120.0)
}

#[derive(Debug)]
struct Manager;

impl Binds<WpFractionalScaleManagerV1> for Manager {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<WpFractionalScaleManagerV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Manager);
    }

    fn can_view(&self, _client: &Client) -> bool {
        true
    }
}

impl Requests<WpFractionalScaleManagerV1> for Manager {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &WpFractionalScaleManagerV1,
        request: wp_fractional_scale_manager_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        let wp_fractional_scale_manager_v1::Request::GetFractionalScale { id, surface } = request
        else {
            return;
        };
        let object = data_init.init(id, Scaling);
        if !attach(&surface, &object) {
            resource.post_error(
                wp_fractional_scale_manager_v1::Error::FractionalScaleExists,
                "the surface has a fractional scale object",
            );
            return;
        }
        // Asked before the surface shows anywhere, the scale of the output
        // with the pointer is the likeliest.
        let likeliest = state
            .output_of(state.shell.pointer)
            .map(Output::current_scale);
        with_states(&surface, |states| {
            let preferred = states
                .data_map
                .get::<Preferred>()
                .and_then(|preferred| *preferred.0.lock().expect("the preferred scale"));
            match (preferred, likeliest) {
                (Some(scale), _) => object.preferred_scale(scale),
                (None, Some(scale)) => prefer(states, scale),
                (None, None) => {}
            }
        });
    }
}

#[derive(Debug)]
struct Scaling;

impl Requests<WpFractionalScaleV1> for Scaling {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &WpFractionalScaleV1,
        _request: wp_fractional_scale_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
    }
}
