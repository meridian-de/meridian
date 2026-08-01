//! Window management: where windows go, which has the keyboard, and what
//! they fill.

use smithay::{
    backend::renderer::utils::with_renderer_surface_state,
    output::Output,
    reexports::{
        wayland_protocols::xdg::shell::server::xdg_toplevel::State as XdgState,
        wayland_server::protocol::wl_surface::WlSurface,
    },
    utils::{Logical, Point, Rectangle, SERIAL_COUNTER, Size},
    wayland::shell::xdg::ToplevelSurface,
};

use crate::{
    config::WindowButton,
    render::SurfaceHit,
    state::State,
    titlebar::Titlebar,
    window::{Window, WindowId, center},
};

fn centered_on(size: Size<i32, Logical>, area: Rectangle<i32, Logical>) -> Point<i32, Logical> {
    Point::from((
        area.loc.x + ((area.size.w - size.w) / 2).max(0),
        area.loc.y + ((area.size.h - size.h) / 2).max(0),
    ))
}

/// Where an output sits in the layout, and how much of it.
pub fn output_area(output: &Output) -> Rectangle<i32, Logical> {
    let size = output
        .current_mode()
        .map(|mode| {
            mode.size
                .to_f64()
                .to_logical(output.current_scale().fractional_scale())
                .to_i32_round()
        })
        .unwrap_or_default();
    Rectangle::new(output.current_location(), size)
}

impl State {
    pub(crate) fn add_window(&mut self, toplevel: ToplevelSurface) {
        let id = self.shell.next_window_id();
        self.shell.windows.push(Window::new(id, toplevel));
    }

    pub(crate) fn remove_window(&mut self, surface: &WlSurface) {
        let Some(index) = self
            .shell
            .windows
            .iter()
            .position(|window| window.wl_surface() == surface)
        else {
            return;
        };
        let was_focused = self.focused() == Some(self.shell.windows[index].id);
        let window = self.shell.windows.remove(index);
        self.shell.focus_order.retain(|&id| id != window.id);
        if was_focused {
            self.focus(self.front());
        }
    }

    pub(crate) fn toplevel_committed(&mut self, root: &WlSurface) {
        let Some(window) = self
            .shell
            .windows
            .iter()
            .find(|window| window.wl_surface() == root)
        else {
            return;
        };
        window.surface.on_commit();
        let toplevel = window.toplevel().clone();
        let id = window.id;
        let was_mapped = window.mapped;
        if !toplevel.is_initial_configure_sent() {
            // The client picks its own size to start with.
            toplevel.with_pending_state(|state| state.size = None);
            toplevel.send_configure();
            return;
        }
        let has_buffer = with_renderer_surface_state(root, |surface| surface.buffer().is_some())
            .unwrap_or(false);
        match (was_mapped, has_buffer) {
            (false, true) => self.map(id),
            (true, false) => self.unmap(id),
            _ => {}
        }
    }

    fn map(&mut self, id: WindowId) {
        let pointer = self.pointer;
        let area = self.output_at(pointer).map(|output| output_area(&output));
        let parent = self.shell.window(id).and_then(Window::parent);
        let parent_frame = parent
            .and_then(|surface| self.shell.window_by_surface(&surface))
            .filter(|parent| parent.mapped)
            .map(Window::frame);
        let Some(window) = self.shell.window_mut(id) else {
            return;
        };
        window.mapped = true;
        if !window.placed {
            window.placed = true;
            let size = window.frame().size;
            window.location = match (parent_frame, area) {
                (Some(parent), _) => Point::from((
                    parent.loc.x + (parent.size.w - size.w) / 2,
                    parent.loc.y + (parent.size.h - size.h) / 2,
                )),
                (None, Some(area)) => centered_on(size, area),
                (None, None) => Point::default(),
            };
        }
        self.shell.focus_order.insert(0, id);
        self.focus(Some(id));
    }

    fn unmap(&mut self, id: WindowId) {
        let was_focused = self.focused() == Some(id);
        if let Some(window) = self.shell.window_mut(id) {
            window.mapped = false;
        }
        self.shell.focus_order.retain(|&other| other != id);
        if was_focused {
            self.focus(self.front());
        }
    }

