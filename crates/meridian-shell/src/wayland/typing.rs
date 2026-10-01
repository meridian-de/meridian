//! Text typed into the window in use, as a keyboard with a key for each of
//! its characters would type it: for what no keyboard has keys for, such as
//! emoji.

use std::{
    fmt::Write as _,
    io::Write,
    os::fd::AsFd,
    time::{SystemTime, UNIX_EPOCH},
};

use wayland_client::{delegate_noop, protocol::wl_keyboard};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::{
    zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1,
    zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
};

use super::{State, Wayland};
use crate::LOG_DOMAIN;

const FIRST_KEY: u32 = 9;

impl Wayland {
    /// Types `text` into the window that has the keyboard; false when the
    /// compositor lets the shell type nothing.
    pub fn type_text(&self, text: &str) -> bool {
        let Some(keyboard) = &self.keyboard else {
            return false;
        };
        let characters: Vec<char> = text.chars().collect();
        if let Err(error) = give_keymap(keyboard, &characters) {
            glib::g_warning!(LOG_DOMAIN, "cannot type {text}: {error}");
            return false;
        }
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_millis() as u32);
        for key in (FIRST_KEY - 8..).take(characters.len()) {
            keyboard.key(time, key, wl_keyboard::KeyState::Pressed.into());
            keyboard.key(time, key, wl_keyboard::KeyState::Released.into());
        }
        self.flush();
        true
    }
}

fn give_keymap(keyboard: &ZwpVirtualKeyboardV1, characters: &[char]) -> std::io::Result<()> {
    // Xwayland drops a keymap that binds no modifier, keeping its own, so a
    // key never pressed holds Alt.
    let (mut codes, mut symbols) = (
        String::from("<K8> = 8;"),
        String::from("key <K8> { [ Alt_L ] };"),
    );
    for (code, &character) in (FIRST_KEY..).zip(characters) {
        let _ = write!(codes, "<K{code}> = {code};");
        let _ = write!(
            symbols,
            "key <K{code}> {{ [ U{:04X} ] }};",
            u32::from(character)
        );
    }
    let last = FIRST_KEY + u32::try_from(characters.len()).unwrap_or(u32::MAX);
    let keymap = format!(
        "xkb_keymap {{\n\
         xkb_keycodes {{ minimum = 8; maximum = {last}; {codes} }};\n\
         xkb_types {{ include \"complete\" }};\n\
         xkb_compatibility {{ include \"complete\" }};\n\
         xkb_symbols {{ {symbols} }};\n\
         }};\n\0"
    );
    let file = rustix::fs::memfd_create("keymap", rustix::fs::MemfdFlags::CLOEXEC)?;
    let mut file = std::fs::File::from(file);
    file.write_all(keymap.as_bytes())?;
    keyboard.keymap(
        wl_keyboard::KeymapFormat::XkbV1.into(),
        file.as_fd(),
        u32::try_from(keymap.len()).unwrap_or(u32::MAX),
    );
    Ok(())
}

delegate_noop!(State: ZwpVirtualKeyboardManagerV1);
delegate_noop!(State: ZwpVirtualKeyboardV1);
