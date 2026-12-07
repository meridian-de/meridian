//! org.freedesktop.impl.portal.Clipboard, for remote desktop sessions:
//! asked for before the session starts, granted with it. A session the user
//! let have it is told of every new selection, can read it, and can offer
//! one of its own, whose data it is asked for through the portal.

use std::{
    cell::RefCell,
    collections::HashMap,
    os::fd::{AsFd, OwnedFd},
    rc::{Rc, Weak},
    time::Duration,
};

use futures_util::StreamExt;
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1::{self, ExtDataControlDeviceV1},
    ext_data_control_offer_v1::ExtDataControlOfferV1,
    ext_data_control_source_v1::{self, ExtDataControlSourceV1},
};
use zbus::zvariant::{self, OwnedObjectPath, Value};

use crate::{
    options,
    portal::{self, Bus, Call, OBJECT_PATH, Properties, Refusal, Registration, Return},
    session::Sessions,
    wayland::{Sink, Wayland},
};

const NAME: &str = "org.freedesktop.impl.portal.Clipboard";
const INTERFACE: &str = r#"<node>
  <interface name="org.freedesktop.impl.portal.Clipboard">
    <method name="RequestClipboard">
      <arg type="o" name="session_handle" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
    </method>
    <method name="SetSelection">
      <arg type="o" name="session_handle" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
    </method>
    <method name="SelectionWrite">
      <arg type="o" name="session_handle" direction="in"/>
      <arg type="u" name="serial" direction="in"/>
      <arg type="h" name="fd" direction="out"/>
    </method>
    <method name="SelectionWriteDone">
      <arg type="o" name="session_handle" direction="in"/>
      <arg type="u" name="serial" direction="in"/>
      <arg type="b" name="success" direction="in"/>
    </method>
    <method name="SelectionRead">
      <arg type="o" name="session_handle" direction="in"/>
      <arg type="s" name="mime_type" direction="in"/>
      <arg type="h" name="fd" direction="out"/>
    </method>
    <signal name="SelectionOwnerChanged">
      <arg type="o" name="session_handle"/>
      <arg type="a{sv}" name="options"/>
    </signal>
    <signal name="SelectionTransfer">
      <arg type="o" name="session_handle"/>
      <arg type="s" name="mime_type"/>
      <arg type="u" name="serial"/>
    </signal>
    <property name="version" type="u" access="read"/>
  </interface>
</node>"#;
const VERSION: u32 = 1;
// Bounds pending clipboard write pipes per session so an unresponsive remote
// client cannot exhaust portal file descriptors.
const MAX_TRANSFERS: usize = 32;
// Bounds MIME types offered per SetSelection call so a client cannot flood
// the Wayland data source with arbitrary offers.
const MAX_MIME_TYPES: usize = 64;
// Closes unanswered clipboard transfer pipes so local pasting applications
// receive EOF instead of blocking indefinitely.
const TRANSFER_TIMEOUT: Duration = Duration::from_secs(5);

pub struct Clipboard {
    _registration: Registration,
}

impl Clipboard {
    pub fn export(bus: &Bus, sessions: &Rc<Sessions>) -> Result<Self, Refusal> {
        let sessions = Rc::clone(sessions);
        let registration = bus.register(
            OBJECT_PATH,
            (NAME, INTERFACE),
            portal::version(VERSION),
            move |call| {
                let answer = answer(&sessions, &call);
                call.reply(answer);
            },
        )?;
        Ok(Self {
            _registration: registration,
        })
    }
}

fn answer(sessions: &Sessions, call: &Call) -> Result<Return, Refusal> {
    let (method, path) = (call.member(), call.first_path());
    if method == "RequestClipboard" {
        return sessions.request_clipboard(&path).map(|()| Return::empty());
    }
    let session = sessions.find(&path).ok_or_else(|| no_clipboard(&path))?;
    let started = session.started.borrow();
    let clipboard = started
        .as_ref()
        .and_then(|started| started.clipboard.as_ref())
        .ok_or_else(|| no_clipboard(&path))?;
    match method.as_str() {
        "SetSelection" => call
            .args::<(OwnedObjectPath, Properties)>()
            .map(|(_, options)| {
                clipboard.set_selection(
                    &options::option::<Vec<String>>(&options, "mime_types").unwrap_or_default(),
                );
                Return::empty()
            }),
        "SelectionWrite" => call
            .args::<(OwnedObjectPath, u32)>()
            .and_then(|(_, serial)| {
                clipboard
                    .take_transfer(serial)
                    .map(fd_answer)
                    .ok_or_else(|| {
                        portal::invalid(format!(
                            "nothing is waiting for data under serial {serial}"
                        ))
                    })
            }),
        "SelectionWriteDone" => {
            call.args::<(OwnedObjectPath, u32, bool)>()
                .map(|(_, serial, _)| {
                    clipboard.transfer_done(serial);
                    Return::empty()
                })
        }
        "SelectionRead" => call
            .args::<(OwnedObjectPath, String)>()
            .and_then(|(_, mime_type)| {
                clipboard.read(&mime_type).map(fd_answer).ok_or_else(|| {
                    portal::invalid(format!("the clipboard holds nothing as {mime_type}"))
                })
            }),
        method => Err(portal::unknown_method(method)),
    }
}

