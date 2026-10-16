//! Menus holding the input: xdg popups that took an explicit grab, each
//! open from the one before, which the pointer reaches only with their
//! client's surfaces and the keyboard goes to the last of, until they are
//! dismissed.

use smithay::{
    desktop::{PopupKind, PopupManager, find_popup_root_surface},
    reexports::{
        wayland_protocols::xdg::shell::server::xdg_wm_base,
        wayland_server::{Resource, protocol::wl_surface::WlSurface},
    },
    utils::Serial,
    wayland::shell::{wlr_layer::KeyboardInteractivity, xdg::PopupSurface},
};

use super::{events::InputTime, pointer::PointerGrab};
use crate::state::State;

pub struct Menus {
    root: WlSurface,
    open: Vec<PopupSurface>,
    serials: Vec<Serial>,
    keyboard: bool,
}

impl Menus {
    /// The last menu open.
    pub fn current(&self) -> Option<&WlSurface> {
        self.open
            .iter()
            .rev()
            .find(|menu| menu.alive())
            .map(PopupSurface::wl_surface)
    }

    /// The serial the first was grabbed with.
    pub fn serial(&self) -> Serial {
        self.serials[0]
    }

    pub fn root(&self) -> &WlSurface {
        &self.root
    }

    pub fn ended(&self) -> bool {
        self.current().is_none()
    }

    pub fn takes_keyboard(&self) -> bool {
        self.keyboard
    }
}

impl State {
    pub(crate) fn open_menus(&self) -> Option<&Menus> {
        self.seat.menus.as_ref().filter(|menus| !menus.ended())
    }

    pub(crate) fn menus_ended(&self) -> bool {
        self.open_menus().is_none()
    }

    pub(crate) fn menu_keyboard_focus(&self) -> Option<WlSurface> {
        self.open_menus()
            .filter(|menus| menus.keyboard)
            .and_then(Menus::current)
            .cloned()
    }

    pub(crate) fn grab_menu(&mut self, popup: PopupSurface, serial: Serial) {
        self.seat.dismissed_menus.retain(PopupSurface::alive);
        let Some(parent) = popup.get_parent_surface() else {
            popup.send_popup_done();
            return;
        };
        let nested = self
            .open_menus()
            .is_some_and(|menus| menus.current() == Some(&parent));
        if !nested {
            if self
                .seat
                .dismissed_menus
                .iter()
                .any(|menu| *menu.wl_surface() == parent)
            {
                popup.send_popup_done();
                return;
            }
            if self.popups.find_popup(&parent).is_some() {
                popup.wl_surface().post_error(
                    xdg_wm_base::Error::NotTheTopmostPopup,
                    "the parent popup holds no grab",
                );
                return;
            }
        }
        let Ok(root) = find_popup_root_surface(&PopupKind::Xdg(popup.clone())) else {
            popup.send_popup_done();
            return;
        };
        let layer = self.layer_of(&root).map(|(_, layer)| layer);
        let kept = nested
            && self
                .open_menus()
                .is_some_and(|menus| menus.serials.contains(&serial));
        let held = matches!(
            self.seat.pointer.grab(),
            Some(PointerGrab::Move(_) | PointerGrab::Resize(_) | PointerGrab::Pick(_))
        );
        // Layer surfaces are the desktop's own, unsandboxed only, which open
        // menus for input the compositor took, as a gesture or the window
        // menu's click, and so have no serial of it.
        if held || !(kept || layer.is_some() || self.menu_serial_valid(&popup, serial)) {
            popup.send_popup_done();
            return;
        }
        if nested {
            let menus = self.seat.menus.as_mut().expect("the menus open");
            menus.open.push(popup);
            menus.serials.push(serial);
        } else {
            self.dismiss_menus();
            // A bar that leaves the keyboard with the window in use leaves
            // it there while its menus are open too.
            let keyboard = layer.is_none_or(|layer| {
                layer.cached_state().keyboard_interactivity != KeyboardInteractivity::None
            });
            self.seat.menus = Some(Menus {
                root,
                open: vec![popup],
                serials: vec![serial],
                keyboard,
            });
        }
        if !matches!(
            self.seat.pointer.grab(),
            Some(PointerGrab::Menus | PointerGrab::Drag(_))
        ) {
            self.set_pointer_grab(PointerGrab::Menus, serial, false);
        }
        self.update_keyboard_focus();
    }

    fn menu_serial_valid(&self, popup: &PopupSurface, serial: Serial) -> bool {
        let ours = |surface: &WlSurface| surface.id().same_client_as(&popup.wl_surface().id());
        let seat = &self.seat;
        seat.pointer
            .press()
            .filter(|press| press.serial == serial)
            .and_then(|press| press.focus.as_ref())
            .is_some_and(|(surface, _)| ours(surface))
            || seat
                .keyboard
                .last_press()
                .is_some_and(|(pressed, surface)| *pressed == serial && ours(surface))
            || seat
                .touch
                .last_down()
                .is_some_and(|(down, surface)| *down == serial && ours(surface))
            || self.tool_pressed_with(popup.wl_surface(), serial)
    }

    pub(crate) fn menu_destroyed(&mut self, popup: &PopupSurface) {
        let Some(menus) = &mut self.seat.menus else {
            return;
        };
        if !menus.open.contains(popup) {
            return;
        }
        menus.open.retain(|menu| menu != popup);
        if menus.ended() {
            self.release_menus(InputTime::now());
        } else {
            self.update_keyboard_focus();
        }
    }

    pub(crate) fn release_menus(&mut self, time: InputTime) {
        if self.seat.menus.is_none() {
            return;
        }
        self.dismiss_menus();
        if matches!(self.seat.pointer.grab(), Some(PointerGrab::Menus)) {
            self.unset_pointer_grab(time);
        }
        self.update_keyboard_focus();
    }

    fn dismiss_menus(&mut self) {
        let Some(menus) = self.seat.menus.take() else {
            return;
        };
        if let Some(first) = menus.open.iter().find(|menu| menu.alive()) {
            let _ = PopupManager::dismiss_popup(&menus.root, &PopupKind::Xdg(first.clone()));
        }
        self.seat.dismissed_menus.extend(menus.open);
    }
}
