//! Windows as other clients see them: listed by ext-foreign-toplevel-list,
//! and listed and controlled by wlr-foreign-toplevel-management. Both are
//! told on every frame of what changed since the last.

mod dock;
mod icon;
mod management;

use std::{collections::HashMap, time::Instant};

use smithay::{
    reexports::wayland_server::DisplayHandle,
    wayland::foreign_toplevel_list::{
        ForeignToplevelHandle, ForeignToplevelListHandler, ForeignToplevelListState,
    },
};

use self::management::{Toplevel, ToplevelManagement};
pub use self::{dock::Dock, management::Request};
use crate::{
    animation::{Kind, Spring},
    security::unsandboxed,
    shell::output_area,
    state::State,
    window::{Window, WindowId},
};

#[derive(Debug)]
pub struct Toplevels {
    list: ForeignToplevelListState,
    listed: HashMap<WindowId, ForeignToplevelHandle>,
    management: ToplevelManagement,
}

impl Toplevels {
    pub fn new(display: &DisplayHandle) -> Self {
        icon::create_global(display);
        Self {
            list: ForeignToplevelListState::new_with_filter::<State>(display, unsandboxed),
            listed: HashMap::new(),
            management: ToplevelManagement::new(display),
        }
    }

    /// The window a client's handle from the list stands for.
    pub fn window_of(&self, handle: &ForeignToplevelHandle) -> Option<WindowId> {
        self.listed
            .iter()
            .find(|(_, listed)| listed.matches(handle))
            .map(|(&id, _)| id)
    }

    /// The identifier a window is listed under in ext-foreign-toplevel-list.
    pub fn identifier_of(&self, id: WindowId) -> Option<String> {
        self.listed.get(&id).map(ForeignToplevelHandle::identifier)
    }

    /// The window listed under an ext-foreign-toplevel-list identifier.
    pub fn window_by_identifier(&self, identifier: &str) -> Option<WindowId> {
        self.listed
            .iter()
            .find(|(_, listed)| listed.identifier() == identifier)
            .map(|(&id, _)| id)
    }

    fn publish(&mut self, toplevels: &[(WindowId, Toplevel)]) {
        let list = &mut self.list;
        self.listed.retain(|window, handle| {
            let kept = toplevels.iter().any(|(id, _)| id == window);
            if !kept {
                list.remove_toplevel(handle);
            }
            kept
        });
        for (window, toplevel) in toplevels {
            if let Some(handle) = self.listed.get(window) {
                if handle.title() != toplevel.title || handle.app_id() != toplevel.app_id {
                    handle.send_title(&toplevel.title);
                    handle.send_app_id(&toplevel.app_id);
                    handle.send_done();
                }
            } else {
                let handle = self
                    .list
                    .new_toplevel::<State>(toplevel.title.clone(), toplevel.app_id.clone());
                self.listed.insert(*window, handle);
            }
        }
        self.management.publish(toplevels);
    }
}

impl ForeignToplevelListHandler for State {
    fn foreign_toplevel_list_state(&mut self) -> &mut ForeignToplevelListState {
        &mut self.toplevels.list
    }
}

impl State {
    pub(crate) fn publish_toplevels(&mut self) {
        let toplevels: Vec<(WindowId, Toplevel)> = self
            .shell
            .windows
            .iter()
            .filter(|window| window.mapped && !window.swallowed)
            .map(|window| (window.id, self.toplevel(window)))
            .collect();
        self.toplevels.publish(&toplevels);
    }

    fn toplevel(&self, window: &Window) -> Toplevel {
        let frame = window.frame();
        Toplevel {
            title: window.title(),
            app_id: window.app_id(),
            activated: window.activated,
            maximized: window.maximized(),
            minimized: window.minimized,
            fullscreen: window.fullscreen(),
            parent: window
                .parent()
                .and_then(|parent| self.shell.window_by_surface(&parent))
                .map(|parent| parent.id),
            outputs: self
                .shell
                .outputs
                .iter()
                .filter(|output| output_area(output).overlaps(frame))
                .cloned()
                .collect(),
        }
    }

    pub(crate) fn toplevel_requested(&mut self, id: WindowId, request: Request) {
        if !self.shell.window(id).is_some_and(|window| window.mapped) {
            return;
        }
        match request {
            // A window asked for over the overview is gone back to, as one
            // chosen there is.
            Request::Activate | Request::Minimize(false) if self.overview_active() => {
                self.close_overview(Some(id));
            }
            Request::Activate | Request::Minimize(false) => self.focus(Some(id)),
            Request::Minimize(true) => self.set_minimized(id, true),
            Request::Maximize(maximized) => self.set_maximized(id, maximized),
            Request::Fullscreen(fullscreen) => self.set_fullscreen(id, fullscreen),
            Request::Close => self.close(id),
            Request::Icon(icon) => {
                if let Some(window) = self.shell.window_mut(id) {
                    window.icon = icon;
                }
                // Going into its place as the dock makes room for it, it
                // follows the place.
                let to = self.docked(id);
                let spring = self.shell.desktop.animations.spring(Spring::QUICK);
                if let Some(window) = self.shell.window_mut(id)
                    && window.minimized
                    && let (Some(motion), Some(to)) = (&mut window.motion, to)
                    && matches!(motion.kind, Kind::Minimize | Kind::Bend)
                {
                    let now = Instant::now();
                    motion.retarget(to, spring, now);
                    if let Some(lamp) = &mut window.lamp {
                        lamp.retarget(to.frame, spring, now);
                    }
                }
            }
        }
    }
}
