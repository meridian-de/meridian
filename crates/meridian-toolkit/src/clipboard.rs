//! The clipboard as text fields use it: what the seat's selection holds,
//! read as text when pasted, and text copied offered on it until something
//! else is.

use std::{
    cell::{Cell, RefCell},
    os::fd::{AsFd, OwnedFd},
    rc::Rc,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use rustix::{
    fs::OFlags,
    io::Errno,
    pipe::{PipeFlags, pipe_with},
};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, WEnum,
    backend::ObjectId,
    protocol::{
        wl_data_device::{self, WlDataDevice},
        wl_data_device_manager::{DndAction, WlDataDeviceManager},
        wl_data_offer::{self, WlDataOffer},
        wl_data_source::{self, WlDataSource},
        wl_seat::WlSeat,
    },
};
use wayland_protocols::wp::primary_selection::zv1::client::{
    zwp_primary_selection_device_manager_v1::ZwpPrimarySelectionDeviceManagerV1,
    zwp_primary_selection_device_v1::{self, ZwpPrimarySelectionDeviceV1},
    zwp_primary_selection_offer_v1::{self, ZwpPrimarySelectionOfferV1},
    zwp_primary_selection_source_v1::{self, ZwpPrimarySelectionSourceV1},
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

pub(crate) const COPIED_FILES: &str = "x-special/gnome-copied-files";

const CHUNK: usize = 4096;
/// How much of a paste is read per loop wake before yielding back to the
/// loop: one Linux default pipe buffer keeps normal pastes in a single turn
/// while preventing a non-stop sender from starving input.
const MAX_PER_WAKE: usize = 64 * 1024;
// Matches the 64 MiB encoded image limit so clipboard screenshots fit while
// bounding memory against a peer that streams indefinitely.
const MAX_RECEIVED_BYTES: usize = 64 * 1024 * 1024;
const MAX_WRITING: usize = 64;
/// How long a paste may take nothing before a new one takes its place
/// among the [`MAX_WRITING`]: a pipe never read gives way, one read
/// slowly keeps its place.
const STALLED: Duration = Duration::from_secs(10);

thread_local! {
    static WRITING: RefCell<Vec<Place>> = const { RefCell::new(Vec::new()) };
}

struct Place {
    moved: Rc<Cell<Instant>>,
    source: Option<meridian_loop::Source>,
}

/// Files held on the clipboard: their URIs and whether the operation is a
/// cut (false for copy).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardFiles {
    pub uris: Vec<String>,
    pub cut: bool,
}

/// A picture held on the clipboard: its bytes, of the type `mime`, as
/// `image/png`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardImage {
    pub mime: String,
    pub bytes: Vec<u8>,
}

pub(crate) enum Copied {
    Text(Arc<[u8]>),
    Files(ClipboardFiles),
}

#[derive(Default)]
pub(crate) struct Clipboard {
    pub(crate) manager: Option<WlDataDeviceManager>,
    pub(crate) device: Option<WlDataDevice>,
    devices: Vec<(ObjectId, WlDataDevice)>,
    offer: Option<WlDataOffer>,
    source: Option<WlDataSource>,
    own_text: Option<String>,
    own_files: Option<ClipboardFiles>,
    reading: Option<meridian_loop::Source>,
    pub(crate) primary_manager: Option<ZwpPrimarySelectionDeviceManagerV1>,
    primary_device: Option<ZwpPrimarySelectionDeviceV1>,
    primary_devices: Vec<(ObjectId, ZwpPrimarySelectionDeviceV1)>,
    primary_offer: Option<ZwpPrimarySelectionOfferV1>,
    primary_source: Option<ZwpPrimarySelectionSourceV1>,
    primary_own_text: Option<String>,
    primary_reading: Option<meridian_loop::Source>,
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

fn first_text_type(types: &[String]) -> Option<&'static str> {
    TEXT.into_iter()
        .find(|text| types.iter().any(|offered| offered == text))
}

pub(crate) fn text_of(offer: &WlDataOffer) -> Option<&'static str> {
    let offered = offer.data::<Mutex<Offered>>()?;
    let offered = offered.lock().unwrap_or_else(PoisonError::into_inner);
    first_text_type(&offered.types)
}

fn primary_text_of(offer: &ZwpPrimarySelectionOfferV1) -> Option<&'static str> {
    let offered = offer.data::<Mutex<Vec<String>>>()?;
    let offered = offered.lock().unwrap_or_else(PoisonError::into_inner);
    first_text_type(&offered)
}

