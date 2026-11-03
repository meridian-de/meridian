//! ext-workspace-v1: panels and docks see the workspaces, a group of them
//! on each display, which is shown, and ask for one to be shown. They are
//! told on every frame of what changed since the last.

use wayland_protocols::ext::workspace::v1::server::{
    ext_workspace_group_handle_v1::{self, ExtWorkspaceGroupHandleV1, GroupCapabilities},
    ext_workspace_handle_v1::{self, ExtWorkspaceHandleV1, WorkspaceCapabilities},
    ext_workspace_manager_v1::{self, ExtWorkspaceManagerV1},
};
use wayland_server::{
    Client, DataInit, DisplayHandle, New, Resource, backend::ClientId,
    protocol::wl_output::WlOutput,
};

use super::WorkspaceId;
use crate::{
    dispatch::{Binds, Requests},
    outputs::Output,
    security::unsandboxed,
    state::State,
};

const VERSION: u32 = 1;

/// A workspace as it is told: its place in its display's row, from 0, and
/// whether it is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Listed {
    pub id: WorkspaceId,
    pub index: usize,
    pub active: bool,
    /// A window on it wants attention.
    pub urgent: bool,
    /// Another machine's display, streamed here.
    pub stream: bool,
}

/// The workspaces of a display, by its name.
#[derive(Debug)]
pub struct Listing {
    pub output: String,
    pub workspaces: Vec<Listed>,
}

#[derive(Debug)]
pub struct WorkspaceList {
    display: DisplayHandle,
    managers: Vec<Manager>,
}

#[derive(Debug)]
struct Manager {
    resource: ExtWorkspaceManagerV1,
    groups: Vec<Group>,
    handles: Vec<Handle>,
    asked: Option<WorkspaceId>,
}

#[derive(Debug)]
struct Group {
    output: String,
    resource: ExtWorkspaceGroupHandleV1,
    entered: Vec<WlOutput>,
}

