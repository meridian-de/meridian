//! wlr-gamma-control: an app such as a color-temperature tool setting a
//! display's gamma ramps itself, one app a display at a time. The night
//! light gives way on that display while it does, and comes back as the
//! app lets go.

use std::{fs::File, os::unix::fs::FileExt};

use smithay::{
    reexports::{
        wayland_protocols_wlr::gamma_control::v1::server::{
            zwlr_gamma_control_manager_v1::{self, ZwlrGammaControlManagerV1},
            zwlr_gamma_control_v1::{self, ZwlrGammaControlV1},
        },
        wayland_server::{Client, DataInit, DisplayHandle, New, Resource, backend::ClientId},
    },
    wayland::{Dispatch2, GlobalDispatch2},
};
use tracing::warn;

use crate::outputs::Output;
use crate::{security::unsandboxed, state::State};

/// Red, green and blue, each a ramp of 16-bit entries.
pub type Ramps = [Vec<u16>; 3];

#[derive(Debug, Default)]
pub struct GammaControls {
    held: Vec<(ZwlrGammaControlV1, Output)>,
}

impl GammaControls {
    pub fn new(display: &DisplayHandle) -> Self {
        display.create_global::<State, ZwlrGammaControlManagerV1, _>(1, ManagerGlobal);
        Self::default()
    }

    /// Whether an app holds an output's ramps.
    pub fn held(&self, output: &Output) -> bool {
        self.held.iter().any(|(_, held)| held == output)
    }
}

impl State {
    pub(crate) fn gamma_gone(&mut self, output: &Output) {
        self.gamma.held.retain(|(control, held)| {
            let gone = held == output;
            if gone {
                control.failed();
            }
            !gone
        });
    }

    fn release_gamma(&mut self, control: &ZwlrGammaControlV1) {
        let Some(index) = self.gamma.held.iter().position(|(held, _)| held == control) else {
            return;
        };
        let (_, output) = self.gamma.held.remove(index);
        self.backend.set_gamma(&output, None);
    }
}

fn read_ramps(file: &File, size: usize) -> Option<Ramps> {
    let length = file.metadata().ok()?.len();
    if length != (size * 3 * 2) as u64 {
        return None;
    }
    let mut bytes = vec![0; size * 3 * 2];
    file.read_exact_at(&mut bytes, 0).ok()?;
    let entries: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|pair| u16::from_ne_bytes([pair[0], pair[1]]))
        .collect();
    let mut channels = entries.chunks_exact(size).map(<[u16]>::to_vec);
    Some([channels.next()?, channels.next()?, channels.next()?])
}

#[derive(Debug)]
struct ManagerGlobal;

impl GlobalDispatch2<ZwlrGammaControlManagerV1, State> for ManagerGlobal {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<ZwlrGammaControlManagerV1>,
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

impl Dispatch2<ZwlrGammaControlManagerV1, State> for Manager {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        _resource: &ZwlrGammaControlManagerV1,
        request: zwlr_gamma_control_manager_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        let zwlr_gamma_control_manager_v1::Request::GetGammaControl { id, output } = request else {
            return;
        };
        let control = data_init.init(id, Control);
        let free = Output::from_resource(&output)
            .filter(|output| state.enabled(output) && !state.gamma.held(output));
        let size = free
            .as_ref()
            .and_then(|output| state.backend.gamma_size(output));
        match (free, size) {
            (Some(output), Some(size)) => {
                control.gamma_size(size as u32);
                state.gamma.held.push((control, output));
            }
            _ => control.failed(),
        }
    }
}

#[derive(Debug)]
struct Control;

impl Dispatch2<ZwlrGammaControlV1, State> for Control {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &ZwlrGammaControlV1,
        request: zwlr_gamma_control_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        let zwlr_gamma_control_v1::Request::SetGamma { fd } = request else {
            return;
        };
        let Some(output) = state
            .gamma
            .held
            .iter()
            .find(|(control, _)| control == resource)
            .map(|(_, output)| output.clone())
        else {
            return;
        };
        let Some(size) = state.backend.gamma_size(&output) else {
            resource.failed();
            state.release_gamma(resource);
            return;
        };
        let Some(ramps) = read_ramps(&File::from(fd), size) else {
            resource.post_error(
                zwlr_gamma_control_v1::Error::InvalidGamma,
                format!("gamma tables are three ramps of {size} entries"),
            );
            return;
        };
        if !state.backend.set_gamma(&output, Some(ramps)) {
            warn!("{} kept its gamma ramps", output.name());
            resource.failed();
            state.release_gamma(resource);
        }
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &ZwlrGammaControlV1) {
        state.release_gamma(resource);
    }
}
