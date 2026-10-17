//! xdg-system-bell: a client ringing the bell, which the shell plays as the
//! sound settings have it.

use smithay::{
    reexports::{
        wayland_protocols::xdg::system_bell::v1::server::xdg_system_bell_v1::{
            self, XdgSystemBellV1,
        },
        wayland_server::{Client, DataInit, DisplayHandle, New},
    },
    wayland::{Dispatch2, GlobalDispatch2},
};

use crate::state::State;

const VERSION: u32 = 1;

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, XdgSystemBellV1, _>(VERSION, Bell);
}

#[derive(Debug)]
struct Bell;

impl GlobalDispatch2<XdgSystemBellV1, State> for Bell {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<XdgSystemBellV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Bell);
    }
}

impl Dispatch2<XdgSystemBellV1, State> for Bell {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        _resource: &XdgSystemBellV1,
        request: xdg_system_bell_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        if let xdg_system_bell_v1::Request::Ring { .. } = request {
            state.shell_actions.activate("bell");
        }
    }
}
