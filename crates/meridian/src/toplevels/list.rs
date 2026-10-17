//! ext-foreign-toplevel-list: every window as a handle with its title, its
//! app id and an identifier that is its own for as long as it is mapped.

use smithay::{
    reexports::{
        wayland_protocols::ext::foreign_toplevel_list::v1::server::{
            ext_foreign_toplevel_handle_v1::{self, ExtForeignToplevelHandleV1},
            ext_foreign_toplevel_list_v1::{self, ExtForeignToplevelListV1},
        },
        wayland_server::{Client, DataInit, DisplayHandle, New, Resource, backend::ClientId},
    },
    wayland::{Dispatch2, GlobalDispatch2},
};

use super::management::Toplevel;
use crate::{
    security::{unguessable_name, unsandboxed},
    state::State,
    window::WindowId,
};

const VERSION: u32 = 1;

#[derive(Debug)]
pub struct ToplevelList {
    display: DisplayHandle,
    lists: Vec<ExtForeignToplevelListV1>,
    listed: Vec<Listed>,
}

#[derive(Debug)]
struct Listed {
    window: WindowId,
    identifier: String,
    title: String,
    app_id: String,
    handles: Vec<ExtForeignToplevelHandleV1>,
}

impl ToplevelList {
    pub fn new(display: &DisplayHandle) -> Self {
        display.create_global::<State, ExtForeignToplevelListV1, _>(VERSION, ListGlobal);
        Self {
            display: display.clone(),
            lists: Vec::new(),
            listed: Vec::new(),
        }
    }

    /// Tells every list of the windows as they are now: those gone are
    /// closed, those new announced, and the rest told what changed.
    pub fn publish(&mut self, toplevels: &[(WindowId, Toplevel)]) {
        self.listed.retain(|listed| {
            let kept = toplevels.iter().any(|(id, _)| *id == listed.window);
            if !kept {
                for handle in &listed.handles {
                    handle.closed();
                }
            }
            kept
        });
        for (window, toplevel) in toplevels {
            if let Some(listed) = self
                .listed
                .iter_mut()
                .find(|listed| listed.window == *window)
            {
                listed.tell(toplevel);
                continue;
            }
            // Remapped, a window is listed anew under a new identifier.
            let mut listed = Listed {
                window: *window,
                identifier: unguessable_name(),
                title: toplevel.title.clone(),
                app_id: toplevel.app_id.clone(),
                handles: Vec::new(),
            };
            for list in &self.lists {
                listed.announce(&self.display, list);
            }
            self.listed.push(listed);
        }
    }

    /// The window a handle stands for, until it is closed.
    pub fn window_of(&self, handle: &ExtForeignToplevelHandleV1) -> Option<WindowId> {
        let window = handle.data::<Handle>()?.0;
        self.listed
            .iter()
            .any(|listed| listed.window == window && listed.handles.contains(handle))
            .then_some(window)
    }

    pub fn identifier_of(&self, window: WindowId) -> Option<String> {
        self.listed
            .iter()
            .find(|listed| listed.window == window)
            .map(|listed| listed.identifier.clone())
    }

    pub fn window_by_identifier(&self, identifier: &str) -> Option<WindowId> {
        self.listed
            .iter()
            .find(|listed| listed.identifier == identifier)
            .map(|listed| listed.window)
    }
}

impl Listed {
    fn announce(&mut self, display: &DisplayHandle, list: &ExtForeignToplevelListV1) {
        let Some(client) = list.client() else {
            return;
        };
        let Ok(handle) = client.create_resource::<ExtForeignToplevelHandleV1, _, State>(
            display,
            list.version(),
            Handle(self.window),
        ) else {
            return;
        };
        list.toplevel(&handle);
        handle.identifier(self.identifier.clone());
        handle.title(self.title.clone());
        handle.app_id(self.app_id.clone());
        handle.done();
        self.handles.push(handle);
    }

    fn tell(&mut self, toplevel: &Toplevel) {
        let title = toplevel.title != self.title;
        let app_id = toplevel.app_id != self.app_id;
        if !title && !app_id {
            return;
        }
        self.title.clone_from(&toplevel.title);
        self.app_id.clone_from(&toplevel.app_id);
        for handle in &self.handles {
            if title {
                handle.title(self.title.clone());
            }
            if app_id {
                handle.app_id(self.app_id.clone());
            }
            handle.done();
        }
    }
}

#[derive(Debug)]
struct ListGlobal;

impl GlobalDispatch2<ExtForeignToplevelListV1, State> for ListGlobal {
    fn bind(
        &self,
        state: &mut State,
        display: &DisplayHandle,
        _client: &Client,
        resource: New<ExtForeignToplevelListV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        let list = data_init.init(resource, ListData);
        let toplevels = &mut state.toplevels.list;
        for listed in &mut toplevels.listed {
            listed.announce(display, &list);
        }
        toplevels.lists.push(list);
    }

    fn can_view(&self, client: &Client) -> bool {
        unsandboxed(client)
    }
}

#[derive(Debug)]
struct ListData;

impl Dispatch2<ExtForeignToplevelListV1, State> for ListData {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &ExtForeignToplevelListV1,
        request: ext_foreign_toplevel_list_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        if let ext_foreign_toplevel_list_v1::Request::Stop = request {
            let lists = &mut state.toplevels.list.lists;
            if lists.contains(resource) {
                lists.retain(|list| list != resource);
                resource.finished();
            }
        }
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &ExtForeignToplevelListV1) {
        state.toplevels.list.lists.retain(|list| list != resource);
    }
}

#[derive(Debug)]
struct Handle(WindowId);

impl Dispatch2<ExtForeignToplevelHandleV1, State> for Handle {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &ExtForeignToplevelHandleV1,
        _request: ext_foreign_toplevel_handle_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
    }

    fn destroyed(
        &self,
        state: &mut State,
        _client: ClientId,
        resource: &ExtForeignToplevelHandleV1,
    ) {
        for listed in &mut state.toplevels.list.listed {
            listed.handles.retain(|handle| handle != resource);
        }
    }
}
