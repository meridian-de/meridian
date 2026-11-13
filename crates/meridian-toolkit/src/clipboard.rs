//! The clipboard as text fields use it: what the seat's selection holds,
//! read as text when pasted, and text copied offered on it until something
//! else is.

use std::{
    os::fd::{AsFd, AsRawFd, OwnedFd},
    rc::Rc,
    sync::{Mutex, PoisonError},
};

use rustix::{
    fs::OFlags,
    io::Errno,
    pipe::{PipeFlags, pipe_with},
};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, WEnum,
    protocol::{
        wl_data_device::{self, WlDataDevice},
        wl_data_device_manager::{DndAction, WlDataDeviceManager},
        wl_data_offer::{self, WlDataOffer},
        wl_data_source::{self, WlDataSource},
        wl_seat::WlSeat,
    },
};
use zeroize::Zeroizing;

use crate::{
    carry,
    display::{Display, Heard},
    entry::Secret,
    seat::{self, Input},
};

/// The types text is offered as, and asked for in this order.
pub(crate) const TEXT: [&str; 3] = ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain"];

const CHUNK: usize = 4096;

#[derive(Default)]
pub(crate) struct Clipboard {
    pub(crate) manager: Option<WlDataDeviceManager>,
    pub(crate) device: Option<WlDataDevice>,
    offer: Option<WlDataOffer>,
    source: Option<WlDataSource>,
    reading: Option<glib::Source>,
}

pub(crate) struct Offered {
    pub(crate) types: Vec<String>,
    pub(crate) action: DndAction,
}

impl Default for Offered {
    fn default() -> Self {
        Self {
            types: Vec::new(),
            action: DndAction::empty(),
        }
    }
}

pub(crate) const FILES: &str = "text/uri-list";

pub(crate) fn offers(offer: &WlDataOffer, as_type: &str) -> bool {
    offer.data::<Mutex<Offered>>().is_some_and(|offered| {
        offered
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .types
            .iter()
            .any(|offered| offered == as_type)
    })
}

pub(crate) fn text_of(offer: &WlDataOffer) -> Option<&'static str> {
    let offered = offer.data::<Mutex<Offered>>()?;
    let offered = offered.lock().unwrap_or_else(PoisonError::into_inner);
    TEXT.into_iter()
        .find(|text| offered.types.iter().any(|offered| offered == text))
}

pub(crate) fn action_of(offer: &WlDataOffer) -> DndAction {
    offer
        .data::<Mutex<Offered>>()
        .map_or(DndAction::empty(), |offered| {
            offered
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .action
        })
}

impl Clipboard {
    pub(crate) fn add_seat(&mut self, seat: &WlSeat, handle: &QueueHandle<Heard>) {
        if let Some(manager) = &self.manager {
            self.device = Some(manager.get_data_device(seat, handle, ()));
        }
    }
}

impl Display {
    pub(crate) fn paste(&self) {
        let shared = self.shared();
        let Some(offer) = shared.heard.borrow().clipboard.offer.clone() else {
            return;
        };
        let Some(text) = text_of(&offer) else {
            return;
        };
        let reading = self.receive(&offer, text, "paste", |display, pasted| {
            if let Some(pasted) = pasted {
                display.pasted(pasted);
            }
        });
        if let Some(reading) =
            std::mem::replace(&mut shared.heard.borrow_mut().clipboard.reading, reading)
        {
            reading.destroy();
        }
    }

    pub(crate) fn receive(
        &self,
        offer: &WlDataOffer,
        text: &str,
        name: &str,
        done: impl FnOnce(&Self, Option<&[u8]>) + Send + 'static,
    ) -> Option<glib::Source> {
        let (read, write) = match pipe_with(PipeFlags::CLOEXEC) {
            Ok(ends) => ends,
            Err(error) => {
                tracing::warn!("cannot make a pipe to read a {name} through: {error}");
                done(self, None);
                return None;
            }
        };
        offer.receive(text.to_owned(), write.as_fd());
        drop(write);
        self.flush();
        // Only this end: the other is the app's that offers it.
        if let Err(error) = rustix::fs::fcntl_setfl(&read, OFlags::NONBLOCK) {
            tracing::warn!("cannot read a {name} as it comes: {error}");
            done(self, None);
            return None;
        }
        let weak = glib::thread_guard::ThreadGuard::new(Rc::downgrade(&self.0));
        let mut done = Some(done);
        let mut taken = Zeroizing::new(Vec::new());
        let name = name.to_owned();
        let source = glib_unix::fd_source_new(
            read.as_raw_fd(),
            glib::IOCondition::IN | glib::IOCondition::HUP | glib::IOCondition::ERR,
            Some("receive"),
            glib::Priority::DEFAULT,
            move |_, _| {
                let mut chunk = Zeroizing::new([0; CHUNK]);
                let read_out = loop {
                    match rustix::io::read(&read, &mut chunk[..]) {
                        Ok(0) => break true,
                        Ok(count) => append(&mut taken, &chunk[..count]),
                        Err(Errno::AGAIN) => return glib::ControlFlow::Continue,
                        Err(Errno::INTR) => {}
                        Err(error) => {
                            tracing::warn!("cannot read the {name}: {error}");
                            break false;
                        }
                    }
                };
                if let (Some(shared), Some(done)) = (weak.get_ref().upgrade(), done.take()) {
                    done(&Display(shared), read_out.then_some(&taken[..]));
                }
                glib::ControlFlow::Break
            },
        );
        source.attach(Some(&glib::MainContext::ref_thread_default()));
        Some(source)
    }

