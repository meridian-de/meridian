//! xwayland-shell: Xwayland naming, on the Wayland side, the serial its
//! window manager hears for the X11 window a surface shows, so the two are
//! matched without the races of matching by object id.

use std::sync::Mutex;

use smithay::{
    reexports::{
        wayland_protocols::xwayland::shell::v1::server::{
            xwayland_shell_v1::{self, XwaylandShellV1},
            xwayland_surface_v1::{self, XwaylandSurfaceV1},
        },
        wayland_server::{
            Client, DataInit, DisplayHandle, New, Resource, protocol::wl_surface::WlSurface,
        },
    },
    wayland::{Dispatch2, GlobalDispatch2},
};

use crate::compositor::{self, Role, with_states};
use crate::state::{ClientState, State};

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, XwaylandShellV1, _>(1, ShellGlobal);
}

#[derive(Debug)]
struct ShellGlobal;

impl GlobalDispatch2<XwaylandShellV1, State> for ShellGlobal {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<XwaylandShellV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Shell);
    }

    fn can_view(&self, client: &Client) -> bool {
        client
            .get_data::<ClientState>()
            .is_some_and(|data| data.xwayland)
    }
}

#[derive(Debug)]
struct Shell;

impl Dispatch2<XwaylandShellV1, State> for Shell {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        resource: &XwaylandShellV1,
        request: xwayland_shell_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        let xwayland_shell_v1::Request::GetXwaylandSurface { id, surface } = request else {
            return;
        };
        let object = data_init.init(
            id,
            XwaylandSurface {
                surface: surface.clone(),
            },
        );
        if compositor::give_role(&surface, Role::Xwayland).is_err() {
            resource.post_error(
                xwayland_shell_v1::Error::Role,
                "the surface has another role",
            );
            return;
        }
        compositor::set_role_object(&surface, &object);
        let first = with_states(&surface, |states| {
            states
                .data_map
                .insert_if_missing_threadsafe(|| Mutex::new(Association::default()))
        });
        if first {
            compositor::add_pre_commit_hook(&surface, committed);
        }
    }
}

#[derive(Default)]
struct Association {
    pending: Option<(u64, XwaylandSurfaceV1)>,
    committed: bool,
}

#[derive(Debug)]
struct XwaylandSurface {
    surface: WlSurface,
}

impl Dispatch2<XwaylandSurfaceV1, State> for XwaylandSurface {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        resource: &XwaylandSurfaceV1,
        request: xwayland_surface_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        let xwayland_surface_v1::Request::SetSerial {
            serial_lo,
            serial_hi,
        } = request
        else {
            return;
        };
        let serial = u64::from(serial_lo) | (u64::from(serial_hi) << 32);
        with_states(&self.surface, |states| {
            if let Some(association) = states.data_map.get::<Mutex<Association>>() {
                association.lock().expect("a surface's association").pending =
                    Some((serial, resource.clone()));
            }
        });
    }
}

fn committed(state: &mut State, surface: &WlSurface) {
    let set = with_states(surface, |states| {
        let association = states.data_map.get::<Mutex<Association>>()?;
        let mut association = association.lock().expect("a surface's association");
        let (serial, resource) = association.pending.take()?;
        let first = !association.committed;
        association.committed = true;
        Some((serial, resource, first))
    });
    let Some((serial, resource, first)) = set else {
        return;
    };
    if !first {
        resource.post_error(
            xwayland_surface_v1::Error::AlreadyAssociated,
            "the surface has a serial already",
        );
        return;
    }
    if !state.x11_serial_committed(surface, serial) {
        resource.post_error(
            xwayland_surface_v1::Error::InvalidSerial,
            format!("serial {serial} is not above the last one"),
        );
    }
}
