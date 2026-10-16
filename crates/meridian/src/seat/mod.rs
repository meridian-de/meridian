//! The seat: its keyboard, pointer, touch and tablets, and what clients
//! ask of them.

pub mod cursor_shape;
pub mod shortcuts_inhibit;
pub mod tablet;

use smithay::{
    reexports::wayland_server::{Resource, protocol::wl_surface::WlSurface},
    wayland::compositor::CompositorHandler,
};

use crate::state::State;

impl State {
    pub(crate) fn keyboard_focus(&self) -> Option<WlSurface> {
        self.seat
            .get_keyboard()
            .and_then(|keyboard| keyboard.current_focus())
    }

    pub(crate) fn client_scale_of(&self, surface: &WlSurface) -> f64 {
        surface.client().map_or(1.0, |client| {
            self.client_compositor_state(&client).client_scale()
        })
    }
}
