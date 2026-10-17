//! wlr-foreign-toplevel-management: docks and panels are told of every
//! window, its state and the outputs it is on, and ask for it to be raised,
//! minimized, maximized, made fullscreen or closed.

use smithay::{
    reexports::{
        wayland_protocols_wlr::foreign_toplevel::v1::server::{
            zwlr_foreign_toplevel_handle_v1::{self, ZwlrForeignToplevelHandleV1},
            zwlr_foreign_toplevel_manager_v1::{self, ZwlrForeignToplevelManagerV1},
        },
        wayland_server::{
            Client, DataInit, DisplayHandle, New, Resource,
            backend::ClientId,
            protocol::{wl_output::WlOutput, wl_surface::WlSurface},
        },
    },
    utils::{Logical, Rectangle},
    wayland::{Dispatch2, GlobalDispatch2},
};

use crate::outputs::Output;
use crate::{security::unsandboxed, state::State, window::WindowId};

const VERSION: u32 = 3;

/// What docks are told of a window.
#[derive(Debug, Clone, PartialEq)]
pub struct Toplevel {
    pub title: String,
    pub app_id: String,
    pub activated: bool,
    pub maximized: bool,
    pub minimized: bool,
    pub fullscreen: bool,
    pub parent: Option<WindowId>,
    pub outputs: Vec<Output>,
}

impl Toplevel {
    fn states(&self) -> Vec<u8> {
        use zwlr_foreign_toplevel_handle_v1::State as Flag;
        [
            (self.maximized, Flag::Maximized),
            (self.minimized, Flag::Minimized),
            (self.activated, Flag::Activated),
            (self.fullscreen, Flag::Fullscreen),
        ]
        .into_iter()
        .filter(|&(on, _)| on)
        .flat_map(|(_, flag)| (flag as u32).to_ne_bytes())
        .collect()
    }
}

/// What a dock asks of a window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    Activate,
    Minimize(bool),
    Maximize(bool),
    Fullscreen(bool),
    Close,
    /// Where on one of the dock's surfaces the window's icon is; none for
    /// nowhere.
    Icon(Option<(WlSurface, Rectangle<i32, Logical>)>),
}

#[derive(Debug)]
pub struct ToplevelManagement {
    display: DisplayHandle,
    managers: Vec<ZwlrForeignToplevelManagerV1>,
    /// In the order they were first published, so parents are announced to
    /// a dock before the windows naming them.
    published: Vec<Published>,
}

#[derive(Debug)]
struct Published {
    window: WindowId,
    handles: Vec<Handle>,
}

#[derive(Debug)]
struct Handle {
    resource: ZwlrForeignToplevelHandleV1,
    told: Option<Told>,
    entered: Vec<WlOutput>,
}

#[derive(Debug, PartialEq)]
struct Told {
    title: String,
    app_id: String,
    states: Vec<u8>,
    parent: Option<ZwlrForeignToplevelHandleV1>,
}

impl ToplevelManagement {
    pub fn new(display: &DisplayHandle) -> Self {
        display.create_global::<State, ZwlrForeignToplevelManagerV1, _>(VERSION, ManagerGlobal);
        Self {
            display: display.clone(),
            managers: Vec::new(),
            published: Vec::new(),
        }
    }

    /// Tells every dock of the windows as they are now: those gone are
    /// closed, those new announced, and the rest told what changed.
    pub fn publish(&mut self, toplevels: &[(WindowId, Toplevel)]) {
        let listed = |window: WindowId| toplevels.iter().find(|(id, _)| *id == window);
        self.published.retain(|published| {
            let kept = listed(published.window).is_some();
            if !kept {
                for handle in &published.handles {
                    handle.resource.closed();
                }
            }
            kept
        });
        for &(window, _) in toplevels {
            if !self
                .published
                .iter()
                .any(|published| published.window == window)
            {
                let handles = self
                    .managers
                    .iter()
                    .filter_map(|manager| self.announce(manager, window))
                    .collect();
                self.published.push(Published { window, handles });
            }
        }
        for index in 0..self.published.len() {
            let window = self.published[index].window;
            let Some((_, toplevel)) = listed(window) else {
                continue;
            };
            let parents: Vec<Option<ZwlrForeignToplevelHandleV1>> = self.published[index]
                .handles
                .iter()
                .map(|handle| self.handle_for(toplevel.parent, &handle.resource))
                .collect();
            for (handle, parent) in self.published[index].handles.iter_mut().zip(parents) {
                handle.tell(toplevel, parent);
            }
        }
    }

    fn announce(&self, manager: &ZwlrForeignToplevelManagerV1, window: WindowId) -> Option<Handle> {
        let client = manager.client()?;
        let resource = client
            .create_resource::<ZwlrForeignToplevelHandleV1, _, State>(
                &self.display,
                manager.version(),
                HandleData(window),
            )
            .ok()?;
        manager.toplevel(&resource);
        Some(Handle {
            resource,
            told: None,
            entered: Vec::new(),
        })
    }

    fn handle_for(
        &self,
        window: Option<WindowId>,
        beside: &ZwlrForeignToplevelHandleV1,
    ) -> Option<ZwlrForeignToplevelHandleV1> {
        let owner = beside.client()?;
        self.published
            .iter()
            .find(|published| Some(published.window) == window)?
            .handles
            .iter()
            .find(|handle| handle.resource.client().as_ref() == Some(&owner))
            .map(|handle| handle.resource.clone())
    }

