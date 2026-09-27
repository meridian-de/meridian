//! Input methods, for typing what a keyboard has no keys for: apps' text
//! fields speak text-input, the program composing the text input-method,
//! and its popups of candidates show by the field.

use smithay::{
    desktop::{PopupKind, PopupManager},
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Logical, Rectangle},
    wayland::input_method::{InputMethodHandler, PopupSurface},
};
use tracing::warn;

use crate::state::State;

impl InputMethodHandler for State {
    fn new_popup(&mut self, surface: PopupSurface) {
        if let Err(error) = self.popups.track_popup(PopupKind::InputMethod(surface)) {
            warn!("an input method's popup cannot be shown: {error}");
        }
    }

    fn popup_repositioned(&mut self, _: PopupSurface) {}

    fn dismiss_popup(&mut self, surface: PopupSurface) {
        if let Some(parent) = surface.get_parent().map(|parent| parent.surface.clone()) {
            let _ = PopupManager::dismiss_popup(&parent, &PopupKind::InputMethod(surface));
        }
    }

    fn parent_geometry(&self, parent: &WlSurface) -> Rectangle<i32, Logical> {
        self.shell
            .window_by_surface(parent)
            .map(|window| window.surface.geometry())
            .unwrap_or_default()
    }
}
