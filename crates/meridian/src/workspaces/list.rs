//! ext-workspace-v1: panels and docks see the workspaces, one group of them
//! on every output, which is shown, and ask for one to be shown. They are
//! told on every frame of what changed since the last.

use smithay::{
    output::Output,
    reexports::{
        wayland_protocols::ext::workspace::v1::server::{
            ext_workspace_group_handle_v1::{self, ExtWorkspaceGroupHandleV1, GroupCapabilities},
            ext_workspace_handle_v1::{self, ExtWorkspaceHandleV1, WorkspaceCapabilities},
            ext_workspace_manager_v1::{self, ExtWorkspaceManagerV1},
        },
        wayland_server::{
            Client, DataInit, DisplayHandle, New, Resource, backend::ClientId,
            protocol::wl_output::WlOutput,
        },
    },
    wayland::{Dispatch2, GlobalDispatch2},
};

use super::WorkspaceId;
use crate::{security::unsandboxed, state::State};

const VERSION: u32 = 1;

/// A workspace as it is told: its place, from 0, and whether it is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Listed {
    pub id: WorkspaceId,
    pub index: usize,
    pub active: bool,
}

#[derive(Debug)]
pub struct WorkspaceList {
    display: DisplayHandle,
    managers: Vec<Manager>,
}

#[derive(Debug)]
struct Manager {
    resource: ExtWorkspaceManagerV1,
    group: ExtWorkspaceGroupHandleV1,
    entered: Vec<WlOutput>,
    handles: Vec<Handle>,
    asked: Option<WorkspaceId>,
}

#[derive(Debug)]
struct Handle {
    resource: ExtWorkspaceHandleV1,
    told: Listed,
}

impl WorkspaceList {
    pub fn new(display: &DisplayHandle) -> Self {
        display.create_global::<State, ExtWorkspaceManagerV1, _>(VERSION, ManagerGlobal);
        Self {
            display: display.clone(),
            managers: Vec::new(),
        }
    }

    /// Tells every client of the workspaces as they are: those gone are
    /// removed, those new announced, and the rest told what changed.
    pub fn publish(&mut self, workspaces: &[Listed], outputs: &[Output]) {
        for manager in &mut self.managers {
            if manager.tell(&self.display, workspaces, outputs) {
                manager.resource.done();
            }
        }
    }

    fn manager_mut(&mut self, resource: &ExtWorkspaceManagerV1) -> Option<&mut Manager> {
        self.managers
            .iter_mut()
            .find(|manager| manager.resource == *resource)
    }
}

impl Manager {
    fn tell(&mut self, display: &DisplayHandle, workspaces: &[Listed], outputs: &[Output]) -> bool {
        let mut changed = false;
        let group = &self.group;
        self.handles.retain(|handle| {
            let kept = workspaces.iter().any(|listed| listed.id == handle.told.id);
            if !kept {
                if group.is_alive() {
                    group.workspace_leave(&handle.resource);
                }
                handle.resource.removed();
                changed = true;
            }
            kept
        });
        for listed in workspaces {
            match self
                .handles
                .iter_mut()
                .find(|handle| handle.told.id == listed.id)
            {
                Some(handle) => changed |= handle.tell(*listed),
                None => {
                    if let Some(handle) = self.announce(display, *listed) {
                        self.handles.push(handle);
                        changed = true;
                    }
                }
            }
        }
        changed | self.enter_outputs(outputs)
    }

    fn announce(&self, display: &DisplayHandle, listed: Listed) -> Option<Handle> {
        let client = self.resource.client()?;
        let resource = client
            .create_resource::<ExtWorkspaceHandleV1, _, State>(
                display,
                self.resource.version(),
                HandleData(listed.id),
            )
            .ok()?;
        self.resource.workspace(&resource);
        resource.id(listed.id.0.to_string());
        resource.capabilities(WorkspaceCapabilities::Activate);
        send(&resource, listed);
        if self.group.is_alive() {
            self.group.workspace_enter(&resource);
        }
        Some(Handle {
            resource,
            told: listed,
        })
    }

