//! `xdg_wm_base`: the global apps make their windows and popups from.

use smithay::{
    reexports::{
        wayland_protocols::xdg::shell::server::xdg_wm_base::{self, XdgWmBase},
        wayland_server::{Client, DataInit, DisplayHandle, New, Resource},
    },
    wayland::{Dispatch2, GlobalDispatch2},
};

use super::{positioner::Rules, surface::WmBase};
use crate::state::State;

const VERSION: u32 = 7;

pub(super) fn create_global(display: &DisplayHandle) {
    display.create_global::<State, XdgWmBase, _>(VERSION, Global);
}

#[derive(Debug)]
struct Global;

impl GlobalDispatch2<XdgWmBase, State> for Global {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<XdgWmBase>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, WmBase::default());
    }
}

impl Dispatch2<XdgWmBase, State> for WmBase {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        resource: &XdgWmBase,
        request: xdg_wm_base::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        use xdg_wm_base::{Error, Request};
        match request {
            Request::CreatePositioner { id } => {
                data_init.init(id, Rules::default());
            }
            Request::GetXdgSurface { id, surface } => {
                self.get_xdg_surface(resource, id, &surface, data_init);
            }
            Request::Destroy if self.has_surfaces() => {
                resource.post_error(Error::DefunctSurfaces, "destroyed before its xdg_surfaces");
            }
            // Meridian sends no pings.
            _ => {}
        }
    }
}
