//! wlr-output-management: clients list the displays with their modes, and
//! set where each sits, at what mode, scale and turn, or take it out of the
//! layout.

use std::sync::{Arc, Mutex};

use smithay::{
    output::{Mode, Output},
    reexports::{
        wayland_protocols_wlr::output_management::v1::server::{
            zwlr_output_configuration_head_v1::{self, ZwlrOutputConfigurationHeadV1},
            zwlr_output_configuration_v1::{self, ZwlrOutputConfigurationV1},
            zwlr_output_head_v1::{self, AdaptiveSyncState, ZwlrOutputHeadV1},
            zwlr_output_manager_v1::{self, ZwlrOutputManagerV1},
            zwlr_output_mode_v1::ZwlrOutputModeV1,
        },
        wayland_server::{
            Client, DataInit, DisplayHandle, New, Resource, WEnum, backend::ClientId,
        },
    },
    utils::{Logical, Point, Transform},
    wayland::{Dispatch2, GlobalDispatch2},
};

use super::{Change, Setting};
use crate::{security::unsandboxed, shell::output_area, state::State};

const VERSION: u32 = 4;

#[derive(Debug, Clone, PartialEq)]
struct Described {
    name: String,
    description: String,
    make: String,
    model: String,
    serial_number: String,
    physical_size: (i32, i32),
    modes: Vec<Mode>,
    preferred: Option<Mode>,
    current: Option<Current>,
}

#[derive(Debug, Clone, PartialEq)]
struct Current {
    mode: Mode,
    position: Point<i32, Logical>,
    transform: Transform,
    scale: f64,
    variable_refresh_rate: bool,
}

#[derive(Debug)]
pub struct OutputManagement {
    display: DisplayHandle,
    managers: Vec<ZwlrOutputManagerV1>,
    listed: Vec<Listed>,
    serial: u32,
}

#[derive(Debug)]
struct Listed {
    output: Output,
    described: Described,
    heads: Vec<Head>,
}

#[derive(Debug)]
struct Head {
    resource: ZwlrOutputHeadV1,
    modes: Vec<(Mode, ZwlrOutputModeV1)>,
}

impl OutputManagement {
    pub fn new(display: &DisplayHandle) -> Self {
        display.create_global::<State, ZwlrOutputManagerV1, _>(VERSION, ManagerGlobal);
        Self {
            display: display.clone(),
            managers: Vec::new(),
            listed: Vec::new(),
            serial: 0,
        }
    }

    fn publish(&mut self, displays: Vec<(Output, Described)>) {
        let unchanged = displays.len() == self.listed.len()
            && displays
                .iter()
                .zip(&self.listed)
                .all(|((output, described), listed)| {
                    *output == listed.output && *described == listed.described
                });
        if unchanged {
            return;
        }
        self.serial = self.serial.wrapping_add(1);
        self.listed.retain(|listed| {
            let kept = displays.iter().any(|(output, _)| *output == listed.output);
            if !kept {
                for head in &listed.heads {
                    for (_, mode) in &head.modes {
                        mode.finished();
                    }
                    head.resource.finished();
                }
            }
            kept
        });
        for (output, described) in displays {
            let position = self
                .listed
                .iter()
                .position(|listed| listed.output == output);
            if let Some(index) = position {
                let listed = &mut self.listed[index];
                for head in &mut listed.heads {
                    head.tell(&self.display, Some(&listed.described), &described);
                }
                listed.described = described;
            } else {
                let heads = self
                    .managers
                    .iter()
                    .filter_map(|manager| announce(&self.display, manager, &output, &described))
                    .collect();
                self.listed.push(Listed {
                    output,
                    described,
                    heads,
                });
            }
        }
        for manager in &self.managers {
            manager.done(self.serial);
        }
    }
}

fn describe(make: &str, model: &str, connector: &str) -> String {
    let named = [make, model]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if named.is_empty() {
        connector.to_owned()
    } else {
        format!("{named} ({connector})")
    }
}

fn announce(
    display: &DisplayHandle,
    manager: &ZwlrOutputManagerV1,
    output: &Output,
    described: &Described,
) -> Option<Head> {
    let client = manager.client()?;
    let resource = client
        .create_resource::<ZwlrOutputHeadV1, _, State>(
            display,
            manager.version(),
            HeadData(output.clone()),
        )
        .ok()?;
    manager.head(&resource);
    let mut head = Head {
        resource,
        modes: Vec::new(),
    };
    head.tell(display, None, described);
    Some(head)
}

