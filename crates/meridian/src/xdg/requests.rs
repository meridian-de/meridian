//! What windows and popups ask of the shell, and where popups go.

use wayland_protocols::xdg::{
    decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode as DecorationMode,
    shell::server::xdg_toplevel::ResizeEdge,
};
use wayland_server::{
    Resource,
    protocol::{wl_output::WlOutput, wl_surface::WlSurface},
};

use super::{Popup, Toplevel, popup_of, popups_of};
use crate::{
    compositor::{client_scale_of, from_client_rect, to_client_rect},
    control::WindowChange,
    geometry::{Logical, Point},
    grabs::FingerGrab,
    layers::{layer_location, usable_area},
    outputs::Output,
    scene,
    seat::{events::InputTime, menus::Menus},
    serial::Serial,
    shell::output_area,
    state::State,
    window::WindowId,
};

/// What holds a window its client asks to move or resize.
/// What holds a window a client asks to move or resize, and where it
/// pressed: the toolkit asks only once it was dragged a little way, and the
/// window follows from the press so that the point taken stays under it.
enum Holder {
    Pointer { at: Point<f64, Logical> },
    Finger { slot: u32, at: Point<f64, Logical> },
}

impl State {
    pub(super) fn toplevel_made(&mut self, toplevel: Toplevel) {
        self.add_window(toplevel);
    }

    pub(super) fn toplevel_destroyed(&mut self, toplevel: &Toplevel) {
        self.exports.toplevel_destroyed(toplevel.wl_surface());
        self.remove_window(toplevel.wl_surface());
    }

    pub(super) fn toplevel_unmapped(&mut self, toplevel: &Toplevel, parent: Option<&WlSurface>) {
        let surface = toplevel.wl_surface();
        for window in &self.shell.windows {
            if let Some(child) = window.toplevel()
                && child.parent().as_ref() == Some(surface)
            {
                child.set_parent(parent.cloned());
            }
        }
    }

    pub(super) fn title_changed(&mut self, toplevel: &Toplevel) {
        if let Some(window) = self
            .shell
            .window_by_surface(toplevel.wl_surface())
            .filter(|window| window.mapped)
        {
            self.notify(WindowChange::Title, window.id);
        }
    }

    fn window_of(&self, toplevel: &Toplevel) -> Option<WindowId> {
        self.shell
            .window_by_surface(toplevel.wl_surface())
            .map(|window| window.id)
    }

    pub(super) fn window_menu_asked(
        &mut self,
        toplevel: &Toplevel,
        serial: Serial,
        location: Point<i32, Logical>,
    ) {
        if self.locked() {
            return;
        }
        let surface = toplevel.wl_surface();
        let Some((id, origin)) = self
            .shell
            .window_by_surface(surface)
            .filter(|window| self.shell.shows(window))
            .map(|window| (window.id, window.content_origin()))
        else {
            return;
        };
        if !self.input_serial_for(surface, serial) {
            return;
        }
        // The press that asked holds the pointer until let go, and the
        // shell's menu cannot take a held pointer.
        if self
            .seat
            .pointer
            .held_press(serial)
            .and_then(|press| press.focus.as_ref())
            .is_some_and(|(focus, _)| focus.id().same_client_as(&surface.id()))
        {
            self.unset_pointer_grab(InputTime::now());
        }
        let scale = client_scale_of(surface);
        let point = origin.to_f64() + location.to_f64().downscale(scale);
        self.show_window_menu(id, point);
    }

    pub(super) fn move_asked(&mut self, toplevel: &Toplevel, serial: Serial) {
        match self.requested_grab(toplevel, serial) {
            Some((id, Holder::Pointer { at })) => self.start_move(id, serial, at),
            Some((id, Holder::Finger { slot, at })) => {
                if let Some(grab) = self.move_grab(id, at) {
                    self.hold_window_by_finger(slot, FingerGrab::Move(grab));
                }
            }
            None => {}
        }
    }

    pub(super) fn resize_asked(&mut self, toplevel: &Toplevel, serial: Serial, edges: ResizeEdge) {
        match self.requested_grab(toplevel, serial) {
            Some((id, Holder::Pointer { at })) => self.start_resize(id, edges.into(), serial, at),
            Some((id, Holder::Finger { slot, at })) => {
                if let Some(grab) = self.resize_grab(id, edges.into(), at) {
                    self.hold_window_by_finger(slot, FingerGrab::Resize(grab));
                }
            }
            None => {}
        }
    }

    fn requested_grab(&self, toplevel: &Toplevel, serial: Serial) -> Option<(WindowId, Holder)> {
        let window = self.shell.window_by_surface(toplevel.wl_surface())?;
        let ours = |surface: &WlSurface| surface.id().same_client_as(&window.wl_surface().id());
        if let Some(press) = self.seat.pointer.held_press(serial) {
            let (focus, _) = press.focus.as_ref()?;
            return ours(focus).then_some((window.id, Holder::Pointer { at: press.location }));
        }
        let press = self.seat.touch.held_press(serial)?;
        ours(&press.focus.0).then_some((
            window.id,
            Holder::Finger {
                slot: press.slot,
                at: press.location,
            },
        ))
    }

    pub(super) fn maximize_asked(&mut self, toplevel: &Toplevel, maximized: bool) {
        if let Some(id) = self.window_of(toplevel) {
            self.set_maximized(id, maximized);
        }
    }