#[derive(Debug)]
struct Handle {
    resource: ExtWorkspaceHandleV1,
    told: Listed,
    output: String,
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
    pub fn publish(&mut self, listings: &[Listing], outputs: &[Output]) {
        for manager in &mut self.managers {
            if manager.tell(&self.display, listings, outputs) {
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
    fn tell(&mut self, display: &DisplayHandle, listings: &[Listing], outputs: &[Output]) -> bool {
        let mut changed = false;
        let groups = &self.groups;
        self.handles.retain(|handle| {
            let kept = listings.iter().any(|listing| {
                listing.output == handle.output
                    && listing
                        .workspaces
                        .iter()
                        .any(|listed| listed.id == handle.told.id)
            });
            if !kept {
                if let Some(group) = groups.iter().find(|group| group.output == handle.output)
                    && group.resource.is_alive()
                {
                    group.resource.workspace_leave(&handle.resource);
                }
                handle.resource.removed();
                changed = true;
            }
            kept
        });
        self.groups.retain(|group| {
            let kept = listings
                .iter()
                .any(|listing| listing.output == group.output);
            if !kept {
                group.resource.removed();
                changed = true;
            }
            kept
        });
        for listing in listings {
            if !self
                .groups
                .iter()
                .any(|group| group.output == listing.output)
                && let Some(group) = self.announce_group(display, &listing.output)
            {
                self.groups.push(group);
                changed = true;
            }
            for listed in &listing.workspaces {
                match self
                    .handles
                    .iter_mut()
                    .find(|handle| handle.told.id == listed.id)
                {
                    Some(handle) => changed |= handle.tell(*listed),
                    None => {
                        if let Some(handle) = self.announce(display, &listing.output, *listed) {
                            self.handles.push(handle);
                            changed = true;
                        }
                    }
                }
            }
        }
        changed | self.enter_outputs(outputs)
    }

    fn announce_group(&self, display: &DisplayHandle, output: &str) -> Option<Group> {
        let client = self.resource.client()?;
        let resource = client
            .create_resource::<ExtWorkspaceGroupHandleV1, _, State>(
                display,
                self.resource.version(),
                GroupData,
            )
            .ok()?;
        self.resource.workspace_group(&resource);
        resource.capabilities(GroupCapabilities::empty());
        Some(Group {
            output: output.to_owned(),
            resource,
            entered: Vec::new(),
        })
    }

    fn announce(&self, display: &DisplayHandle, output: &str, listed: Listed) -> Option<Handle> {
        let client = self.resource.client()?;
        let resource = client
            .create_resource::<ExtWorkspaceHandleV1, _, State>(
                display,
                self.resource.version(),
                HandleData(listed.id),
            )
            .ok()?;
        self.resource.workspace(&resource);
        // A stream's says so, for a panel to show it apart.
        resource.id(if listed.stream {
            format!("stream-{}", listed.id.0)
        } else {
            listed.id.0.to_string()
        });
        resource.capabilities(WorkspaceCapabilities::Activate);
        send(&resource, listed);
        if let Some(group) = self.groups.iter().find(|group| group.output == output)
            && group.resource.is_alive()
        {
            group.resource.workspace_enter(&resource);
        }
        Some(Handle {
            resource,
            told: listed,
            output: output.to_owned(),
        })
    }

    fn enter_outputs(&mut self, outputs: &[Output]) -> bool {
        let client = self.resource.client();
        let mut changed = false;
        for group in &mut self.groups {
            if !group.resource.is_alive() {
                continue;
            }
            let on: Vec<WlOutput> = client
                .as_ref()
                .map(|client| {
                    outputs
                        .iter()
                        .filter(|output| output.name() == group.output)
                        .flat_map(|output| output.client_outputs(client))
                        .collect()
                })
                .unwrap_or_default();
            let resource = &group.resource;
            group.entered.retain(|output| {
                let stays = on.contains(output);
                if !stays {
                    resource.output_leave(output);
                    changed = true;
                }
                stays
            });
            for output in on {
                if !group.entered.contains(&output) {
                    group.resource.output_enter(&output);
                    group.entered.push(output);
                    changed = true;
                }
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
    let mut state = ext_workspace_handle_v1::State::empty();
    state.set(ext_workspace_handle_v1::State::Active, listed.active);
    state.set(ext_workspace_handle_v1::State::Urgent, listed.urgent);
    resource.state(state);
}

impl State {
    pub(crate) fn publish_workspaces(&mut self) {
        let listings: Vec<Listing> = self
            .shell
            .workspaces
            .rows()
            .iter()
            .map(|row| Listing {
                output: row.output.clone(),
                workspaces: row
                    .ids()
                    .iter()
                    .enumerate()
                    .map(|(index, &id)| Listed {
                        id,
                        index,
                        active: id == row.active(),
                        urgent: self
                            .shell
                            .windows
                            .iter()
                            .any(|window| window.attention && window.workspace == id),
                        stream: row.is_stream(id),
                    })
                    .collect(),
            })
            .collect();
        self.workspace_list.publish(&listings, &self.shell.outputs);
    }
}

#[derive(Debug)]
struct ManagerGlobal;

impl Binds<ExtWorkspaceManagerV1> for ManagerGlobal {
    fn bind(
        &self,
        state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<ExtWorkspaceManagerV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        let resource = data_init.init(resource, ManagerData);
        state.workspace_list.managers.push(Manager {
            resource,
            groups: Vec::new(),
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

impl Requests<ExtWorkspaceManagerV1> for ManagerData {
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
                let Some(id) = asked.filter(|&id| state.shell.workspaces.row_of(id).is_some())
                else {
                    return;
                };
                // The overview stays open, going over to the windows there.
                if state.overview_active() && !state.shell.workspaces.is_active(id) {
                    state.overview_workspace(id);
                } else {
                    state.switch_to_workspace(id);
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

impl Requests<ExtWorkspaceGroupHandleV1> for GroupData {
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

impl Requests<ExtWorkspaceHandleV1> for HandleData {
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