    /// The window with the keyboard.
    pub fn focused(&self) -> Option<WindowId> {
        let surface = self.seat.get_keyboard()?.current_focus()?;
        self.shell
            .window_by_surface(&surface)
            .map(|window| window.id)
    }

    /// The first in the focus order that is shown.
    pub fn front(&self) -> Option<WindowId> {
        self.shell
            .focus_order
            .iter()
            .copied()
            .find(|&id| self.shell.window(id).is_some_and(Window::shown))
    }

    /// Gives a window the keyboard and raises it, with the windows it is the
    /// parent of above it; none takes the keyboard from every window. A
    /// modal dialog takes the focus meant for the window it blocks, which
    /// comes back from minimized along with it.
    pub fn focus(&mut self, id: Option<WindowId>) {
        let keyboard = self.seat.get_keyboard().expect("the seat has a keyboard");
        let serial = SERIAL_COUNTER.next_serial();
        let previous = self.focused();
        let Some(mut id) = id else {
            if let Some(previous) = previous {
                self.set_activated(previous, false);
            }
            keyboard.set_focus(self, None, serial);
            return;
        };
        // Bounded, should parents ever be set in a loop.
        for _ in 0..self.shell.windows.len() {
            let Some(dialog) = self.shell.modal_child(id) else {
                break;
            };
            if let Some(window) = self.shell.window_mut(id) {
                window.minimized = false;
            }
            id = dialog;
        }
        if let Some(window) = self.shell.window_mut(id) {
            window.minimized = false;
        }
        if previous != Some(id)
            && let Some(previous) = previous
        {
            self.set_activated(previous, false);
        }
        self.raise(id);
        self.shell.focus_order.retain(|&other| other != id);
        self.shell.focus_order.insert(0, id);
        self.set_activated(id, true);
        let surface = self
            .shell
            .window(id)
            .map(|window| window.wl_surface().clone());
        keyboard.set_focus(self, surface, serial);
    }

    fn set_activated(&mut self, id: WindowId, activated: bool) {
        if let Some(window) = self.shell.window_mut(id) {
            window.activated = activated;
            window.toplevel().with_pending_state(|state| {
                if activated {
                    state.states.set(XdgState::Activated);
                } else {
                    state.states.unset(XdgState::Activated);
                }
            });
            window.toplevel().send_pending_configure();
        }
    }

    fn raise(&mut self, id: WindowId) {
        let Some(index) = self.shell.windows.iter().position(|window| window.id == id) else {
            return;
        };
        let window = self.shell.windows.remove(index);
        let surface = window.wl_surface().clone();
        self.shell.windows.push(window);
        let children: Vec<WindowId> = self
            .shell
            .windows
            .iter()
            .filter(|child| child.parent().as_ref() == Some(&surface))
            .map(|child| child.id)
            .collect();
        for child in children {
            self.raise(child);
        }
    }

    pub fn close(&self, id: WindowId) {
        if let Some(window) = self.shell.window(id) {
            window.toplevel().send_close();
        }
    }

    pub fn move_to(&mut self, id: WindowId, location: Point<i32, Logical>) {
        if let Some(window) = self.shell.window_mut(id) {
            window.location = location;
        }
    }

    /// Asks the client for a frame of this size, titlebar included, held within
    /// what it allows.
    pub fn resize(&mut self, id: WindowId, size: Size<i32, Logical>) {
        let narrowest = Titlebar::minimum_width(&self.shell.look);
        if let Some(window) = self.shell.window(id) {
            let size = window.bounded_size(
                (size.w, size.h - window.titlebar_height()).into(),
                narrowest,
            );
            window
                .toplevel()
                .with_pending_state(|state| state.size = Some(size));
            window.toplevel().send_pending_configure();
        }
    }

    pub fn set_minimized(&mut self, id: WindowId, minimized: bool) {
        let Some(window) = self.shell.window_mut(id) else {
            return;
        };
        if window.minimized == minimized {
            return;
        }
        window.minimized = minimized;
        if minimized {
            let was_focused = self.focused() == Some(id);
            self.shell.focus_order.retain(|&other| other != id);
            self.shell.focus_order.push(id);
            if was_focused {
                self.set_activated(id, false);
                self.focus(self.front());
            }
        }
    }

