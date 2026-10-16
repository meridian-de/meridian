//! The seat: its keyboard, pointer, touch and tablets, and what clients
//! ask of them.

pub mod shortcuts_inhibit;

use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;

use crate::state::State;

impl State {
    pub(crate) fn keyboard_focus(&self) -> Option<WlSurface> {
        self.seat
            .get_keyboard()
            .and_then(|keyboard| keyboard.current_focus())
    }
}
