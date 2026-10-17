//! xdg-dialog: whether a window is a modal dialog of its parent.

use smithay::{
    reexports::{
        wayland_protocols::xdg::dialog::v1::server::{
            xdg_dialog_v1::{self, XdgDialogV1},
            xdg_wm_dialog_v1::{self, XdgWmDialogV1},
        },
        wayland_server::{Client, DataInit, DisplayHandle, New, Resource, backend::ClientId},
    },
    wayland::{Dispatch2, GlobalDispatch2},
};

use super::Toplevel;
use crate::state::State;

const VERSION: u32 = 1;

pub(super) fn create_global(display: &DisplayHandle) {
    display.create_global::<State, XdgWmDialogV1, _>(VERSION, Global);
}

#[derive(Debug)]
struct Global;

impl GlobalDispatch2<XdgWmDialogV1, State> for Global {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<XdgWmDialogV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Manager);
    }
}

#[derive(Debug)]
struct Manager;

impl Dispatch2<XdgWmDialogV1, State> for Manager {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        resource: &XdgWmDialogV1,
        request: xdg_wm_dialog_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        let xdg_wm_dialog_v1::Request::GetXdgDialog { id, toplevel } = request else {
            return;
        };
        let toplevel = Toplevel::from_object(&toplevel);
        let dialog = data_init.init(id, Dialog(toplevel.clone()));
        // A toplevel already destroyed leaves the dialog object inert.
        let Some(toplevel) = toplevel else {
            return;
        };
        if toplevel.has_dialog() {
            resource.post_error(
                xdg_wm_dialog_v1::Error::AlreadyUsed,
                "the toplevel has a dialog object",
            );
            return;
        }
        toplevel.set_dialog(&dialog);
    }
}

#[derive(Debug)]
struct Dialog(Option<Toplevel>);

impl Dispatch2<XdgDialogV1, State> for Dialog {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        resource: &XdgDialogV1,
        request: xdg_dialog_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        let Some(toplevel) = &self.0 else {
            return;
        };
        match request {
            xdg_dialog_v1::Request::SetModal => toplevel.set_modal(resource, true),
            xdg_dialog_v1::Request::UnsetModal => toplevel.set_modal(resource, false),
            _ => {}
        }
    }

    fn destroyed(&self, _state: &mut State, _client: ClientId, resource: &XdgDialogV1) {
        if let Some(toplevel) = &self.0 {
            toplevel.dialog_gone(resource);
        }
    }
}