    pub fn set_maximized(&mut self, id: WindowId, maximized: bool) {
        let Some(window) = self.shell.window(id) else {
            return;
        };
        let output = self.output_at(center(window.frame()));
        let fullscreen = window.fullscreen();
        window.toplevel().with_pending_state(|state| {
            if maximized {
                state.states.set(XdgState::Maximized);
            } else {
                state.states.unset(XdgState::Maximized);
            }
        });
        match output {
            Some(output) if maximized => self.fill(id, &output),
            _ if !fullscreen => self.leave_fill(id),
            _ => self.configure(id),
        }
    }

    pub fn set_fullscreen(&mut self, id: WindowId, fullscreen: bool) {
        let Some(window) = self.shell.window(id) else {
            return;
        };
        // Taken before fullscreen hides the titlebar the frame counts.
        let frame = window.frame();
        let output = self.output_at(center(frame));
        window.toplevel().with_pending_state(|state| {
            if fullscreen {
                state.states.set(XdgState::Fullscreen);
            } else {
                state.states.unset(XdgState::Fullscreen);
            }
        });
        let fills = self.shell.window(id).is_some_and(Window::fills);
        match output {
            Some(output) if fills => {
                if let Some(window) = self.shell.window_mut(id) {
                    window.restore.get_or_insert(frame);
                }
                self.fill(id, &output);
            }
            _ => self.leave_fill(id),
        }
    }

    fn fill(&mut self, id: WindowId, output: &Output) {
        let area = output_area(output);
        let Some(window) = self.shell.window_mut(id) else {
            return;
        };
        let frame = window.frame();
        window.restore.get_or_insert(frame);
        window.filling = Some(output.clone());
        window.location = area.loc;
        let size: Size<i32, Logical> = (area.size.w, area.size.h - window.titlebar_height()).into();
        window
            .toplevel()
            .with_pending_state(|state| state.size = Some(size));
        window.toplevel().send_pending_configure();
    }

    fn leave_fill(&mut self, id: WindowId) {
        let Some(window) = self.shell.window_mut(id) else {
            return;
        };
        window.filling = None;
        if let Some(restore) = window.restore.take() {
            window.location = restore.loc;
            let size: Size<i32, Logical> =
                (restore.size.w, restore.size.h - window.titlebar_height()).into();
            window
                .toplevel()
                .with_pending_state(|state| state.size = Some(size));
        }
        window.toplevel().send_pending_configure();
    }

    fn configure(&self, id: WindowId) {
        if let Some(window) = self.shell.window(id) {
            window.toplevel().send_pending_configure();
        }
    }

    pub fn output_at(&self, point: Point<f64, Logical>) -> Option<Output> {
        self.shell
            .outputs
            .iter()
            .find(|output| output_area(output).to_f64().contains(point))
            .or_else(|| self.shell.outputs.first())
            .cloned()
    }

    /// The titlebar button at a point in the layout.
    pub fn titlebar_button_under(
        &self,
        point: Point<f64, Logical>,
    ) -> Option<(WindowId, WindowButton)> {
        let (id, None) = self.window_under(point)? else {
            return None;
        };
        let window = self.shell.window(id)?;
        let local = point - window.location.to_f64();
        Titlebar::button_at(&self.shell.look, window.frame().size.w, local.x, local.y)
            .map(|button| (id, button))
    }

    pub fn activate_button(&mut self, id: WindowId, button: WindowButton) {
        match button {
            WindowButton::Close => self.close(id),
            WindowButton::Maximize => {
                let maximized = self.shell.window(id).is_some_and(Window::maximized);
                self.set_maximized(id, !maximized);
            }
            WindowButton::Minimize => self.set_minimized(id, true),
        }
    }

    /// The window at a point in the layout, and the surface of it there, if
    /// the point is not on its titlebar.
    pub fn window_under(
        &self,
        point: Point<f64, Logical>,
    ) -> Option<(WindowId, Option<SurfaceHit>)> {
        self.shell
            .windows
            .iter()
            .rev()
            .filter(|window| window.shown())
            .find_map(|window| {
                if let Some(hit) = crate::render::surface_under(window, point) {
                    return Some((window.id, Some(hit)));
                }
                (window.titlebar_height() > 0
                    && Rectangle::new(
                        window.location,
                        (window.frame().size.w, window.titlebar_height()).into(),
                    )
                    .to_f64()
                    .contains(point))
                .then_some((window.id, None))
            })
    }
}
