//! virtual-keyboard: keys typed by a program, unsandboxed only, as the
//! shell types what no keyboard has keys for. The surface with the
//! keyboard hears them in the program's keymap, and in the seat's again
//! once a keyboard of the seat types.

use std::{io, os::fd::OwnedFd};

use rustix::fs::{FileType, fstat};
use smithay::reexports::{
    wayland_protocols_misc::zwp_virtual_keyboard_v1::server::{
        zwp_virtual_keyboard_manager_v1::{self, ZwpVirtualKeyboardManagerV1},
        zwp_virtual_keyboard_v1::{self, ZwpVirtualKeyboardV1},
    },
    wayland_server::{
        Client, DataInit, DisplayHandle, New, Resource, backend::ClientId,
        protocol::wl_keyboard::KeymapFormat,
    },
};
use smithay::wayland::{Dispatch2, GlobalDispatch2};
use tracing::warn;

use super::keyboard::{SerializedModifiers, xkb};
use crate::{security::unsandboxed, state::State};

const VERSION: u32 = 1;
const LARGEST_KEYMAP: usize = 4 << 20;

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, ZwpVirtualKeyboardManagerV1, _>(VERSION, ManagerGlobal);
}

fn read_keymap(fd: &OwnedFd, size: u32) -> io::Result<xkb::Keymap> {
    let invalid = |why: &str| io::Error::new(io::ErrorKind::InvalidData, why.to_owned());
    if FileType::from_raw_mode(fstat(fd)?.st_mode) != FileType::RegularFile {
        return Err(invalid("the keymap is not in a plain file"));
    }
    let size = usize::try_from(size).map_err(|_| invalid("the keymap is too large"))?;
    if size > LARGEST_KEYMAP {
        return Err(invalid("the keymap is too large"));
    }
    let mut text = vec![0; size];
    let mut read = 0;
    while read < size {
        let count = rustix::io::pread(fd, &mut text[read..], read as u64)?;
        if count == 0 {
            break;
        }
        read += count;
    }
    text.truncate(read);
    while text.last() == Some(&0) {
        text.pop();
    }
    let text = String::from_utf8(text).map_err(|_| invalid("the keymap is not text"))?;
    let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
    xkb::Keymap::new_from_string(
        &context,
        text,
        xkb::KEYMAP_FORMAT_TEXT_V1,
        xkb::KEYMAP_COMPILE_NO_FLAGS,
    )
    .ok_or_else(|| invalid("xkbcommon compiled no keymap"))
}

#[derive(Debug)]
struct ManagerGlobal;

impl GlobalDispatch2<ZwpVirtualKeyboardManagerV1, State> for ManagerGlobal {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<ZwpVirtualKeyboardManagerV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Manager);
    }

    fn can_view(&self, client: &Client) -> bool {
        unsandboxed(client)
    }
}

#[derive(Debug)]
struct Manager;

impl Dispatch2<ZwpVirtualKeyboardManagerV1, State> for Manager {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        _resource: &ZwpVirtualKeyboardManagerV1,
        request: zwp_virtual_keyboard_manager_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        if let zwp_virtual_keyboard_manager_v1::Request::CreateVirtualKeyboard { id, .. } = request
        {
            let keyboard = data_init.init(id, VirtualKeyboard);
            state.virtual_keyboard_added(keyboard);
        }
    }
}

#[derive(Debug)]
struct VirtualKeyboard;

impl Dispatch2<ZwpVirtualKeyboardV1, State> for VirtualKeyboard {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &ZwpVirtualKeyboardV1,
        request: zwp_virtual_keyboard_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        let no_keymap = |state: &State| {
            let missing = !state.virtual_keyboard_ready(resource);
            if missing {
                resource.post_error(
                    zwp_virtual_keyboard_v1::Error::NoKeymap,
                    "no keymap was given",
                );
            }
            missing
        };
        match request {
            zwp_virtual_keyboard_v1::Request::Keymap { format, fd, size } => {
                if format != u32::from(KeymapFormat::XkbV1) {
                    warn!("a virtual keyboard's keymap is of format {format}, not xkb");
                    return;
                }
                let read = read_keymap(&fd, size)
                    .and_then(|keymap| state.virtual_keymap(resource, &keymap));
                if let Err(error) = read {
                    warn!("a virtual keyboard's keymap is not taken: {error}");
                }
            }
            zwp_virtual_keyboard_v1::Request::Key {
                time,
                key,
                state: pressed,
            } => {
                if !no_keymap(state) {
                    state.virtual_key(resource, time, key, pressed != 0);
                }
            }
            zwp_virtual_keyboard_v1::Request::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
            } if !no_keymap(state) => {
                let modifiers = SerializedModifiers {
                    depressed: mods_depressed,
                    latched: mods_latched,
                    locked: mods_locked,
                    layout: group,
                };
                state.virtual_modifiers(resource, modifiers);
            }
            _ => {}
        }
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &ZwpVirtualKeyboardV1) {
        state.virtual_keyboard_gone(resource);
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    fn keymap_file(text: &[u8]) -> OwnedFd {
        let mut file = tempfile::tempfile().expect("a file");
        file.write_all(text).expect("the keymap written");
        file.into()
    }

    fn us_keymap() -> String {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        xkb::Keymap::new_from_names(
            &context,
            "",
            "",
            "us",
            "",
            None,
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        )
        .expect("a US keymap")
        .get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1)
    }

    #[test]
    fn a_keymap_is_read_to_its_nul() {
        let mut text = us_keymap().into_bytes();
        text.push(0);
        let size = u32::try_from(text.len()).expect("a small keymap");
        let keymap = read_keymap(&keymap_file(&text), size).expect("the keymap");
        assert_eq!(keymap.layout_get_name(0), "English (US)");
    }

    #[test]
    fn a_keymap_shorter_than_said_is_read_as_far_as_it_goes() {
        let text = us_keymap().into_bytes();
        let size = u32::try_from(text.len() + 4096).expect("a small keymap");
        assert!(read_keymap(&keymap_file(&text), size).is_ok());
    }

    #[test]
    fn a_socket_is_no_keymap() {
        let (ours, _theirs) = std::os::unix::net::UnixStream::pair().expect("a socket");
        assert!(read_keymap(&OwnedFd::from(ours), 64).is_err());
    }

    #[test]
    fn a_huge_keymap_is_refused() {
        let size = u32::try_from(LARGEST_KEYMAP + 1).expect("a size");
        assert!(read_keymap(&keymap_file(b"x"), size).is_err());
    }
}
