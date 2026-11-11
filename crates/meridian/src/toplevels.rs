//! Windows as other clients see them: listed by ext-foreign-toplevel-list,
//! and listed and controlled by wlr-foreign-toplevel-management. Both are
//! told on every frame of what changed since the last.

mod dock;
pub(crate) mod icon;
mod list;
mod management;

use std::time::Instant;

use wayland_protocols::ext::foreign_toplevel_list::v1::server::ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1;
use wayland_server::DisplayHandle;

pub use self::{dock::Dock, management::Request};
use self::{
    list::ToplevelList,
    management::{Toplevel, ToplevelManagement},
};
use crate::{
    animation::{Kind, Spring},
    shell::output_area,
    state::State,
    window::{Window, WindowId},
};

#[derive(Debug)]
pub struct Toplevels {
    list: ToplevelList,
    management: ToplevelManagement,
}

impl Toplevels {
    pub fn new(display: &DisplayHandle) -> Self {
        icon::create_global(display);
        Self {
            list: ToplevelList::new(display),
            management: ToplevelManagement::new(display),
        }
    }

    /// The window a client's handle from the list stands for, until it is
    /// closed.
    pub fn window_of(&self, handle: &ExtForeignToplevelHandleV1) -> Option<WindowId> {
        self.list.window_of(handle)
    }

    /// The identifier a window is listed under in ext-foreign-toplevel-list.
    pub fn identifier_of(&self, id: WindowId) -> Option<String> {
        self.list.identifier_of(id)
    }

    /// The window listed under an ext-foreign-toplevel-list identifier.
    pub fn window_by_identifier(&self, identifier: &str) -> Option<WindowId> {
        self.list.window_by_identifier(identifier)
    }

    fn publish(&mut self, toplevels: &[(WindowId, Toplevel)]) {
        self.list.publish(toplevels);
        self.management.publish(toplevels);
    }
}

impl State {
    pub(crate) fn publish_toplevels(&mut self) {
        // A stream's window represents another machine's display, so docks
        // and window pickers omit it from app lists.
        let toplevels: Vec<(WindowId, Toplevel)> = self
            .shell
            .windows
            .iter()
            .filter(|window| window.mapped && !window.swallowed)
            .filter(|window| self.shell.streams.of_surface(window.wl_surface()).is_none())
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
            Request::Icon(surface, rect) => {
                // A surface taking its icon away leaves one another put
                // elsewhere, as home and the dock each do for their own
                // apps.
                if let Some(window) = self.shell.window_mut(id) {
                    match rect {
                        Some(rect) => window.icon = Some((surface, rect)),
                        None => {
                            window.icon.take_if(|(on, _)| *on == surface);
                        }
                    }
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