/// An answer of `fd`, which goes along beside the message.
pub fn fd_answer(fd: OwnedFd) -> Return {
    Return::with((zvariant::OwnedFd::from(fd),))
}

fn no_clipboard(path: &str) -> Refusal {
    portal::denied(format!("the session at {path} has no clipboard"))
}

enum Event {
    Device(ext_data_control_device_v1::Event),
    Source(u64, ext_data_control_source_v1::Event),
    ExpireTransfer(u32),
    Settled,
}

struct PendingTransfer {
    fd: OwnedFd,
    _timeout: meridian_loop::Source,
}

struct Inner {
    wayland: Rc<Wayland>,
    bus: Bus,
    session: String,
    hand_on: futures_channel::mpsc::UnboundedSender<Event>,
    device: Option<ExtDataControlDeviceV1>,
    selection: Option<(ExtDataControlOfferV1, Vec<String>)>,
    source: Option<(u64, ExtDataControlSourceV1)>,
    generation: u64,
    settling: usize,
    transfers: HashMap<u32, PendingTransfer>,
    next_serial: u32,
}

/// The clipboard as a session sees it.
pub struct SharedClipboard {
    inner: Rc<RefCell<Inner>>,
    task: Option<meridian_loop::Task>,
}

impl SharedClipboard {
    pub fn new(wayland: &Rc<Wayland>, bus: &Bus, session: &str) -> Option<Self> {
        let (manager, seat) = (
            wayland.globals.data_control.as_ref()?,
            wayland.globals.seat.as_ref()?,
        );
        let (events, mut heard) = futures_channel::mpsc::unbounded();
        let device_events = events.clone();
        let device = manager.get_data_device(
            seat,
            &wayland.handle(),
            Sink::new(move |event| {
                let _ = device_events.unbounded_send(Event::Device(event));
            }),
        );
        wayland.flush();
        let inner = Rc::new(RefCell::new(Inner {
            wayland: Rc::clone(wayland),
            bus: bus.clone(),
            session: session.to_owned(),
            hand_on: events,
            device: Some(device),
            selection: None,
            source: None,
            generation: 0,
            settling: 0,
            transfers: HashMap::new(),
            next_serial: 1,
        }));
        let hearing: Weak<RefCell<Inner>> = Rc::downgrade(&inner);
        let task = meridian_loop::Task::start(async move {
            while let Some(heard) = heard.next().await {
                let Some(inner) = hearing.upgrade() else {
                    return;
                };
                inner.borrow_mut().heard(heard);
            }
        });
        Some(Self {
            inner,
            task: Some(task),
        })
    }

    /// Offers a selection of the session's in `mime_types`; none clears it.
    pub fn set_selection(&self, mime_types: &[String]) {
        self.inner.borrow_mut().set_selection(mime_types);
    }

    /// The end the app writes the data asked for under `serial` into,
    /// handed over once.
    pub fn take_transfer(&self, serial: u32) -> Option<OwnedFd> {
        self.inner
            .borrow_mut()
            .transfers
            .remove(&serial)
            .map(|pending| pending.fd)
    }

    /// The app has the write end from `take_transfer`, and closing it is
    /// what ends the transfer; only one it never took is left to close.
    pub fn transfer_done(&self, serial: u32) {
        self.take_transfer(serial);
    }

    /// The end the app reads the selection from, if it has `mime_type`.
    pub fn read(&self, mime_type: &str) -> Option<OwnedFd> {
        let inner = self.inner.borrow();
        let (offer, types) = inner.selection.as_ref()?;
        if !types.iter().any(|offered| offered == mime_type) {
            return None;
        }
        let (read, write) = rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC)
            .inspect_err(|error| {
                tracing::warn!("cannot make a pipe for the clipboard: {error}");
            })
            .ok()?;
        offer.receive(mime_type.to_owned(), write.as_fd());
        inner.wayland.flush();
        Some(read)
    }
}