    fn pasted(&self, bytes: &[u8]) {
        let text = match std::str::from_utf8(bytes) {
            Ok(text) => Secret::from(text),
            Err(_) => Secret::from(String::from_utf8_lossy(bytes).into_owned()),
        };
        {
            let mut heard = self.shared().heard.borrow_mut();
            if let Some(surface) = heard.keys.focus.clone() {
                seat::queue(&mut heard, &surface, Input::Pasted(text));
            }
        }
        self.tell();
    }

    /// Puts `text` on the clipboard, as the press or key last struck asks.
    pub fn copy(&self, text: String) {
        let Some((_, serial)) = self.last_input() else {
            return;
        };
        let shared = self.shared();
        let mut heard = shared.heard.borrow_mut();
        let (Some(manager), Some(device)) = (
            heard.clipboard.manager.clone(),
            heard.clipboard.device.clone(),
        ) else {
            return;
        };
        let source = manager.create_data_source(&shared.handle, text);
        for text in TEXT {
            source.offer(text.to_owned());
        }
        device.set_selection(Some(&source), serial);
        if let Some(copied) = heard.clipboard.source.replace(source) {
            copied.destroy();
        }
        drop(heard);
        self.flush();
    }
}

fn append(pasted: &mut Zeroizing<Vec<u8>>, bytes: &[u8]) {
    if pasted.capacity() - pasted.len() < bytes.len() {
        let mut grown = Zeroizing::new(Vec::with_capacity(
            (pasted.len() + bytes.len()).next_power_of_two(),
        ));
        grown.extend_from_slice(pasted);
        *pasted = grown;
    }
    pasted.extend_from_slice(bytes);
}

pub(crate) fn write_out(fd: OwnedFd, bytes: Vec<u8>) {
    if let Err(error) = rustix::fs::fcntl_setfl(&fd, OFlags::NONBLOCK) {
        tracing::warn!("cannot write what was copied as it is read: {error}");
        return;
    }
    let mut written = 0;
    let source = glib_unix::fd_source_new(
        fd.as_raw_fd(),
        glib::IOCondition::OUT | glib::IOCondition::HUP | glib::IOCondition::ERR,
        Some("copy"),
        glib::Priority::DEFAULT,
        move |_, _| {
            while written < bytes.len() {
                let end = bytes.len().min(written + CHUNK);
                match rustix::io::write(&fd, &bytes[written..end]) {
                    Ok(count) => written += count,
                    Err(Errno::AGAIN) => return glib::ControlFlow::Continue,
                    Err(Errno::INTR) => {}
                    Err(error) => {
                        tracing::warn!("cannot write what was copied: {error}");
                        break;
                    }
                }
            }
            glib::ControlFlow::Break
        },
    );
    source.attach(Some(&glib::MainContext::ref_thread_default()));
}

wayland_client::delegate_noop!(Heard: ignore WlDataDeviceManager);

impl Dispatch<WlDataDevice, ()> for Heard {
    fn event(
        heard: &mut Self,
        _: &WlDataDevice,
        event: wl_data_device::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_data_device::Event::Selection { id } = event {
            if let Some(offer) = std::mem::replace(&mut heard.clipboard.offer, id) {
                offer.destroy();
            }
        } else {
            carry::heard(heard, event);
        }
    }

    wayland_client::event_created_child!(Heard, WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, Mutex::default()),
    ]);
}

impl Dispatch<WlDataOffer, Mutex<Offered>> for Heard {
    fn event(
        _: &mut Self,
        _: &WlDataOffer,
        event: wl_data_offer::Event,
        offered: &Mutex<Offered>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let mut offered = offered.lock().unwrap_or_else(PoisonError::into_inner);
        match event {
            wl_data_offer::Event::Offer { mime_type } => offered.types.push(mime_type),
            wl_data_offer::Event::Action {
                dnd_action: WEnum::Value(action),
            } => offered.action = action,
            _ => {}
        }
    }
}

impl Dispatch<WlDataSource, String> for Heard {
    fn event(
        heard: &mut Self,
        source: &WlDataSource,
        event: wl_data_source::Event,
        text: &String,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_source::Event::Send { fd, .. } => write_out(fd, text.as_bytes().to_vec()),
            wl_data_source::Event::Cancelled => {
                if heard.clipboard.source.as_ref() == Some(source) {
                    heard.clipboard.source = None;
                }
                source.destroy();
            }
            _ => {}
        }
    }
}