    fn enter_outputs(&mut self, outputs: &[Output]) -> bool {
        if !self.group.is_alive() {
            return false;
        }
        let on: Vec<WlOutput> = self
            .resource
            .client()
            .map(|client| {
                outputs
                    .iter()
                    .flat_map(|output| output.client_outputs(&client))
                    .collect()
            })
            .unwrap_or_default();
        let mut changed = false;
        let group = &self.group;
        self.entered.retain(|output| {
            let stays = on.contains(output);
            if !stays {
                group.output_leave(output);
                changed = true;
            }
            stays
        });
        for output in on {
            if !self.entered.contains(&output) {
                group.output_enter(&output);
                self.entered.push(output);
                changed = true;
            }
        }
        changed
    }
}

impl Handle {
    fn tell(&mut self, listed: Listed) -> bool {
        if self.told == listed {
            return false;
        }
        self.told = listed;
        send(&self.resource, listed);
        true
    }
}

fn send(resource: &ExtWorkspaceHandleV1, listed: Listed) {
    resource.name((listed.index + 1).to_string());
    let coordinate = u32::try_from(listed.index).unwrap_or(u32::MAX);
    resource.coordinates(coordinate.to_ne_bytes().to_vec());
    resource.state(if listed.active {
        ext_workspace_handle_v1::State::Active
    } else {
        ext_workspace_handle_v1::State::empty()
    });
}

impl State {
    pub(crate) fn publish_workspaces(&mut self) {
        let active = self.shell.workspaces.active();
        let workspaces: Vec<Listed> = self
            .shell
            .workspaces
            .ids()
            .iter()
            .enumerate()
            .map(|(index, &id)| Listed {
                id,
                index,
                active: id == active,
            })
            .collect();
        self.workspace_list
            .publish(&workspaces, &self.shell.outputs);
    }
}

#[derive(Debug)]
struct ManagerGlobal;

impl GlobalDispatch2<ExtWorkspaceManagerV1, State> for ManagerGlobal {
    fn bind(
        &self,
        state: &mut State,
        display: &DisplayHandle,
        client: &Client,
        resource: New<ExtWorkspaceManagerV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        let resource = data_init.init(resource, ManagerData);
        let Ok(group) = client.create_resource::<ExtWorkspaceGroupHandleV1, _, State>(
            display,
            resource.version(),
            GroupData,
        ) else {
            return;
        };
        resource.workspace_group(&group);
        group.capabilities(GroupCapabilities::empty());
        state.workspace_list.managers.push(Manager {
            resource,
            group,
            entered: Vec::new(),
            handles: Vec::new(),
            asked: None,
        });
        state.publish_workspaces();
    }

    fn can_view(&self, client: &Client) -> bool {
        unsandboxed(client)
    }
}

#[derive(Debug)]
struct ManagerData;

impl Dispatch2<ExtWorkspaceManagerV1, State> for ManagerData {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &ExtWorkspaceManagerV1,
        request: ext_workspace_manager_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        match request {
            ext_workspace_manager_v1::Request::Commit => {
                let asked = state
                    .workspace_list
                    .manager_mut(resource)
                    .and_then(|manager| manager.asked.take());
                if let Some(index) = asked.and_then(|id| state.shell.workspaces.index_of(id)) {
                    state.switch_workspace(index);
                }
            }
            ext_workspace_manager_v1::Request::Stop => {
                state
                    .workspace_list
                    .managers
                    .retain(|manager| manager.resource != *resource);
                resource.finished();
            }
            _ => {}
        }
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &ExtWorkspaceManagerV1) {
        state
            .workspace_list
            .managers
            .retain(|manager| manager.resource != *resource);
    }
}

#[derive(Debug)]
struct GroupData;

impl Dispatch2<ExtWorkspaceGroupHandleV1, State> for GroupData {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &ExtWorkspaceGroupHandleV1,
        _request: ext_workspace_group_handle_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
    }
}

#[derive(Debug)]
struct HandleData(WorkspaceId);

impl Dispatch2<ExtWorkspaceHandleV1, State> for HandleData {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &ExtWorkspaceHandleV1,
        request: ext_workspace_handle_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        if let ext_workspace_handle_v1::Request::Activate = request
            && let Some(manager) = state.workspace_list.managers.iter_mut().find(|manager| {
                manager
                    .handles
                    .iter()
                    .any(|handle| handle.resource == *resource)
            })
        {
            manager.asked = Some(self.0);
        }
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &ExtWorkspaceHandleV1) {
        for manager in &mut state.workspace_list.managers {
            manager
                .handles
                .retain(|handle| handle.resource != *resource);
        }
    }
}