fn image_of(offer: &WlDataOffer) -> Option<String> {
    let offered = offer.data::<Mutex<Offered>>()?;
    let offered = offered.lock().unwrap_or_else(PoisonError::into_inner);
    let types = &offered.types;
    types
        .iter()
        .find(|offered| *offered == "image/png")
        .or_else(|| types.iter().find(|offered| offered.starts_with("image/")))
        .cloned()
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

fn release_data_device(device: &WlDataDevice) {
    if device.version() >= 2 {
        device.release();
    }
}

impl Clipboard {
    pub(crate) fn add_seat(&mut self, seat: &WlSeat, handle: &QueueHandle<Heard>) {
        let seat_id = seat.id();
        if let Some(manager) = &self.manager {
            if let Some(index) = self.devices.iter().position(|(id, _)| *id == seat_id) {
                let (_, previous) = self.devices.remove(index);
                release_data_device(&previous);
            }
            self.devices
                .push((seat_id.clone(), manager.get_data_device(seat, handle, ())));
            self.device = self.devices.first().map(|(_, device)| device.clone());
        }
        if let Some(manager) = &self.primary_manager {
            if let Some(index) = self
                .primary_devices
                .iter()
                .position(|(id, _)| *id == seat_id)
            {
                let (_, previous) = self.primary_devices.remove(index);
                previous.destroy();
            }
            self.primary_devices
                .push((seat_id, manager.get_device(seat, handle, ())));
            self.primary_device = self
                .primary_devices
                .first()
                .map(|(_, device)| device.clone());
        }
    }

    pub(crate) fn remove_seat(&mut self, seat_id: &ObjectId) {
        if let Some(index) = self.devices.iter().position(|(id, _)| id == seat_id) {
            let (_, gone) = self.devices.remove(index);
            release_data_device(&gone);
        }
        self.device = self.devices.first().map(|(_, device)| device.clone());
        if let Some(index) = self
            .primary_devices
            .iter()
            .position(|(id, _)| id == seat_id)
        {
            let (_, gone) = self.primary_devices.remove(index);
            gone.destroy();
        }
        self.primary_device = self
            .primary_devices
            .first()
            .map(|(_, device)| device.clone());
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
        self.set_reading(reading);
    }

    pub(crate) fn receive(
        &self,
        offer: &WlDataOffer,
        text: &str,
        name: &str,
        done: impl FnOnce(&Self, Option<&[u8]>) + 'static,
    ) -> Option<meridian_loop::Source> {
        self.receive_pipe(|fd| offer.receive(text.to_owned(), fd), name, done)
    }

    fn set_reading(&self, reading: Option<meridian_loop::Source>) {
        let previous = std::mem::replace(
            &mut self.shared().heard.borrow_mut().clipboard.reading,
            reading,
        );
        drop(previous);
    }

    fn set_primary_reading(&self, reading: Option<meridian_loop::Source>) {
        let previous = std::mem::replace(
            &mut self.shared().heard.borrow_mut().clipboard.primary_reading,
            reading,
        );
        drop(previous);
    }

    fn receive_pipe(
        &self,
        ask: impl FnOnce(std::os::fd::BorrowedFd<'_>),
        name: &str,
        done: impl FnOnce(&Self, Option<&[u8]>) + 'static,
    ) -> Option<meridian_loop::Source> {
        let (read, write) = match pipe_with(PipeFlags::CLOEXEC) {
            Ok(ends) => ends,
            Err(error) => {
                tracing::warn!("cannot make a pipe to read a {name} through: {error}");
                done(self, None);
                return None;
            }
        };
        ask(write.as_fd());
        drop(write);
        self.flush();
        let weak = Rc::downgrade(&self.0);
        read_pipe(read, name, MAX_RECEIVED_BYTES, move |bytes| {
            let Some(shared) = weak.upgrade() else {
                return;
            };
            if shared.heard.try_borrow_mut().is_ok() {
                done(&Display(shared), bytes);
            } else {
                let owned = bytes.map(<[u8]>::to_vec);
                meridian_loop::idle(move || done(&Display(shared), owned.as_deref()));
            }
        })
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
        heard.clipboard.own_files = None;
        let bytes = Arc::from(text.as_bytes());
        heard.clipboard.own_text = Some(text);
        let (Some(manager), Some(device)) = (
            heard.clipboard.manager.clone(),
            heard.clipboard.device.clone(),
        ) else {
            return;
        };
        let source = manager.create_data_source(&shared.handle, Copied::Text(bytes));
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

    /// Whether the clipboard currently offers plain text.
    pub fn has_clipboard_text(&self) -> bool {
        let heard = self.shared().heard.borrow();
        heard.clipboard.own_text.is_some()
            || heard
                .clipboard
                .offer
                .as_ref()
                .is_some_and(|offer| text_of(offer).is_some())
    }

    /// Reads plain text from the clipboard, calling `done` once it arrives.
    pub fn read_clipboard_text(&self, done: impl FnOnce(Option<String>) + 'static) {
        let shared = self.shared();
        let (own, offer) = {
            let heard = shared.heard.borrow();
            (
                heard.clipboard.own_text.clone(),
                heard.clipboard.offer.clone(),
            )
        };
        if let Some(text) = own {
            done(Some(text));
            return;
        }
        let Some((offer, mime)) = offer.and_then(|offer| text_of(&offer).map(|mime| (offer, mime)))
        else {
            done(None);
            return;
        };
        let reading = self.receive(&offer, mime, "clipboard text", move |_, bytes| {
            done(bytes.map(decode_utf8));
        });
        self.set_reading(reading);
    }

    /// Puts `text` on the primary selection, as the press or key last struck asks.
    pub fn copy_primary(&self, text: String) {
        let Some((_, serial)) = self.last_input() else {
            return;
        };
        let shared = self.shared();
        let mut heard = shared.heard.borrow_mut();
        let bytes: Arc<[u8]> = Arc::from(text.as_bytes());
        heard.clipboard.primary_own_text = Some(text);
        let (Some(manager), Some(device)) = (
            heard.clipboard.primary_manager.clone(),
            heard.clipboard.primary_device.clone(),
        ) else {
            return;
        };
        let source = manager.create_source(&shared.handle, bytes);
        for mime in TEXT {
            source.offer(mime.to_owned());
        }
        device.set_selection(Some(&source), serial);
        if let Some(old) = heard.clipboard.primary_source.replace(source) {
            old.destroy();
        }
        drop(heard);
        self.flush();
    }

    /// Whether the primary selection currently offers plain text.
    pub fn has_primary_text(&self) -> bool {
        let heard = self.shared().heard.borrow();
        heard.clipboard.primary_own_text.is_some()
            || heard
                .clipboard
                .primary_offer
                .as_ref()
                .is_some_and(|offer| primary_text_of(offer).is_some())
    }

    /// Reads plain text from the primary selection, calling `done` once it arrives.
    pub fn read_primary_text(&self, done: impl FnOnce(Option<String>) + 'static) {
        let shared = self.shared();
        let (own, offer) = {
            let heard = shared.heard.borrow();
            (
                heard.clipboard.primary_own_text.clone(),
                heard.clipboard.primary_offer.clone(),
            )
        };
        if let Some(text) = own {
            done(Some(text));
            return;
        }
        let Some((offer, mime)) =
            offer.and_then(|offer| primary_text_of(&offer).map(|mime| (offer, mime)))
        else {
            done(None);
            return;
        };
        let reading = self.receive_pipe(
            |fd| offer.receive(mime.to_owned(), fd),
            "primary selection",
            move |_, bytes| {
                done(bytes.map(decode_utf8));
            },
        );
        self.set_primary_reading(reading);
    }

    /// Puts file `uris` on the clipboard, marked as `cut` or copied, as the
    /// press or key last struck asks.
    pub fn copy_files(&self, uris: Vec<String>, cut: bool) {
        let files = ClipboardFiles { uris, cut };
        let shared = self.shared();
        let serial = self.last_input().map(|(_, serial)| serial);
        let mut heard = shared.heard.borrow_mut();
        heard.clipboard.own_text = None;
        heard.clipboard.own_files = Some(files.clone());
        let (Some(serial), Some(manager), Some(device)) = (
            serial,
            heard.clipboard.manager.clone(),
            heard.clipboard.device.clone(),
        ) else {
            return;
        };
        let source = manager.create_data_source(&shared.handle, Copied::Files(files));
        source.offer(COPIED_FILES.to_owned());
        source.offer(FILES.to_owned());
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

    /// Whether the clipboard currently offers files.
    pub fn has_clipboard_files(&self) -> bool {
        let heard = self.shared().heard.borrow();
        if heard.clipboard.own_files.is_some() {
            return true;
        }
        heard
            .clipboard
            .offer
            .as_ref()
            .is_some_and(|offer| offers(offer, COPIED_FILES) || offers(offer, FILES))
    }

    /// Whether the clipboard holds a picture and no files, as a screenshot
    /// copied does.
    pub fn has_clipboard_image(&self) -> bool {
        !self.has_clipboard_files()
            && self
                .shared()
                .heard
                .borrow()
                .clipboard
                .offer
                .as_ref()
                .is_some_and(|offer| image_of(offer).is_some())
    }

    /// Reads the picture the clipboard holds, calling `done` once it has
    /// arrived.
    pub fn read_clipboard_image(&self, done: impl FnOnce(Option<ClipboardImage>) + 'static) {
        let shared = self.shared();
        let offer = shared.heard.borrow().clipboard.offer.clone();
        let Some((offer, mime)) =
            offer.and_then(|offer| image_of(&offer).map(|mime| (offer, mime)))
        else {
            done(None);
            return;
        };
        let reading = self.receive(&offer, &mime.clone(), "clipboard picture", |_, bytes| {
            done(bytes.map(|bytes| ClipboardImage {
                mime,
                bytes: bytes.to_vec(),
            }));
        });
        self.set_reading(reading);
    }

    /// Reads file URIs from the clipboard, calling `done` once they arrive.
    pub fn read_clipboard_files(&self, done: impl FnOnce(Option<ClipboardFiles>) + 'static) {
        let shared = self.shared();
        let (own, offer) = {
            let heard = shared.heard.borrow();
            (
                heard.clipboard.own_files.clone(),
                heard.clipboard.offer.clone(),
            )
        };
        if let Some(files) = own {
            done(Some(files));
            return;
        }
        let Some(offer) = offer else {
            done(None);
            return;
        };
        let (mime, gnome_format) = if offers(&offer, COPIED_FILES) {
            (COPIED_FILES, true)
        } else if offers(&offer, FILES) {
            (FILES, false)
        } else {
            done(None);
            return;
        };
        let reading = self.receive(&offer, mime, "clipboard files", move |_, bytes| {
            let parsed = bytes.and_then(|bytes| {
                let text = String::from_utf8_lossy(bytes);
                if gnome_format {
                    parse_copied_files(&text)
                } else {
                    parse_uri_list(&text)
                }
            });
            done(parsed);
        });
        self.set_reading(reading);
    }
}

fn decode_utf8(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_owned(),
        Err(_) => String::from_utf8_lossy(bytes).into_owned(),
    }
}

fn format_copied_files(files: &ClipboardFiles) -> String {
    let mut out = String::from(if files.cut { "cut" } else { "copy" });
    for uri in &files.uris {
        out.push('\n');
        out.push_str(uri);
    }
    out
}

pub(crate) fn files_as_text(uris: &[String]) -> String {
    let lines: Vec<String> = uris
        .iter()
        .map(|uri| {
            meridian_desktop::exec::path_of_uri(uri)
                .and_then(|path| path.into_os_string().into_string().ok())
                .unwrap_or_else(|| uri.clone())
        })
        .collect();
    lines.join("\n")
}

fn format_uri_list(uris: &[String]) -> String {
    let mut out = String::new();
    for uri in uris {
        out.push_str(uri);
        out.push_str("\r\n");
    }
    out
}

fn parse_copied_files(text: &str) -> Option<ClipboardFiles> {
    let mut lines = text.lines();
    let mode = lines.next()?.trim();
    let cut = match mode {
        "cut" => true,
        "copy" => false,
        _ => return None,
    };
    let uris: Vec<String> = lines
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_owned)
        .collect();
    (!uris.is_empty()).then_some(ClipboardFiles { uris, cut })
}

fn parse_uri_list(text: &str) -> Option<ClipboardFiles> {
    let uris: Vec<String> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_owned)
        .collect();
    (!uris.is_empty()).then_some(ClipboardFiles { uris, cut: false })
}

struct PendingRead<F: FnOnce(Option<&[u8]>)> {
    done: Option<F>,
}

impl<F: FnOnce(Option<&[u8]>)> PendingRead<F> {
    fn new(done: F) -> Self {
        Self { done: Some(done) }
    }

    fn finish(&mut self, bytes: Option<&[u8]>) {
        if let Some(done) = self.done.take() {
            done(bytes);
        }
    }
}

impl<F: FnOnce(Option<&[u8]>)> Drop for PendingRead<F> {
    fn drop(&mut self) {
        self.finish(None);
    }
}

fn read_pipe(
    read: OwnedFd,
    name: &str,
    max_bytes: usize,
    done: impl FnOnce(Option<&[u8]>) + 'static,
) -> Option<meridian_loop::Source> {
    let mut pending = PendingRead::new(done);
    // Only this end: the other is the app's that offers it.
    if let Err(error) = rustix::fs::fcntl_setfl(&read, OFlags::NONBLOCK) {
        tracing::warn!("cannot read a {name} as it comes: {error}");
        return None;
    }
    let waited = match read.try_clone() {
        Ok(waited) => waited,
        Err(error) => {
            tracing::warn!("cannot read a {name} as it comes: {error}");
            return None;
        }
    };
    let mut taken = Zeroizing::new(Vec::new());
    let name = name.to_owned();
    let source = meridian_loop::readable(waited, move || {
        let mut chunk = Zeroizing::new([0; CHUNK]);
        let mut read_this_wake = 0;
        let read_out = loop {
            match rustix::io::read(&read, &mut chunk[..]) {
                Ok(0) => break true,
                Ok(count) => {
                    if !append_bounded(&mut taken, &chunk[..count], max_bytes) {
                        tracing::warn!("{name} exceeded the {max_bytes}-byte limit");
                        break false;
                    }
                    read_this_wake += count;
                    if read_this_wake >= MAX_PER_WAKE {
                        return true;
                    }
                }
                Err(Errno::AGAIN) => return true,
                Err(Errno::INTR) => {}
                Err(error) => {
                    tracing::warn!("cannot read the {name}: {error}");
                    break false;
                }
            }
        };
        pending.finish(read_out.then_some(&taken[..]));
        false
    });
    source
        .inspect_err(|error| tracing::warn!("cannot read a paste as it comes: {error}"))
        .ok()
}

fn append_bounded(pasted: &mut Zeroizing<Vec<u8>>, bytes: &[u8], limit: usize) -> bool {
    let Some(needed) = pasted.len().checked_add(bytes.len()) else {
        return false;
    };
    if needed > limit {
        return false;
    }
    if pasted.capacity() - pasted.len() < bytes.len() {
        let capacity = needed
            .checked_next_power_of_two()
            .map_or(limit, |grown| grown.min(limit));
        let mut grown = Zeroizing::new(Vec::with_capacity(capacity));
        grown.extend_from_slice(pasted);
        *pasted = grown;
    }
    pasted.extend_from_slice(bytes);
    true
}

/// Writes `bytes` to `fd` on this thread's loop as it takes them, then
/// closes it. Past [`MAX_WRITING`] writes waiting to be read, the one
/// that has taken nothing for longest is closed for it once that is over
/// [`STALLED`]; else `fd` is closed at once and that paste gets nothing.
pub fn write_out(fd: OwnedFd, bytes: Arc<[u8]>) {
    write_within(fd, bytes, STALLED);
}

fn write_within(fd: OwnedFd, bytes: Arc<[u8]>, stalled: Duration) {
    let Some(writing) = Writing::start(fd, bytes, stalled) else {
        tracing::debug!("a paste past {MAX_WRITING} being written gets nothing");
        return;
    };
    if let Err(error) = rustix::fs::fcntl_setfl(&writing.fd, OFlags::NONBLOCK) {
        tracing::warn!("cannot write what was copied as it is read: {error}");
        return;
    }
    let waited = match writing.fd.try_clone() {
        Ok(waited) => waited,
        Err(error) => {
            tracing::warn!("cannot write what was copied as it is read: {error}");
            return;
        }
    };
    let moved = Rc::clone(&writing.moved);
    let mut writing = writing;
    match meridian_loop::writable(waited, move || writing.more()) {
        Ok(source) => WRITING.with_borrow_mut(|places| {
            if let Some(place) = places
                .iter_mut()
                .find(|place| Rc::ptr_eq(&place.moved, &moved))
            {
                place.source = Some(source);
            }
        }),
        Err(error) => tracing::warn!("cannot write what was copied as it is read: {error}"),
    }
}

struct Writing {
    moved: Rc<Cell<Instant>>,
    fd: OwnedFd,
    bytes: Arc<[u8]>,
    written: usize,
}

impl Writing {
    /// A place for a paste, given up by the one stalled longest past
    /// `stalled` when they are all taken.
    fn start(fd: OwnedFd, bytes: Arc<[u8]>, stalled: Duration) -> Option<Self> {
        let now = Instant::now();
        let given_up = WRITING.with_borrow_mut(|places| {
            if places.len() < MAX_WRITING {
                return Some(None);
            }
            let longest = (0..places.len()).min_by_key(|&at| places[at].moved.get())?;
            (now.duration_since(places[longest].moved.get()) > stalled)
                .then(|| Some(places.swap_remove(longest)))
        })?;
        // Dropped outside the borrow: ending its writes drops their
        // `Writing`, which looks for its place.
        drop(given_up);
        let moved = Rc::new(Cell::new(now));
        WRITING.with_borrow_mut(|places| {
            places.push(Place {
                moved: Rc::clone(&moved),
                source: None,
            });
        });
        Some(Self {
            moved,
            fd,
            bytes,
            written: 0,
        })
    }

    fn more(&mut self) -> bool {
        while self.written < self.bytes.len() {
            let end = self.bytes.len().min(self.written + CHUNK);
            match rustix::io::write(&self.fd, &self.bytes[self.written..end]) {
                Ok(count) => {
                    self.written += count;
                    self.moved.set(Instant::now());
                }
                Err(Errno::AGAIN) => return true,
                Err(Errno::INTR) => {}
                Err(error) => {
                    tracing::warn!("cannot write what was copied: {error}");
                    break;
                }
            }
        }
        false
    }
}

impl Drop for Writing {
    fn drop(&mut self) {
        let place = WRITING.with_borrow_mut(|places| {
            let at = places
                .iter()
                .position(|place| Rc::ptr_eq(&place.moved, &self.moved))?;
            Some(places.swap_remove(at))
        });
        // A place still held means the loop is dropping these writes
        // itself, so they are not removed from it again.
        if let Some(source) = place.and_then(|place| place.source) {
            source.keep();
        }
    }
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
            if id.is_none() {
                heard.clipboard.own_text = None;
                heard.clipboard_files_lost |= heard.clipboard.own_files.take().is_some();
            }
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

impl Dispatch<WlDataSource, Copied> for Heard {
    fn event(
        heard: &mut Self,
        source: &WlDataSource,
        event: wl_data_source::Event,
        copied: &Copied,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_source::Event::Send { mime_type, fd } => {
                let bytes = match copied {
                    Copied::Text(text) => Arc::clone(text),
                    Copied::Files(files) if mime_type == COPIED_FILES => {
                        format_copied_files(files).into_bytes().into()
                    }
                    Copied::Files(files) if mime_type == FILES => {
                        format_uri_list(&files.uris).into_bytes().into()
                    }
                    Copied::Files(files) => files_as_text(&files.uris).into_bytes().into(),
                };
                write_out(fd, bytes);
            }
            wl_data_source::Event::Cancelled => {
                if heard.clipboard.source.as_ref() == Some(source) {
                    heard.clipboard.source = None;
                    heard.clipboard.own_text = None;
                    heard.clipboard_files_lost |= heard.clipboard.own_files.take().is_some();
                }
                source.destroy();
            }
            _ => {}
        }
    }
}

wayland_client::delegate_noop!(Heard: ignore ZwpPrimarySelectionDeviceManagerV1);

impl Dispatch<ZwpPrimarySelectionDeviceV1, ()> for Heard {
    fn event(
        heard: &mut Self,
        _: &ZwpPrimarySelectionDeviceV1,
        event: zwp_primary_selection_device_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwp_primary_selection_device_v1::Event::Selection { id } = event {
            if id.is_none() {
                heard.clipboard.primary_own_text = None;
            }
            if let Some(offer) = std::mem::replace(&mut heard.clipboard.primary_offer, id) {
                offer.destroy();
            }
        }
    }

    wayland_client::event_created_child!(Heard, ZwpPrimarySelectionDeviceV1, [
        zwp_primary_selection_device_v1::EVT_DATA_OFFER_OPCODE => (ZwpPrimarySelectionOfferV1, Mutex::default()),
    ]);
}

impl Dispatch<ZwpPrimarySelectionOfferV1, Mutex<Vec<String>>> for Heard {
    fn event(
        _: &mut Self,
        _: &ZwpPrimarySelectionOfferV1,
        event: zwp_primary_selection_offer_v1::Event,
        offered: &Mutex<Vec<String>>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwp_primary_selection_offer_v1::Event::Offer { mime_type } = event {
            offered
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(mime_type);
        }
    }
}

impl Dispatch<ZwpPrimarySelectionSourceV1, Arc<[u8]>> for Heard {
    fn event(
        heard: &mut Self,
        source: &ZwpPrimarySelectionSourceV1,
        event: zwp_primary_selection_source_v1::Event,
        text: &Arc<[u8]>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_primary_selection_source_v1::Event::Send { fd, .. } => {
                write_out(fd, Arc::clone(text));
            }
            zwp_primary_selection_source_v1::Event::Cancelled => {
                if heard.clipboard.primary_source.as_ref() == Some(source) {
                    heard.clipboard.primary_source = None;
                    heard.clipboard.primary_own_text = None;
                }
                source.destroy();
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copied_files_round_trip() {
        let files = ClipboardFiles {
            uris: vec![
                "file:///tmp/a.txt".to_owned(),
                "file:///tmp/b%20c".to_owned(),
            ],
            cut: true,
        };
        let encoded = format_copied_files(&files);
        assert_eq!(parse_copied_files(&encoded), Some(files));

        let list = format_uri_list(&["file:///tmp/a.txt".to_owned()]);
        assert_eq!(
            files_as_text(&[
                "file:///home/me/%D0%9A%D0%B0%D1%80%D1%82%D0%B8%D0%BD%D0%BA%D0%B8".to_owned(),
                "sftp://host/b%20c".to_owned(),
                "file:///tmp/%FF".to_owned(),
            ]),
            "/home/me/Картинки\nsftp://host/b%20c\nfile:///tmp/%FF"
        );
        assert_eq!(
            parse_uri_list(&list),
            Some(ClipboardFiles {
                uris: vec!["file:///tmp/a.txt".to_owned()],
                cut: false,
            })
        );
    }

    #[test]
    fn text_mime_selection_and_pipe_round_trip() {
        assert_eq!(
            first_text_type(&[
                "text/plain".to_owned(),
                "text/plain;charset=utf-8".to_owned()
            ]),
            Some("text/plain;charset=utf-8")
        );
        assert_eq!(
            first_text_type(&["UTF8_STRING".to_owned()]),
            Some("UTF8_STRING")
        );
        assert_eq!(first_text_type(&["image/png".to_owned()]), None);
        assert_eq!(decode_utf8(b"hello"), "hello");

        let mut looping = meridian_loop::Loop::new().expect("loop");
        let (read, write) = pipe_with(PipeFlags::CLOEXEC).expect("pipe");
        write_out(write, Arc::from(&b"primary-text"[..]));
        let mut buf = Vec::new();
        while buf.len() < b"primary-text".len() {
            looping
                .turn(Some(std::time::Duration::from_millis(50)))
                .expect("turn");
            let mut tmp = [0_u8; 64];
            match rustix::io::read(&read, &mut tmp) {
                Ok(0) => break,
                Ok(n) => buf.extend_from_slice(&tmp[..n]),
                Err(Errno::AGAIN | Errno::INTR) => {}
                Err(err) => panic!("read failed: {err}"),
            }
        }
        assert_eq!(decode_utf8(&buf), "primary-text");
    }

    #[test]
    fn pastes_never_read_hold_no_more_than_a_few_descriptors() {
        let mut looping = meridian_loop::Loop::new().expect("loop");
        let bytes: Arc<[u8]> = (0..1 << 20).map(|at: u32| at.to_le_bytes()[0]).collect();
        let readers: Vec<OwnedFd> = (0..100)
            .map(|_| {
                let (read, write) =
                    pipe_with(PipeFlags::CLOEXEC | PipeFlags::NONBLOCK).expect("pipe");
                write_out(write, Arc::clone(&bytes));
                read
            })
            .collect();
        looping
            .turn(Some(std::time::Duration::from_millis(10)))
            .expect("turn");
        let mut chunk = [0_u8; 64];
        let ended: Vec<bool> = readers
            .iter()
            .map(|read| matches!(rustix::io::read(read, &mut chunk), Ok(0)))
            .collect();
        assert!(ended[..MAX_WRITING].iter().all(|ended| !ended));
        assert!(ended[MAX_WRITING..].iter().all(|ended| *ended));

        let mut read = chunk.to_vec();
        let mut more = vec![0_u8; 1 << 16];
        loop {
            looping
                .turn(Some(std::time::Duration::from_millis(10)))
                .expect("turn");
            match rustix::io::read(&readers[0], &mut more) {
                Ok(0) => break,
                Ok(count) => read.extend_from_slice(&more[..count]),
                Err(Errno::AGAIN | Errno::INTR) => {}
                Err(error) => panic!("read failed: {error}"),
            }
        }
        assert_eq!(read, *bytes);

        // The one read through leaves room for another.
        let (again, write) = pipe_with(PipeFlags::CLOEXEC | PipeFlags::NONBLOCK).expect("pipe");
        write_out(write, Arc::clone(&bytes));
        looping
            .turn(Some(std::time::Duration::from_millis(10)))
            .expect("turn");
        assert!(rustix::io::read(&again, &mut chunk).is_ok_and(|count| count > 0));
    }

    fn turn_for(looping: &mut meridian_loop::Loop, long: Duration) {
        let until = Instant::now() + long;
        while Instant::now() < until {
            looping.turn(Some(Duration::from_millis(5))).expect("turn");
        }
    }

    fn drained(read: &OwnedFd, into: &mut Vec<u8>) -> bool {
        let mut more = vec![0_u8; 1 << 16];
        loop {
            match rustix::io::read(read, &mut more) {
                Ok(0) => return true,
                Ok(count) => into.extend_from_slice(&more[..count]),
                Err(Errno::AGAIN) => return false,
                Err(Errno::INTR) => {}
                Err(error) => panic!("read failed: {error}"),
            }
        }
    }

    /// A paste of `bytes` given up past `stalled`, and the end it is read
    /// from.
    fn pasted(bytes: &Arc<[u8]>, stalled: Duration) -> OwnedFd {
        let (read, write) = pipe_with(PipeFlags::CLOEXEC | PipeFlags::NONBLOCK).expect("pipe");
        write_within(write, Arc::clone(bytes), stalled);
        read
    }

    #[test]
    fn a_paste_stalled_too_long_gives_its_place_to_another() {
        let stalled = Duration::from_millis(200);
        let mut looping = meridian_loop::Loop::new().expect("loop");
        let bytes: Arc<[u8]> = vec![7; 1 << 20].into();
        let never_read: Vec<OwnedFd> = (0..MAX_WRITING).map(|_| pasted(&bytes, stalled)).collect();
        turn_for(&mut looping, Duration::from_millis(10));
        let refused = pasted(&bytes, stalled);
        assert!(drained(&refused, &mut Vec::new()), "a place given up early");

        turn_for(&mut looping, stalled + Duration::from_millis(50));
        let taken = pasted(&bytes, stalled);
        turn_for(&mut looping, Duration::from_millis(10));
        let mut read = Vec::new();
        assert!(!drained(&taken, &mut read) && !read.is_empty());
        let closed = never_read
            .iter()
            .filter(|read| drained(read, &mut Vec::new()))
            .count();
        assert_eq!(closed, 1);
    }

    #[test]
    fn a_paste_read_slowly_keeps_its_place() {
        let stalled = Duration::from_millis(200);
        let mut looping = meridian_loop::Loop::new().expect("loop");
        let bytes: Arc<[u8]> = (0..1 << 20).map(|at: u32| at.to_le_bytes()[0]).collect();
        let slow = pasted(&bytes, stalled);
        let mut others: Vec<OwnedFd> = (1..MAX_WRITING).map(|_| pasted(&bytes, stalled)).collect();
        let mut read = Vec::new();
        for _ in 0..100 {
            if drained(&slow, &mut read) {
                break;
            }
            // Each a while after the last, as the others stall.
            turn_for(&mut looping, Duration::from_millis(50));
            others.push(pasted(&bytes, stalled));
        }
        assert_eq!(read, *bytes);
    }

    #[test]
    fn append_bounded_caps_growth_and_rejects_limit_overflow() {
        let mut pasted = Zeroizing::new(Vec::new());
        assert!(append_bounded(&mut pasted, &[1; 60], 100));
        assert!(append_bounded(&mut pasted, &[2; 40], 100));
        assert_eq!(pasted.len(), 100);
        assert!(
            pasted.capacity() <= 100,
            "capacity must never grow past the configured byte limit"
        );
        assert!(!append_bounded(&mut pasted, &[3], 100));
        assert_eq!(pasted.len(), 100);
    }

    #[test]
    fn read_pipe_invokes_done_with_none_on_cap_drop_and_registration_error() {
        let mut looping = meridian_loop::Loop::new().expect("loop");

        // Exceeding max_bytes aborts with None.
        let (read, write) = pipe_with(PipeFlags::CLOEXEC).expect("pipe");
        let capped = Rc::new(RefCell::new(Vec::new()));
        let capped_done = Rc::clone(&capped);
        let _source = read_pipe(read, "test", 128, move |bytes| {
            capped_done.borrow_mut().push(bytes.map(<[u8]>::to_vec));
        })
        .expect("pipe registered");
        let _ = rustix::io::write(&write, &[b'x'; 200]);
        turn_for(&mut looping, Duration::from_millis(20));
        assert_eq!(*capped.borrow(), [None]);

        // Dropping an active Source before EOF invokes done(None) once.
        let (read, _write) = pipe_with(PipeFlags::CLOEXEC).expect("pipe");
        let dropped = Rc::new(RefCell::new(Vec::new()));
        let dropped_done = Rc::clone(&dropped);
        let source = read_pipe(read, "test", 128, move |bytes| {
            dropped_done.borrow_mut().push(bytes.map(<[u8]>::to_vec));
        })
        .expect("pipe registered");
        drop(source);
        assert_eq!(*dropped.borrow(), [None]);

        // Failing meridian_loop::readable (regular file rejected by epoll) invokes done(None).
        let regular: OwnedFd = tempfile::tempfile().expect("temp file").into();
        let failed = Rc::new(RefCell::new(Vec::new()));
        let failed_done = Rc::clone(&failed);
        let source = read_pipe(regular, "test", 128, move |bytes| {
            failed_done.borrow_mut().push(bytes.map(<[u8]>::to_vec));
        });
        assert!(source.is_none());
        assert_eq!(*failed.borrow(), [None]);
    }
}
