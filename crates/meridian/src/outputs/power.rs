//! wlr-output-power-management: displays turned dark and lit again, staying
//! in the layout all the while. Any input lights them all.

use wayland_protocols_wlr::output_power_management::v1::server::{
    zwlr_output_power_manager_v1::{self, ZwlrOutputPowerManagerV1},
    zwlr_output_power_v1::{self, Mode, ZwlrOutputPowerV1},
};
use wayland_server::{Client, DataInit, DisplayHandle, New, WEnum, backend::ClientId};

use crate::{
    dispatch::{Binds, Requests},
    outputs::Output,
    security::unsandboxed,
    state::State,
};

#[derive(Debug, Default)]
pub struct PowerManagement {
    controls: Vec<(ZwlrOutputPowerV1, Output)>,
}

impl PowerManagement {
    pub fn new(display: &DisplayHandle) -> Self {
        display.create_global::<State, ZwlrOutputPowerManagerV1, _>(1, ManagerGlobal);
        Self::default()
    }
}

impl State {
    /// Whether an output in the layout is lit.
    pub fn lit(&self, output: &Output) -> bool {
        self.enabled(output) && !self.shell.unlit.contains(output)
    }

    pub(crate) fn displays_dark(&self) -> bool {
        let mut outputs = self
            .shell
            .outputs
            .iter()
            .filter(|output| self.enabled(output));
        outputs.next().is_some_and(|first| !self.lit(first))
            && outputs.all(|output| !self.lit(output))
    }

    pub(crate) fn set_lit(&mut self, output: &Output, lit: bool) {
        if !self.enabled(output) || self.lit(output) == lit {
            return;
        }
        let was_dark = self.displays_dark();
        if lit {
            self.shell.unlit.retain(|other| other != output);
        } else {
            self.shell.unlit.push(output.clone());
        }
        if self.displays_dark() != was_dark {
            self.darkness_changed();
        }
        self.tell_power(output);
        self.count_screen_time();
        self.reconsider_light();
        self.reconsider_accelerometer();
        self.reconsider_proximity();
    }

    pub(crate) fn wake_outputs(&mut self) {
        let unlit = std::mem::take(&mut self.shell.unlit);
        let (kept, unlit): (Vec<_>, Vec<_>) = unlit
            .into_iter()
            .partition(|output| self.nobody_watches(output));
        self.shell.unlit = kept;
        for output in &unlit {
            self.tell_power(output);
        }
        if !unlit.is_empty() {
            self.count_screen_time();
            self.reconsider_light();
            self.reconsider_accelerometer();
            self.reconsider_proximity();
        }
    }

    pub(crate) fn power_gone(&mut self, output: &Output) {
        self.power.controls.retain(|(control, controlled)| {
            let gone = controlled == output;
            if gone {
                control.failed();
            }
            !gone
        });
    }

    fn tell_power(&self, output: &Output) {
        let mode = if self.lit(output) {
            Mode::On
        } else {
            Mode::Off
        };
        for (control, _) in self
            .power
            .controls
            .iter()
            .filter(|(_, controlled)| controlled == output)
        {
            control.mode(mode);
        }
    }
}

#[derive(Debug)]
struct ManagerGlobal;

impl Binds<ZwlrOutputPowerManagerV1> for ManagerGlobal {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<ZwlrOutputPowerManagerV1>,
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

impl Requests<ZwlrOutputPowerManagerV1> for Manager {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        _resource: &ZwlrOutputPowerManagerV1,
        request: zwlr_output_power_manager_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        if let zwlr_output_power_manager_v1::Request::GetOutputPower { id, output } = request {
            let output = Output::from_resource(&output);
            let control = data_init.init(id, Control);
            match output.filter(|output| state.enabled(output)) {
                Some(output) => {
                    control.mode(if state.lit(&output) {
                        Mode::On
                    } else {
                        Mode::Off
                    });
                    state.power.controls.push((control, output));
                }
                None => control.failed(),
            }
        }
    }
}

#[derive(Debug)]
struct Control;

impl Requests<ZwlrOutputPowerV1> for Control {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &ZwlrOutputPowerV1,
        request: zwlr_output_power_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        let zwlr_output_power_v1::Request::SetMode { mode } = request else {
            return;
        };
        let Some(output) = state
            .power
            .controls
            .iter()
            .find(|(control, _)| control == resource)
            .map(|(_, output)| output.clone())
        else {
            return;
        };
        match mode {
            WEnum::Value(mode) if state.enabled(&output) => {
                state.set_lit(&output, mode == Mode::On);
            }
            _ => resource.failed(),
        }
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &ZwlrOutputPowerV1) {
        state
            .power
            .controls
            .retain(|(control, _)| control != resource);
    }
}