impl Head {
    fn tell(&mut self, display: &DisplayHandle, before: Option<&Described>, now: &Described) {
        let head = &self.resource;
        let version = head.version();
        if before.is_none() {
            head.name(now.name.clone());
            head.description(now.description.clone());
            if now.physical_size != (0, 0) {
                head.physical_size(now.physical_size.0, now.physical_size.1);
            }
            if version >= 2 {
                head.make(now.make.clone());
                head.model(now.model.clone());
                head.serial_number(now.serial_number.clone());
            }
        }
        self.modes.retain(|(mode, resource)| {
            let kept = now.modes.contains(mode);
            if !kept {
                resource.finished();
            }
            kept
        });
        for &mode in &now.modes {
            if self.modes.iter().any(|(known, _)| *known == mode) {
                continue;
            }
            let Some(resource) = head.client().and_then(|client| {
                client
                    .create_resource::<ZwlrOutputModeV1, _, State>(display, version, ModeData(mode))
                    .ok()
            }) else {
                continue;
            };
            head.mode(&resource);
            resource.size(mode.size.w, mode.size.h);
            if mode.refresh > 0 {
                resource.refresh(mode.refresh);
            }
            if now.preferred == Some(mode) {
                resource.preferred();
            }
            self.modes.push((mode, resource));
        }
        let was = before.and_then(|before| before.current.as_ref());
        if before.is_none() || was.is_some() != now.current.is_some() {
            head.enabled(i32::from(now.current.is_some()));
        }
        let Some(current) = &now.current else {
            return;
        };
        if was.is_none_or(|was| was.mode != current.mode)
            && let Some((_, mode)) = self.modes.iter().find(|(mode, _)| *mode == current.mode)
        {
            head.current_mode(mode);
        }
        if was.is_none_or(|was| was.position != current.position) {
            head.position(current.position.x, current.position.y);
        }
        if was.is_none_or(|was| was.transform != current.transform) {
            head.transform(current.transform.into());
        }
        if was.is_none_or(|was| was.scale.to_bits() != current.scale.to_bits()) {
            head.scale(current.scale);
        }
        if version >= 4
            && was.is_none_or(|was| was.variable_refresh_rate != current.variable_refresh_rate)
        {
            head.adaptive_sync(if current.variable_refresh_rate {
                AdaptiveSyncState::Enabled
            } else {
                AdaptiveSyncState::Disabled
            });
        }
    }
}

impl State {
    pub(crate) fn publish_outputs(&mut self) {
        let displays = self
            .heads
            .iter()
            .map(|head| {
                let output = &head.output;
                let properties = output.physical_properties();
                let mut modes = output.modes();
                let current = output.current_mode().filter(|_| self.enabled(output));
                if let Some(mode) = current
                    && !modes.contains(&mode)
                {
                    modes.push(mode);
                }
                let described = Described {
                    name: output.name(),
                    description: describe(&properties.make, &properties.model, &output.name()),
                    make: properties.make,
                    model: properties.model,
                    serial_number: properties.serial_number,
                    physical_size: (properties.size.w, properties.size.h),
                    modes,
                    preferred: output.preferred_mode(),
                    current: current.map(|mode| Current {
                        mode,
                        position: output_area(output).loc,
                        transform: output.current_transform(),
                        scale: output.current_scale().fractional_scale(),
                        variable_refresh_rate: head.variable_refresh_rate,
                    }),
                };
                (output.clone(), described)
            })
            .collect();
        self.output_management.publish(displays);
        self.hdr_refresh();
    }
}

#[derive(Debug)]
struct ManagerGlobal;

impl GlobalDispatch2<ZwlrOutputManagerV1, State> for ManagerGlobal {
    fn bind(
        &self,
        state: &mut State,
        display: &DisplayHandle,
        _client: &Client,
        resource: New<ZwlrOutputManagerV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        let manager = data_init.init(resource, ManagerData);
        let management = &mut state.output_management;
        for listed in &mut management.listed {
            listed.heads.extend(announce(
                display,
                &manager,
                &listed.output,
                &listed.described,
            ));
        }
        manager.done(management.serial);
        management.managers.push(manager);
    }

    fn can_view(&self, client: &Client) -> bool {
        unsandboxed(client)
    }
}

#[derive(Debug)]
struct ManagerData;

impl Dispatch2<ZwlrOutputManagerV1, State> for ManagerData {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &ZwlrOutputManagerV1,
        request: zwlr_output_manager_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        match request {
            zwlr_output_manager_v1::Request::CreateConfiguration { id, serial } => {
                data_init.init(
                    id,
                    ConfigurationData {
                        serial,
                        pending: Mutex::default(),
                    },
                );
            }
            zwlr_output_manager_v1::Request::Stop => {
                state
                    .output_management
                    .managers
                    .retain(|manager| manager != resource);
                resource.finished();
            }
            _ => {}
        }
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &ZwlrOutputManagerV1) {
        state
            .output_management
            .managers
            .retain(|manager| manager != resource);
    }
}

#[derive(Debug)]
struct HeadData(Output);

