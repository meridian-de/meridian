//! pointer-warp: a surface moving the pointer to another point of itself,
//! as an app putting it back where it was does.

use wayland_protocols::wp::pointer_warp::v1::server::wp_pointer_warp_v1::{self, WpPointerWarpV1};
use wayland_server::{Client, DataInit, DisplayHandle, New};

use crate::{
    dispatch::{Binds, Requests},
    geometry::{Logical, Point},
    serial::Serial,
    state::State,
};

const VERSION: u32 = 1;

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, WpPointerWarpV1, _>(VERSION, WarpGlobal);
}

#[derive(Debug)]
struct WarpGlobal;

impl Binds<WpPointerWarpV1> for WarpGlobal {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<WpPointerWarpV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Warp);
    }

    fn can_view(&self, _client: &Client) -> bool {
        true
    }
}

#[derive(Debug)]
struct Warp;

impl Requests<WpPointerWarpV1> for Warp {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        _resource: &WpPointerWarpV1,
        request: wp_pointer_warp_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        if let wp_pointer_warp_v1::Request::WarpPointer {
            surface,
            x,
            y,
            serial,
            ..
        } = request
        {
            let scale = crate::compositor::client_scale_of(&surface);
            let at = Point::<f64, Logical>::from((x, y)).downscale(scale);
            state.warp_pointer(&surface, at, Serial::from(serial));
        }
    }
}
