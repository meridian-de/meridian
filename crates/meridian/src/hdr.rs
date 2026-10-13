//! `meridian_hdr_v1`: which displays can show high dynamic range, and switching
//! it, for display settings. From version 2 the same of 10 bits a color
//! channel, from version 3 how bright a display in HDR is drawn at most.

use smithay::{
    output::Output,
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

const VERSION: u32 = 3;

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
    hdr: Option<bool>,
    ten_bit: Option<bool>,
    peak: Option<(u32, u32, bool)>,
    picture: Option<u32>,
}

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, MeridianHdrManagerV1, _>(VERSION, ManagerGlobal);
}

impl State {
    /// Tells every client following a display what changed of it since it
    /// was last told; a display gone is let go of.
    pub(crate) fn hdr_refresh(&mut self) {
        let heads: Vec<(String, Told)> = self
            .heads
            .iter()
            .map(|head| (head.output.name(), self.told_of(&head.output)))
            .collect();
        self.hdr.displays.retain_mut(|display| {
            let Some((_, now)) = heads.iter().find(|(name, _)| *name == display.name) else {
                display.resource.gone();
                return false;
            };
            tell(display, *now, false);
            true
        });
    }

    fn told_of(&self, output: &Output) -> Told {
        let nits = |value: f64| value.round() as u32;
        Told {
            hdr: self.backend.hdr(output),
            ten_bit: self.backend.ten_bit(output),
            peak: self
                .backend
                .hdr_peak(output)
                .map(|(drawn, default, said)| (nits(drawn), nits(default), said)),
            picture: self
                .backend
                .picture_brightness(output)
                .map(|level| (level * 1000.0).round() as u32),
        }
    }

    fn head_named(&self, name: &str) -> Option<Output> {
        self.heads
            .iter()
            .find(|head| head.output.name() == name)
            .map(|head| head.output.clone())
    }

    fn switch(
        &mut self,
        resource: &MeridianHdrDisplayV1,
        name: &str,
        switch: impl FnOnce(&mut Self, &Output) -> anyhow::Result<()>,
    ) {
        let switched = match self.head_named(name) {
            Some(output) => switch(self, &output).map(|()| output),
            None => Err(anyhow::anyhow!("{name} is gone")),
        };
        match switched {
            Ok(output) => {
                let now = self.told_of(&output);
                if let Some(display) = self
                    .hdr
                    .displays
                    .iter_mut()
                    .find(|display| display.resource == *resource)
                {
                    tell(display, now, true);
                }
                self.hdr_refresh();
            }
            Err(error) => {
                warn!("{name} is left as it was: {error}");
                resource.failed();
            }
        }
    }
}

fn tell(display: &mut Display, now: Told, always: bool) {
    if !always && display.told == Some(now) {
        return;
    }
    display.told = Some(now);
    let resource = &display.resource;
    resource.capable(u32::from(now.hdr.is_some()));
    resource.enabled(u32::from(now.hdr == Some(true)));
    if resource.version() >= 2 {
        resource.ten_bit_capable(u32::from(now.ten_bit.is_some()));
        resource.ten_bit(u32::from(now.ten_bit == Some(true)));
    }
    if resource.version() >= 3
        && let Some((drawn, default, said)) = now.peak
    {
        resource.peak(drawn, default, u32::from(said));
    }
    if resource.version() >= 3
        && let Some(level) = now.picture
    {
        resource.picture_brightness(level);
    }
    resource.done();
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
            if let Some(output) = state.head_named(&display.name) {
                tell(&mut display, state.told_of(&output), true);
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
            meridian_hdr_display_v1::Request::SetEnabled { enabled } => {
                state.switch(resource, &name, |state, output| {
                    state.switch_hdr(output, enabled != 0)
                });
            }
            meridian_hdr_display_v1::Request::SetPictureBrightness { level } => {
                state.switch(resource, &name, |state, output| {
                    let level = f64::from(level.min(1000)) / 1000.0;
                    state.backend.set_picture_brightness(output, level)
                });
            }
            meridian_hdr_display_v1::Request::SetTenBit { enabled } => {
                state.switch(resource, &name, |state, output| {
                    state.backend.set_ten_bit(output, enabled != 0)?;
                    info!(name = output.name(), ten_bit = enabled != 0, "colour depth");
                    state.backend.flip_next_frame(output);
                    state.queue_frame();
                    Ok(())
                });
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