impl Dispatch2<ZwlrOutputHeadV1, State> for HeadData {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &ZwlrOutputHeadV1,
        _request: zwlr_output_head_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &ZwlrOutputHeadV1) {
        for listed in &mut state.output_management.listed {
            listed.heads.retain(|head| head.resource != *resource);
        }
    }
}

#[derive(Debug)]
struct ModeData(Mode);

impl Dispatch2<ZwlrOutputModeV1, State> for ModeData {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &ZwlrOutputModeV1,
        _request: <ZwlrOutputModeV1 as Resource>::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
    }
}

#[derive(Debug)]
struct ConfigurationData {
    serial: u32,
    pending: Mutex<Pending>,
}

#[derive(Debug, Default)]
struct Pending {
    displays: Vec<(Output, Asked)>,
    used: bool,
}

#[derive(Debug)]
enum Asked {
    Enabled(Arc<Mutex<Change>>),
    Disabled,
}

impl Dispatch2<ZwlrOutputConfigurationV1, State> for ConfigurationData {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &ZwlrOutputConfigurationV1,
        request: zwlr_output_configuration_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        use zwlr_output_configuration_v1::{Error, Request};
        let mut pending = self.pending.lock().expect("the configuration asked for");
        if pending.used && !matches!(request, Request::Destroy) {
            resource.post_error(Error::AlreadyUsed, "the configuration was already used");
            return;
        }
        let mut configure = |head: &ZwlrOutputHeadV1, asked: Asked| {
            let Some(HeadData(output)) = head.data::<HeadData>() else {
                return;
            };
            if pending.displays.iter().any(|(known, _)| known == output) {
                resource.post_error(
                    Error::AlreadyConfiguredHead,
                    "the head is already configured",
                );
                return;
            }
            pending.displays.push((output.clone(), asked));
        };
        match request {
            Request::EnableHead { id, head } => {
                let change = Arc::new(Mutex::new(Change::default()));
                data_init.init(id, ConfigurationHeadData(Arc::clone(&change)));
                configure(&head, Asked::Enabled(change));
            }
            Request::DisableHead { head } => configure(&head, Asked::Disabled),
            Request::Apply | Request::Test => {
                pending.used = true;
                if self.serial != state.output_management.serial {
                    resource.cancelled();
                    return;
                }
                let every = state.heads.iter().all(|head| {
                    pending
                        .displays
                        .iter()
                        .any(|(output, _)| *output == head.output)
                });
                if !every {
                    resource.post_error(Error::UnconfiguredHead, "a head is not configured");
                    return;
                }
                let settings = pending
                    .displays
                    .iter()
                    .map(|(output, asked)| {
                        let setting = match asked {
                            Asked::Enabled(change) => Setting::Enabled(
                                change.lock().expect("the change to the head").clone(),
                            ),
                            Asked::Disabled => Setting::Disabled,
                        };
                        (output.clone(), setting)
                    })
                    .collect();
                let test_only = matches!(request, Request::Test);
                match state.configure_outputs(settings, test_only) {
                    Ok(()) => resource.succeeded(),
                    Err(error) => {
                        tracing::warn!("display configuration refused: {error}");
                        resource.failed();
                    }
                }
            }
            _ => {}
        }
    }
}

#[derive(Debug)]
struct ConfigurationHeadData(Arc<Mutex<Change>>);

impl Dispatch2<ZwlrOutputConfigurationHeadV1, State> for ConfigurationHeadData {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &ZwlrOutputConfigurationHeadV1,
        request: zwlr_output_configuration_head_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        use zwlr_output_configuration_head_v1::Request;
        let mut change = self.0.lock().expect("the change to the head");
        match request {
            Request::SetMode { mode } => {
                change.mode = mode.data::<ModeData>().map(|ModeData(mode)| *mode);
            }
            Request::SetCustomMode {
                width,
                height,
                refresh,
            } => {
                change.mode = Some(Mode {
                    size: (width, height).into(),
                    refresh,
                });
            }
            Request::SetPosition { x, y } => change.position = Some((x, y).into()),
            Request::SetTransform {
                transform: WEnum::Value(transform),
            } => change.transform = Some(transform.into()),
            Request::SetScale { scale } => change.scale = Some(scale),
            Request::SetAdaptiveSync {
                state: WEnum::Value(state),
            } => change.variable_refresh_rate = Some(state == AdaptiveSyncState::Enabled),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::describe;

    #[test]
    fn a_display_is_described_by_make_and_model_or_else_its_connector() {
        assert_eq!(describe("Dell", "U2720Q", "DP-1"), "Dell U2720Q (DP-1)");
        assert_eq!(describe("", "Wide 27", "DP-2"), "Wide 27 (DP-2)");
        assert_eq!(describe("", "", "HEADLESS-1"), "HEADLESS-1");
    }
}
