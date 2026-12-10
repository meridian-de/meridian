//! A pager: lists the workspaces over ext-workspace-v1, as panels do, and
//! asks for one to be shown.

use std::os::unix::net::UnixStream;

use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{wl_output::WlOutput, wl_registry},
};
use wayland_protocols::ext::workspace::v1::client::{
    ext_workspace_group_handle_v1::{self, ExtWorkspaceGroupHandleV1},
    ext_workspace_handle_v1::{self, ExtWorkspaceHandleV1},
    ext_workspace_manager_v1::{self, ExtWorkspaceManagerV1},
};

/// A workspace as the pager was told of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Workspace {
    pub name: String,
    pub coordinates: Vec<u32>,
    pub active: bool,
    pub urgent: bool,
}

pub struct Pager {
    queue: EventQueue<Told>,
    manager: ExtWorkspaceManagerV1,
    told: Told,
    _output: WlOutput,
}

#[derive(Default)]
struct Told {
    workspaces: Vec<(ExtWorkspaceHandleV1, Workspace)>,
    grouped: Vec<ExtWorkspaceHandleV1>,
    outputs: usize,
    groups: usize,
    done: usize,
}

impl Pager {
    pub fn new(stream: UnixStream) -> Self {
        let connection = Connection::from_socket(stream).expect("a connection");
        let (globals, mut queue) = registry_queue_init::<Told>(&connection).expect("the globals");
        let handle = queue.handle();
        let output: WlOutput = globals.bind(&handle, 1..=4, ()).expect("wl_output");
        let manager: ExtWorkspaceManagerV1 = globals
            .bind(&handle, 1..=1, ())
            .expect("ext_workspace_manager_v1");
        let mut told = Told::default();
        queue.roundtrip(&mut told).expect("the workspaces");
        Self {
            queue,
            manager,
            told,
            _output: output,
        }
    }

    /// What it knows once the compositor has answered, taken from the last
    /// `done`.
    pub fn workspaces(&mut self) -> Vec<Workspace> {
        self.queue
            .roundtrip(&mut self.told)
            .expect("the workspaces");
        self.told
            .workspaces
            .iter()
            .filter(|(handle, _)| self.told.grouped.contains(handle))
            .map(|(_, workspace)| workspace.clone())
            .collect()
    }

    /// How many outputs the groups are on.
    pub fn outputs(&self) -> usize {
        self.told.outputs
    }

    pub fn groups(&self) -> usize {
        self.told.groups
    }

    pub fn done(&self) -> usize {
        self.told.done
    }

    pub fn activate(&mut self, name: &str) {
        let handle = self
            .told
            .workspaces
            .iter()
            .find(|(_, workspace)| workspace.name == name)
            .map_or_else(
                || panic!("no workspace named {name}"),
                |(handle, _)| handle.clone(),
            );
        handle.activate();
        self.manager.commit();
        self.queue.roundtrip(&mut self.told).expect("the commit");
    }
}

impl Dispatch<ExtWorkspaceManagerV1, ()> for Told {
    fn event(
        told: &mut Self,
        _: &ExtWorkspaceManagerV1,
        event: ext_workspace_manager_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_workspace_manager_v1::Event::Workspace { workspace } => {
                told.workspaces.push((
                    workspace,
                    Workspace {
                        name: String::new(),
                        coordinates: Vec::new(),
                        active: false,
                        urgent: false,
                    },
                ));
            }
            ext_workspace_manager_v1::Event::WorkspaceGroup { .. } => told.groups += 1,
            ext_workspace_manager_v1::Event::Done => told.done += 1,
            _ => {}
        }
    }

    wayland_client::event_created_child!(Told, ExtWorkspaceManagerV1, [
        ext_workspace_manager_v1::EVT_WORKSPACE_GROUP_OPCODE => (ExtWorkspaceGroupHandleV1, ()),
        ext_workspace_manager_v1::EVT_WORKSPACE_OPCODE => (ExtWorkspaceHandleV1, ()),
    ]);
}

impl Dispatch<ExtWorkspaceGroupHandleV1, ()> for Told {
    fn event(
        told: &mut Self,
        _: &ExtWorkspaceGroupHandleV1,
        event: ext_workspace_group_handle_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_workspace_group_handle_v1::Event::WorkspaceEnter { workspace } => {
                told.grouped.push(workspace);
            }
            ext_workspace_group_handle_v1::Event::WorkspaceLeave { workspace } => {
                told.grouped.retain(|grouped| *grouped != workspace);
            }
            ext_workspace_group_handle_v1::Event::OutputEnter { .. } => told.outputs += 1,
            ext_workspace_group_handle_v1::Event::OutputLeave { .. } => told.outputs -= 1,
            ext_workspace_group_handle_v1::Event::Removed => told.groups -= 1,
            _ => {}
        }
    }
}

impl Dispatch<ExtWorkspaceHandleV1, ()> for Told {
    fn event(
        told: &mut Self,
        handle: &ExtWorkspaceHandleV1,
        event: ext_workspace_handle_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_workspace_handle_v1::Event::Removed = event {
            told.workspaces.retain(|(listed, _)| listed != handle);
            handle.destroy();
            return;
        }
        let Some((_, workspace)) = told
            .workspaces
            .iter_mut()
            .find(|(listed, _)| listed == handle)
        else {
            return;
        };
        match event {
            ext_workspace_handle_v1::Event::Name { name } => workspace.name = name,
            ext_workspace_handle_v1::Event::Coordinates { coordinates } => {
                workspace.coordinates = coordinates
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|&bytes| u32::from_ne_bytes(bytes))
                    .collect();
            }
            ext_workspace_handle_v1::Event::State { state } => {
                let state = match state {
                    WEnum::Value(state) => state,
                    WEnum::Unknown(_) => ext_workspace_handle_v1::State::empty(),
                };
                workspace.active = state.contains(ext_workspace_handle_v1::State::Active);
                workspace.urgent = state.contains(ext_workspace_handle_v1::State::Urgent);
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Told {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlOutput, ()> for Told {
    fn event(
        _: &mut Self,
        _: &WlOutput,
        _: <WlOutput as Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
