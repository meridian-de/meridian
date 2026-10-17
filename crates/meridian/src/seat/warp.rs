//! pointer-warp: a surface moving the pointer to another point of itself,
//! as an app putting it back where it was does.

use smithay::{
    reexports::{
        wayland_protocols::wp::pointer_warp::v1::server::wp_pointer_warp_v1::{
            self, WpPointerWarpV1,
        },
        wayland_server::{Client, DataInit, DisplayHandle, New},
    },
    utils::{Logical, Point, Serial},
    wayland::{Dispatch2, GlobalDispatch2},
};

use crate::state::State;

const VERSION: u32 = 1;

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, WpPointerWarpV1, _>(VERSION, WarpGlobal);
}

#[derive(Debug)]
struct WarpGlobal;

impl GlobalDispatch2<WpPointerWarpV1, State> for WarpGlobal {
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
}

#[derive(Debug)]
struct Warp;

impl Dispatch2<WpPointerWarpV1, State> for Warp {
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
