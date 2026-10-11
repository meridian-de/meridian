//! Text typed into the window in use, as a keyboard with a key for each of
//! its characters would type it: for what no keyboard has keys for, such as
//! emoji.

use wayland_client::delegate_noop;
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::{
    zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1,
    zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
};

use super::{State, Wayland};

impl Wayland {
    /// Types `text` into the window that has the keyboard; false when the
    /// compositor lets the shell type nothing.
    pub fn type_text(&self, text: &str) -> bool {
        let Some(typist) = &self.typist else {
            return false;
        };
        if let Err(error) = typist.borrow_mut().type_text(text) {
            tracing::warn!("cannot type {text}: {error}");
            return false;
        }
        self.flush();
        true
    }
}

delegate_noop!(State: ZwpVirtualKeyboardManagerV1);
delegate_noop!(State: ZwpVirtualKeyboardV1);
