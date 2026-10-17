//! xdg-decoration: whether Meridian or the app draws a window's frame.

use smithay::{
    reexports::{
        wayland_protocols::xdg::decoration::zv1::server::{
            zxdg_decoration_manager_v1::{self, ZxdgDecorationManagerV1},
            zxdg_toplevel_decoration_v1::{self, Mode, ZxdgToplevelDecorationV1},
        },
        wayland_server::{
            Client, DataInit, DisplayHandle, New, Resource, WEnum, backend::ClientId,
        },
    },
    wayland::{Dispatch2, GlobalDispatch2},
};

use super::Toplevel;
use crate::state::State;

const VERSION: u32 = 2;

pub(super) fn create_global(display: &DisplayHandle) {
    display.create_global::<State, ZxdgDecorationManagerV1, _>(VERSION, Global);
}

#[derive(Debug)]
struct Global;

impl GlobalDispatch2<ZxdgDecorationManagerV1, State> for Global {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<ZxdgDecorationManagerV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Manager);
    }
}

#[derive(Debug)]
struct Manager;

impl Dispatch2<ZxdgDecorationManagerV1, State> for Manager {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        _resource: &ZxdgDecorationManagerV1,
        request: zxdg_decoration_manager_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        use zxdg_toplevel_decoration_v1::Error;
        let zxdg_decoration_manager_v1::Request::GetToplevelDecoration { id, toplevel } = request
        else {
            return;
        };
        let toplevel = Toplevel::from_object(&toplevel);
        let decoration = data_init.init(id, Decoration(toplevel.clone()));
        let Some(toplevel) = toplevel else {
            decoration.post_error(Error::Orphaned, "the toplevel is destroyed");
            return;
        };
        if toplevel.decoration().is_some() {
            decoration.post_error(
                Error::AlreadyConstructed,
                "the toplevel has a decoration object",
            );
            return;
        }
        // Later versions may join a window already drawn.
        if decoration.version() < 2 && toplevel.has_buffer() {
            decoration.post_error(Error::UnconfiguredBuffer, "the toplevel has a buffer");
            return;
        }
        toplevel.set_decoration(&decoration);
        state.decoration_asked(&toplevel, None);
    }
}

#[derive(Debug)]
struct Decoration(Option<Toplevel>);

impl Decoration {
    fn toplevel(&self, resource: &ZxdgToplevelDecorationV1) -> Option<&Toplevel> {
        self.0.as_ref().filter(|toplevel| {
            toplevel.alive()
                && toplevel
                    .decoration()
                    .is_some_and(|decoration| decoration == *resource)
        })
    }
}

impl Dispatch2<ZxdgToplevelDecorationV1, State> for Decoration {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &ZxdgToplevelDecorationV1,
        request: zxdg_toplevel_decoration_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        use zxdg_toplevel_decoration_v1::{Error, Request};
        let asked = match request {
            Request::SetMode {
                mode: WEnum::Value(mode @ (Mode::ClientSide | Mode::ServerSide)),
            } => Some(mode),
            Request::SetMode { mode } => {
                resource.post_error(Error::InvalidMode, format!("mode {mode:?}"));
                return;
            }
            Request::UnsetMode => None,
            _ => return,
        };
        if let Some(toplevel) = self.toplevel(resource) {
            state.decoration_asked(toplevel, asked);
        }
    }

    fn destroyed(
        &self,
        _state: &mut State,
        _client: ClientId,
        resource: &ZxdgToplevelDecorationV1,
    ) {
        if let Some(toplevel) = &self.0 {
            toplevel.decoration_gone(resource);
        }
    }
}
