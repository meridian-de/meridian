//! `meridian_hdr_v1`: which displays can show high dynamic range, and switching
//! it, for display settings. No display can yet: the renderer draws in sRGB
//! alone, and a display takes PQ-encoded BT.2020 only from one that encodes it.

use smithay::{
    reexports::wayland_server::{Client, DataInit, DisplayHandle, New, backend::ClientId},
    wayland::{Dispatch2, GlobalDispatch2},
};

use crate::{
    protocols::hdr::{
        meridian_hdr_display_v1::{self, MeridianHdrDisplayV1},
        meridian_hdr_manager_v1::{self, MeridianHdrManagerV1},
    },
    security::unsandboxed,
    state::State,
};

const VERSION: u32 = 1;

/// The displays clients follow, as they were last told of them.
#[derive(Debug, Default)]
pub struct Hdr {
    displays: Vec<Display>,
}

#[derive(Debug)]
struct Display {
    resource: MeridianHdrDisplayV1,
    name: String,
    told: Option<(bool, bool)>,
}

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, MeridianHdrManagerV1, _>(VERSION, ManagerGlobal);
}

impl State {
    /// Tells every client following a display what changed of it since it
    /// was last told; a display gone is let go of.
    pub(crate) fn hdr_refresh(&mut self) {
        let names: Vec<String> = self.heads.iter().map(|head| head.output.name()).collect();
        self.hdr.displays.retain_mut(|display| {
            if !names.contains(&display.name) {
                display.resource.gone();
                return false;
            }
            tell(display, false);
            true
        });
    }
}

fn tell(display: &mut Display, always: bool) {
    let now = (false, false);
    if !always && display.told == Some(now) {
        return;
    }
    display.told = Some(now);
    display.resource.capable(u32::from(now.0));
    display.resource.enabled(u32::from(now.1));
    display.resource.done();
}

#[derive(Debug)]
struct ManagerGlobal;

impl GlobalDispatch2<MeridianHdrManagerV1, State> for ManagerGlobal {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<MeridianHdrManagerV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Manager);
    }

    fn can_view(&self, client: &Client) -> bool {
        unsandboxed(client)
    }
}

#[derive(Debug)]
struct Manager;

impl Dispatch2<MeridianHdrManagerV1, State> for Manager {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        _resource: &MeridianHdrManagerV1,
        request: meridian_hdr_manager_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        if let meridian_hdr_manager_v1::Request::GetDisplay { id, name } = request {
            let resource = data_init.init(id, Followed);
            let mut display = Display {
                resource,
                name,
                told: None,
            };
            if state
                .heads
                .iter()
                .any(|head| head.output.name() == display.name)
            {
                tell(&mut display, true);
                state.hdr.displays.push(display);
            } else {
                display.resource.gone();
            }
        }
    }
}

#[derive(Debug)]
struct Followed;

impl Dispatch2<MeridianHdrDisplayV1, State> for Followed {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &MeridianHdrDisplayV1,
        request: meridian_hdr_display_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        let meridian_hdr_display_v1::Request::SetEnabled { enabled } = request else {
            return;
        };
        let Some(display) = state
            .hdr
            .displays
            .iter_mut()
            .find(|display| display.resource == *resource)
        else {
            return;
        };
        if enabled == 0 {
            tell(display, true);
        } else {
            resource.failed();
        }
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &MeridianHdrDisplayV1) {
        state
            .hdr
            .displays
            .retain(|display| display.resource != *resource);
    }
}