    fn live(&self, resource: &ZwlrForeignToplevelHandleV1) -> bool {
        self.published.iter().any(|published| {
            published
                .handles
                .iter()
                .any(|handle| handle.resource == *resource)
        })
    }
}

impl Handle {
    fn tell(&mut self, toplevel: &Toplevel, parent: Option<ZwlrForeignToplevelHandleV1>) {
        let resource = &self.resource;
        let told = Told {
            title: toplevel.title.clone(),
            app_id: toplevel.app_id.clone(),
            states: toplevel.states(),
            parent,
        };
        let before = self.told.as_ref();
        let mut changed = before != Some(&told);
        if before.is_none_or(|before| before.title != told.title) {
            resource.title(told.title.clone());
        }
        if before.is_none_or(|before| before.app_id != told.app_id) {
            resource.app_id(told.app_id.clone());
        }
        if before.is_none_or(|before| before.states != told.states) {
            resource.state(told.states.clone());
        }
        if resource.version() >= 3 && before.is_none_or(|before| before.parent != told.parent) {
            resource.parent(told.parent.as_ref());
        }
        self.told = Some(told);

        // A dock binding an output late is told of it then.
        let on: Vec<WlOutput> = resource
            .client()
            .map(|client| {
                toplevel
                    .outputs
                    .iter()
                    .flat_map(|output| output.client_outputs(&client))
                    .collect()
            })
            .unwrap_or_default();
        self.entered.retain(|output| {
            let stays = on.contains(output);
            if !stays {
                resource.output_leave(output);
                changed = true;
            }
            stays
        });
        for output in on {
            if !self.entered.contains(&output) {
                resource.output_enter(&output);
                self.entered.push(output);
                changed = true;
            }
        }
        if changed {
            resource.done();
        }
    }
}

#[derive(Debug)]
struct ManagerGlobal;

impl GlobalDispatch2<ZwlrForeignToplevelManagerV1, State> for ManagerGlobal {
    fn bind(
        &self,
        state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<ZwlrForeignToplevelManagerV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        let manager = data_init.init(resource, ManagerData);
        let management = &mut state.toplevels.management;
        let windows: Vec<WindowId> = management
            .published
            .iter()
            .map(|published| published.window)
            .collect();
        for window in windows {
            let handle = management.announce(&manager, window);
            if let Some(published) = management
                .published
                .iter_mut()
                .find(|published| published.window == window)
            {
                published.handles.extend(handle);
            }
        }
        management.managers.push(manager);
        // Before anything else the dock asks of them, as of their boxes.
        state.publish_toplevels();
    }

    fn can_view(&self, client: &Client) -> bool {
        unsandboxed(client)
    }
}

#[derive(Debug)]
struct ManagerData;

impl Dispatch2<ZwlrForeignToplevelManagerV1, State> for ManagerData {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &ZwlrForeignToplevelManagerV1,
        request: zwlr_foreign_toplevel_manager_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        if let zwlr_foreign_toplevel_manager_v1::Request::Stop = request {
            state
                .toplevels
                .management
                .managers
                .retain(|manager| manager != resource);
            resource.finished();
        }
    }

    fn destroyed(
        &self,
        state: &mut State,
        _client: ClientId,
        resource: &ZwlrForeignToplevelManagerV1,
    ) {
        state
            .toplevels
            .management
            .managers
            .retain(|manager| manager != resource);
    }
}

#[derive(Debug)]
struct HandleData(WindowId);

/// The window a dock's handle stands for, while it is open.
pub fn window_of(state: &State, resource: &ZwlrForeignToplevelHandleV1) -> Option<WindowId> {
    let window = resource.data::<HandleData>()?.0;
    state.toplevels.management.live(resource).then_some(window)
}

impl Dispatch2<ZwlrForeignToplevelHandleV1, State> for HandleData {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &ZwlrForeignToplevelHandleV1,
        request: zwlr_foreign_toplevel_handle_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        use zwlr_foreign_toplevel_handle_v1::Request as Asked;
        let request = match request {
            Asked::Activate { .. } => Request::Activate,
            Asked::SetMinimized => Request::Minimize(true),
            Asked::UnsetMinimized => Request::Minimize(false),
            Asked::SetMaximized => Request::Maximize(true),
            Asked::UnsetMaximized => Request::Maximize(false),
            Asked::SetFullscreen { .. } => Request::Fullscreen(true),
            Asked::UnsetFullscreen => Request::Fullscreen(false),
            Asked::Close => Request::Close,
            Asked::SetRectangle {
                surface,
                x,
                y,
                width,
                height,
            } => Request::Icon((width > 0 && height > 0).then(|| {
                (
                    surface,
                    Rectangle::new((x, y).into(), (width, height).into()),
                )
            })),
            _ => return,
        };
        if state.toplevels.management.live(resource) {
            state.toplevel_requested(self.0, request);
        }
    }

    fn destroyed(
        &self,
        state: &mut State,
        _client: ClientId,
        resource: &ZwlrForeignToplevelHandleV1,
    ) {
        for published in &mut state.toplevels.management.published {
            published
                .handles
                .retain(|handle| handle.resource != *resource);
        }
    }
}
