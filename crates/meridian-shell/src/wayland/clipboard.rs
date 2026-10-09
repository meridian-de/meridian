//! The clipboard, read as it changes and set, over ext-data-control, which
//! needs none of the shell's surfaces to have the keyboard.

use std::{
    fs::File,
    future::Future,
    io::Write,
    os::fd::{AsFd, OwnedFd},
    sync::{Arc, Mutex},
    thread,
};

use gio::prelude::*;
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1::{self, ExtDataControlDeviceV1},
    ext_data_control_manager_v1::ExtDataControlManagerV1,
    ext_data_control_offer_v1::{self, ExtDataControlOfferV1},
    ext_data_control_source_v1::{self, ExtDataControlSourceV1},
};

use super::{State, Wayland};

const TEXT_TYPES: [&str; 4] = [
    "text/plain;charset=utf-8",
    "text/plain",
    "UTF8_STRING",
    "STRING",
];
const SECRET: &str = "x-kde-passwordManagerHint";
const LONGEST: usize = 1 << 20;
const CHUNK: usize = 64 * 1024;

type Types = Mutex<Vec<String>>;

pub(super) struct Clipboard {
    manager: ExtDataControlManagerV1,
    device: ExtDataControlDeviceV1,
}

impl Clipboard {
    pub(super) fn new(
        manager: ExtDataControlManagerV1,
        seat: &wayland_client::protocol::wl_seat::WlSeat,
        handle: &QueueHandle<State>,
    ) -> Self {
        let device = manager.get_data_device(seat, handle, ());
        Self { manager, device }
    }
}

impl Wayland {
    /// The text copied last, read once: none when it was read already, or
    /// what was copied is not text, or is a password.
    pub fn take_copied(&self) -> Option<impl Future<Output = Option<String>> + use<>> {
        let offer = self.state.borrow_mut().copied.take()?;
        let types = offer
            .data::<Types>()
            .map(|types| {
                types
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone()
            })
            .unwrap_or_default();
        let text_type = TEXT_TYPES
            .into_iter()
            .find(|text_type| types.iter().any(|offered| offered == text_type))
            .filter(|_| !types.iter().any(|offered| offered == SECRET));
        let pipe = text_type.and_then(|text_type| {
            let (read, write) = std::io::pipe()
                .inspect_err(|error| {
                    tracing::warn!("cannot read the clipboard: {error}");
                })
                .ok()?;
            offer.receive(text_type.to_owned(), write.as_fd());
            Some(read)
        });
        offer.destroy();
        self.flush();
        Some(read_text(pipe?.into()))
    }

    /// Puts `text` on the clipboard.
    pub fn copy(&self, text: &str) {
        self.put(&TEXT_TYPES, Arc::from(text.as_bytes()));
    }

    /// Puts a PNG picture on the clipboard; false when the shell cannot
    /// without the keyboard.
    pub fn copy_png(&self, png: &[u8]) -> bool {
        self.put(&["image/png"], Arc::from(png))
    }

    /// Puts the file at `uri` on the clipboard; false when the shell cannot
    /// without the keyboard.
    pub fn copy_uri(&self, uri: &str) -> bool {
        self.put(
            &["text/uri-list"],
            Arc::from(format!("{uri}\r\n").as_bytes()),
        )
    }

    fn put(&self, types: &[&str], bytes: Arc<[u8]>) -> bool {
        let Some(clipboard) = &self.clipboard else {
            return false;
        };
        let handle = self.state.borrow().handle.clone();
        let source = clipboard.manager.create_data_source(&handle, bytes);
        for &mime_type in types {
            source.offer(mime_type.to_owned());
        }
        clipboard.device.set_selection(Some(&source));
        self.flush();
        true
    }
}

async fn read_text(read: OwnedFd) -> Option<String> {
    let stream = gio_unix::InputStream::take_fd(read);
    let mut text = Vec::new();
    loop {
        let bytes = stream
            .read_bytes_future(CHUNK, glib::Priority::DEFAULT)
            .await
            .ok()?;
        if bytes.is_empty() {
            break;
        }
        text.extend_from_slice(&bytes);
        if text.len() > LONGEST {
            return None;
        }
    }
    String::from_utf8(text).ok()
}

impl Dispatch<ExtDataControlDeviceV1, ()> for State {
    fn event(
        state: &mut Self,
        device: &ExtDataControlDeviceV1,
        event: ext_data_control_device_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_data_control_device_v1::Event::Selection { id } => {
                if let Some(unread) = std::mem::replace(&mut state.copied, id) {
                    unread.destroy();
                }
                state.changes.copied = true;
            }
            ext_data_control_device_v1::Event::PrimarySelection { id: Some(offer) } => {
                offer.destroy();
            }
            ext_data_control_device_v1::Event::Finished => device.destroy(),
            _ => {}
        }
    }

    wayland_client::event_created_child!(State, ExtDataControlDeviceV1, [
        ext_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (ExtDataControlOfferV1, Types::default()),
    ]);
}

impl Dispatch<ExtDataControlOfferV1, Types> for State {
    fn event(
        _: &mut Self,
        _: &ExtDataControlOfferV1,
        event: ext_data_control_offer_v1::Event,
        types: &Types,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_data_control_offer_v1::Event::Offer { mime_type } = event {
            types
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(mime_type);
        }
    }
}

impl Dispatch<ExtDataControlSourceV1, Arc<[u8]>> for State {
    fn event(
        _: &mut Self,
        source: &ExtDataControlSourceV1,
        event: ext_data_control_source_v1::Event,
        bytes: &Arc<[u8]>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            // On a thread, as whoever pastes may read it slowly.
            ext_data_control_source_v1::Event::Send { fd, .. } => {
                let bytes = Arc::clone(bytes);
                thread::spawn(move || {
                    let _ = File::from(fd).write_all(&bytes);
                });
            }
            ext_data_control_source_v1::Event::Cancelled => source.destroy(),
            _ => {}
        }
    }
}

wayland_client::delegate_noop!(State: ignore ExtDataControlManagerV1);