impl Drop for SharedClipboard {
    fn drop(&mut self) {
        self.task.take();
        let mut inner = self.inner.borrow_mut();
        inner.transfers.clear();
        if let Some((offer, _)) = inner.selection.take() {
            offer.destroy();
        }
        // The session's selection goes with it.
        if let Some((_, source)) = inner.source.take() {
            source.destroy();
        }
        if let Some(device) = inner.device.take() {
            device.destroy();
        }
        inner.wayland.flush();
    }
}

impl Inner {
    fn heard(&mut self, heard: Event) {
        use ext_data_control_device_v1::Event as Device;
        use ext_data_control_source_v1::Event as Source;
        match heard {
            Event::Device(Device::Selection { id }) => self.selection_changed(id),
            // Only the clipboard is shared.
            Event::Device(Device::PrimarySelection { id: Some(offer) }) => {
                if self
                    .selection
                    .as_ref()
                    .is_none_or(|(selection, _)| *selection != offer)
                {
                    self.wayland.offer_types(&offer);
                    offer.destroy();
                }
            }
            Event::Device(Device::Finished) => {
                self.transfers.clear();
                if let Some(device) = self.device.take() {
                    device.destroy();
                }
            }
            Event::Source(generation, Source::Send { mime_type, fd }) => {
                if self
                    .source
                    .as_ref()
                    .is_some_and(|(current, _)| *current == generation)
                    && self.transfers.len() < MAX_TRANSFERS
                {
                    let serial = self.next_serial;
                    self.next_serial = self.next_serial.wrapping_add(1).max(1);
                    let expire = self.hand_on.clone();
                    let timeout = meridian_loop::after(TRANSFER_TIMEOUT, move || {
                        let _ = expire.unbounded_send(Event::ExpireTransfer(serial));
                    });
                    self.transfers.insert(
                        serial,
                        PendingTransfer {
                            fd,
                            _timeout: timeout,
                        },
                    );
                    self.bus.emit(
                        OBJECT_PATH,
                        NAME,
                        "SelectionTransfer",
                        &(self.path(), mime_type, serial),
                    );
                }
            }
            Event::Source(generation, Source::Cancelled) => {
                if self
                    .source
                    .as_ref()
                    .is_some_and(|(current, _)| *current == generation)
                    && let Some((_, source)) = self.source.take()
                {
                    self.transfers.clear();
                    source.destroy();
                    self.wayland.flush();
                }
            }
            Event::ExpireTransfer(serial) => {
                self.transfers.remove(&serial);
            }
            Event::Settled => {
                self.settling -= 1;
                if self.settling == 0 {
                    self.announce();
                }
            }
            _ => {}
        }
    }

    fn selection_changed(&mut self, offer: Option<ExtDataControlOfferV1>) {
        if let Some((held, _)) = self.selection.take()
            && Some(&held) != offer.as_ref()
        {
            held.destroy();
        }
        self.selection = offer.map(|offer| {
            let types = self.wayland.offer_types(&offer);
            (offer, types)
        });
        if self.settling == 0 {
            self.announce();
        }
    }

    fn announce(&self) {
        let types: Vec<String> = self
            .selection
            .as_ref()
            .map(|(_, types)| types.clone())
            .unwrap_or_default();
        // Once settled, a source of the session's that is still alive is
        // what the selection is: replacing it cancels it before the new
        // selection comes.
        let options = HashMap::from([
            ("mime_types", Value::from(types)),
            ("session_is_owner", Value::from(self.source.is_some())),
        ]);
        self.bus.emit(
            OBJECT_PATH,
            NAME,
            "SelectionOwnerChanged",
            &(self.path(), options),
        );
    }

    fn set_selection(&mut self, mime_types: &[String]) {
        let Some(device) = self.device.clone() else {
            return;
        };
        let Some(manager) = self.wayland.globals.data_control.clone() else {
            return;
        };
        self.transfers.clear();
        if let Some((_, source)) = self.source.take() {
            source.destroy();
        }
        if mime_types.is_empty() {
            device.set_selection(None);
            self.wayland.flush();
            return;
        }
        self.generation += 1;
        let (generation, events) = (self.generation, self.hand_on.clone());
        let source = manager.create_data_source(
            &self.wayland.handle(),
            Sink::new(move |event| {
                let _ = events.unbounded_send(Event::Source(generation, event));
            }),
        );
        for mime_type in mime_types.iter().take(MAX_MIME_TYPES) {
            source.offer(mime_type.clone());
        }
        device.set_selection(Some(&source));
        self.source = Some((generation, source));
        self.settling += 1;
        let settled = self.hand_on.clone();
        self.wayland.sync(Sink::new(move |_| {
            let _ = settled.unbounded_send(Event::Settled);
        }));
    }

    fn path(&self) -> OwnedObjectPath {
        OwnedObjectPath::try_from(self.session.clone()).expect("a session is at an object path")
    }
}
