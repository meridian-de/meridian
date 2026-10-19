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
    Connection, Dispatch, Proxy, QueueHandle,
    protocol::{
        wl_data_device::{self, WlDataDevice},
        wl_data_device_manager::WlDataDeviceManager,
        wl_data_offer::{self, WlDataOffer},
        wl_data_source::{self, WlDataSource},
        wl_seat::WlSeat,
    },
};
use zeroize::Zeroizing;

use crate::{
    display::{Display, Heard},
    entry::Secret,
    seat::{self, Input},
};

/// The types text is offered as, and asked for in this order.
const TEXT: [&str; 3] = ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain"];

const CHUNK: usize = 4096;

#[derive(Default)]
pub(crate) struct Clipboard {
    pub(crate) manager: Option<WlDataDeviceManager>,
    device: Option<WlDataDevice>,
    offer: Option<WlDataOffer>,
    source: Option<WlDataSource>,
    reading: Option<glib::Source>,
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
        let mut heard = shared.heard.borrow_mut();
        let Some(offer) = heard.clipboard.offer.clone() else {
            return;
        };
        let offered = offer
            .data::<Mutex<Vec<String>>>()
            .map(|types| types.lock().unwrap_or_else(PoisonError::into_inner).clone())
            .unwrap_or_default();
        let Some(text) = TEXT
            .into_iter()
            .find(|text| offered.iter().any(|offered| offered == text))
        else {
            return;
        };
        let (read, write) = match pipe_with(PipeFlags::CLOEXEC) {
            Ok(ends) => ends,
            Err(error) => {
                tracing::warn!("cannot make a pipe to paste through: {error}");
                return;
            }
        };
        offer.receive(text.to_owned(), write.as_fd());
        drop(write);
        // Only this end: the other is the app's that copied.
        if let Err(error) = rustix::fs::fcntl_setfl(&read, OFlags::NONBLOCK) {
            tracing::warn!("cannot read a paste as it comes: {error}");
            return;
        }
        let weak = glib::thread_guard::ThreadGuard::new(Rc::downgrade(&self.0));
        let mut pasted = Zeroizing::new(Vec::new());
        let source = glib_unix::fd_source_new(
            read.as_raw_fd(),
            glib::IOCondition::IN | glib::IOCondition::HUP | glib::IOCondition::ERR,
            Some("paste"),
            glib::Priority::DEFAULT,
            move |_, _| {
                let mut chunk = Zeroizing::new([0; CHUNK]);
                loop {
                    match rustix::io::read(&read, &mut chunk[..]) {
                        Ok(0) => break,
                        Ok(count) => append(&mut pasted, &chunk[..count]),
                        Err(Errno::AGAIN) => return glib::ControlFlow::Continue,
                        Err(Errno::INTR) => {}
                        Err(error) => {
                            tracing::warn!("cannot read what was pasted: {error}");
                            return glib::ControlFlow::Break;
                        }
                    }
                }
                if let Some(shared) = weak.get_ref().upgrade() {
                    Display(shared).pasted(&pasted);
                }
                glib::ControlFlow::Break
            },
        );
        source.attach(Some(&glib::MainContext::ref_thread_default()));
        if let Some(reading) = heard.clipboard.reading.replace(source) {
            reading.destroy();
        }
        drop(heard);
        self.flush();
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

    pub(crate) fn copy(&self, text: String) {
        let shared = self.shared();
        let mut heard = shared.heard.borrow_mut();
        let (Some(manager), Some(device), Some(serial)) = (
            heard.clipboard.manager.clone(),
            heard.clipboard.device.clone(),
            heard.keys.serial,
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

fn write_out(fd: OwnedFd, bytes: Vec<u8>) {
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
        match event {
            wl_data_device::Event::Selection { id } => {
                if let Some(offer) = std::mem::replace(&mut heard.clipboard.offer, id) {
                    offer.destroy();
                }
            }
            // Nothing is dropped on the toolkit's surfaces.
            wl_data_device::Event::Enter {
                id: Some(offer), ..
            } => offer.destroy(),
            _ => {}
        }
    }

    wayland_client::event_created_child!(Heard, WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, Mutex::default()),
    ]);
}

impl Dispatch<WlDataOffer, Mutex<Vec<String>>> for Heard {
    fn event(
        _: &mut Self,
        _: &WlDataOffer,
        event: wl_data_offer::Event,
        offered: &Mutex<Vec<String>>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_data_offer::Event::Offer { mime_type } = event {
            offered
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(mime_type);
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
