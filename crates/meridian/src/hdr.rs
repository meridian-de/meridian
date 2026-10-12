//! `meridian_hdr_v1`: which displays can show high dynamic range, and switching
//! it, for display settings. No display can yet: the renderer draws in sRGB
//! alone, and a display takes PQ-encoded BT.2020 only from one that encodes it.
//! From version 2 the same of 10 bits a color channel, which displays can.

use smithay::{
    reexports::wayland_server::{
        Client, DataInit, DisplayHandle, New, Resource, backend::ClientId,
    },
    wayland::{Dispatch2, GlobalDispatch2},
};
use tracing::{info, warn};

use crate::{
    protocols::hdr::{
        meridian_hdr_display_v1::{self, MeridianHdrDisplayV1},
        meridian_hdr_manager_v1::{self, MeridianHdrManagerV1},
    },
    security::unsandboxed,
    state::State,
};

const VERSION: u32 = 2;

/// The displays clients follow, as they were last told of them.
#[derive(Debug, Default)]
pub struct Hdr {
    displays: Vec<Display>,
}

#[derive(Debug)]
struct Display {
    resource: MeridianHdrDisplayV1,
    name: String,
    told: Option<Told>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Told {
    capable: bool,
    enabled: bool,
    ten_bit: Option<bool>,
}

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, MeridianHdrManagerV1, _>(VERSION, ManagerGlobal);
}

impl State {
    /// Tells every client following a display what changed of it since it
    /// was last told; a display gone is let go of.
    pub(crate) fn hdr_refresh(&mut self) {
        let heads: Vec<(String, Option<bool>)> = self
            .heads
            .iter()
            .map(|head| (head.output.name(), self.backend.ten_bit(&head.output)))
            .collect();
        self.hdr.displays.retain_mut(|display| {
            let Some((_, ten_bit)) = heads.iter().find(|(name, _)| *name == display.name) else {
                display.resource.gone();
                return false;
            };
            tell(display, *ten_bit, false);
            true
        });
    }

    fn ten_bit_of(&self, name: &str) -> Option<bool> {
        let head = self.heads.iter().find(|head| head.output.name() == name)?;
        self.backend.ten_bit(&head.output)
    }

    fn switch_ten_bit(&mut self, resource: &MeridianHdrDisplayV1, name: &str, on: bool) {
        let output = self
            .heads
            .iter()
            .find(|head| head.output.name() == name)
            .map(|head| head.output.clone());
        let switched = match output {
            Some(output) => self.backend.set_ten_bit(&output, on).map(|()| output),
            None => Err(anyhow::anyhow!("{name} is gone")),
        };
        match switched {
            Ok(output) => {
                info!(name, ten_bit = on, "colour depth");
                self.backend.flip_next_frame(&output);
                self.queue_frame();
                let ten_bit = self.ten_bit_of(name);
                if let Some(display) = self
                    .hdr
                    .displays
                    .iter_mut()
                    .find(|display| display.resource == *resource)
                {
                    tell(display, ten_bit, true);
                }
                self.hdr_refresh();
            }
            Err(error) => {
                warn!("{name} keeps its colour depth: {error}");
                resource.failed();
            }
        }
    }
}

fn tell(display: &mut Display, ten_bit: Option<bool>, always: bool) {
    let now = Told {
        capable: false,
        enabled: false,
        ten_bit,
    };
    if !always && display.told == Some(now) {
        return;
    }
    display.told = Some(now);
    display.resource.capable(u32::from(now.capable));
    display.resource.enabled(u32::from(now.enabled));
    if display.resource.version() >= 2 {
        display
            .resource
            .ten_bit_capable(u32::from(ten_bit.is_some()));
        display.resource.ten_bit(u32::from(ten_bit == Some(true)));
    }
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
                let ten_bit = state.ten_bit_of(&display.name);
                tell(&mut display, ten_bit, true);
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
        let Some(name) = state
            .hdr
            .displays
            .iter()
            .find(|display| display.resource == *resource)
            .map(|display| display.name.clone())
        else {
            return;
        };
        match request {
            meridian_hdr_display_v1::Request::SetEnabled { enabled: 0 } => {
                let ten_bit = state.ten_bit_of(&name);
                if let Some(display) = state
                    .hdr
                    .displays
                    .iter_mut()
                    .find(|display| display.resource == *resource)
                {
                    tell(display, ten_bit, true);
                }
            }
            meridian_hdr_display_v1::Request::SetEnabled { .. } => resource.failed(),
            meridian_hdr_display_v1::Request::SetTenBit { enabled } => {
                state.switch_ten_bit(resource, &name, enabled != 0);
            }
            _ => {}
        }
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &MeridianHdrDisplayV1) {
        state
            .hdr
            .displays
            .retain(|display| display.resource != *resource);
    }
}