    pub(super) fn fullscreen_asked(&mut self, toplevel: &Toplevel, output: Option<&WlOutput>) {
        if let Some(id) = self.window_of(toplevel) {
            let output = output.and_then(Output::from_resource);
            self.set_fullscreen_on(id, true, output.as_ref());
        }
    }

    pub(super) fn unfullscreen_asked(&mut self, toplevel: &Toplevel) {
        if let Some(id) = self.window_of(toplevel) {
            self.set_fullscreen(id, false);
        }
    }

    pub(super) fn minimize_asked(&mut self, toplevel: &Toplevel) {
        if let Some(id) = self.window_of(toplevel) {
            self.set_minimized(id, true);
        }
    }

    pub(super) fn decoration_asked(&mut self, toplevel: &Toplevel, asked: Option<DecorationMode>) {
        self.decorate(toplevel, asked.unwrap_or(DecorationMode::ServerSide));
    }

    pub(super) fn decoration_dropped(&mut self, toplevel: &Toplevel) {
        self.decorate(toplevel, DecorationMode::ClientSide);
    }

    /// Decorates a window as its client asks, unless a rule says otherwise.
    fn decorate(&mut self, toplevel: &Toplevel, asked: DecorationMode) {
        let window = self
            .shell
            .windows
            .iter_mut()
            .find(|window| window.toplevel() == Some(toplevel));
        if let Some(window) = window {
            window.wants_frame = asked == DecorationMode::ServerSide;
            let id = window.id;
            self.apply_titlebar_rule(id);
            return;
        }
        toplevel.with_asked(|state| state.decoration = Some(asked));
        if toplevel.configured() {
            toplevel.send_pending_configure();
        }
    }

    pub(super) fn popup_made(&mut self, popup: &Popup) {
        self.text_loupe_pointed(popup, popup.positioner().anchor_rect);
    }

    pub(super) fn popup_destroyed(&mut self, popup: &Popup) {
        if !popup.dismissed() {
            self.play_menu_closing(popup);
        }
        self.play_menus_closing(popup.wl_surface());
        self.menu_destroyed(popup);
        // A bar brought in waits for its menu to close before it goes, which
        // it has once the popup is gone from its parent.
        if self.shell.bar_reveal.is_some() {
            self.loop_handle.insert_idle(State::raise_bar);
        }
    }

    pub(crate) fn dismiss_popup(&mut self, popup: &Popup) {
        if !popup.dismissed() {
            self.play_menu_closing(popup);
        }
        self.play_menus_closing(popup.wl_surface());
        popup.dismiss();
    }

    pub(crate) fn dismiss_popups_of(&mut self, parent: &WlSurface) {
        self.play_menus_closing(parent);
        super::popup::dismiss_popups_of(parent);
        if self.seat.menus.as_ref().is_some_and(Menus::ended) {
            self.release_menus(InputTime::now());
        }
    }

    pub(super) fn play_menus_closing(&mut self, parent: &WlSurface) {
        for (popup, _) in popups_of(parent).into_iter().rev() {
            self.play_menu_closing(&popup);
        }
    }

    pub(super) fn popup_repositioned(&mut self, popup: &Popup, token: u32) {
        self.place_popup(popup);
        popup.send_repositioned(token);
        self.text_loupe_pointed(popup, popup.positioner().anchor_rect);
    }

    pub(super) fn popup_grab(&mut self, popup: Popup, serial: Serial) {
        self.grab_menu(popup, serial);
    }

    pub(crate) fn popup_committed(&mut self, surface: &WlSurface) {
        let Some(popup) = popup_of(surface) else {
            return;
        };
        if popup.configured() {
            if let Some(root) = popup.root().filter(|_| scene::is_mapped(surface)) {
                self.shell
                    .leaving
                    .retain(|leaving| leaving.menu_of.as_ref() != Some(&root));
            }
            return;
        }
        if popup.dismissed() {
            return;
        }
        self.place_popup(&popup);
        popup.send_configure();
    }

    fn place_popup(&self, popup: &Popup) {
        let positioner = popup.positioner();
        let Some(root) = popup.root() else {
            popup.place(positioner.geometry());
            return;
        };
        let scale = client_scale_of(popup.wl_surface());
        let parent_offset = popup.parent_offset();
        let anchor_rect = from_client_rect(positioner.anchor_rect, scale);
        let placed = match self.shell.window_by_surface(&root) {
            Some(window) => {
                let origin = window.content_origin();
                let anchor_center = origin
                    + parent_offset
                    + anchor_rect.loc
                    + Point::from((anchor_rect.size.w / 2, anchor_rect.size.h / 2));
                let full = window.fullscreen() || window.covering.is_some();
                self.output_at(anchor_center.to_f64())
                    .map(|output| (output, origin, full))
            }
            None => self.layer_of(&root).and_then(|(output, layer)| {
                let origin = layer_location(&output, &layer)?;
                Some((output, origin, true))
            }),
        };
        let Some((output, origin, full_output)) = placed else {
            popup.place(positioner.geometry());
            return;
        };
        let mut area = if full_output {
            output_area(&output)
        } else {
            usable_area(&output)
        };
        area.loc -= parent_offset;
        area.loc -= origin;
        // The positioner is in its client's units.
        popup.place(positioner.within(to_client_rect(area, scale)));
    }
}
