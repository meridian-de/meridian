//! org.freedesktop.impl.portal.Clipboard, for remote desktop sessions:
//! asked for before the session starts, granted with it. A session the user
//! let have it is told of every new selection, can read it, and can offer
//! one of its own, whose data it is asked for through the portal.

use std::{
    cell::RefCell,
    collections::HashMap,
    os::fd::{AsFd, OwnedFd},
    rc::{Rc, Weak},
};

use futures_util::StreamExt;
use gio::{DBusConnection, DBusMethodInvocation, UnixFDList};
use glib::{Variant, VariantDict, prelude::*, variant::ObjectPath};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1::{self, ExtDataControlDeviceV1},
    ext_data_control_offer_v1::ExtDataControlOfferV1,
    ext_data_control_source_v1::{self, ExtDataControlSourceV1},
};

use crate::{
    LOG_DOMAIN, options,
    portal::{self, OBJECT_PATH, Registration},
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

pub struct Clipboard {
    _registration: Registration,
}

impl Clipboard {
    pub fn export(
        connection: &DBusConnection,
        sessions: &Rc<Sessions>,
    ) -> Result<Self, glib::Error> {
        let sessions = Rc::clone(sessions);
        let id = connection
            .register_object(OBJECT_PATH, &portal::interface(INTERFACE, NAME))
            .method_call(move |_, _, _, _, method, parameters, invocation| {
                answer(&sessions, method, &parameters, invocation);
            })
            .property(|_, _, _, _, _| VERSION.to_variant())
            .build()?;
        Ok(Self {
            _registration: Registration::new(connection, id),
        })
    }
}

fn answer(
    sessions: &Sessions,
    method: &str,
    parameters: &Variant,
    invocation: DBusMethodInvocation,
) {
    let path = portal::first_path(parameters);
    if method == "RequestClipboard" {
        match sessions.request_clipboard(&path) {
            Ok(()) => invocation.return_value(None),
            Err(error) => invocation.return_gerror(error),
        }
        return;
    }
    let Some(session) = sessions.find(&path) else {
        invocation.return_gerror(no_clipboard(&path));
        return;
    };
    let started = session.started.borrow();
    let Some(clipboard) = started
        .as_ref()
        .and_then(|started| started.clipboard.as_ref())
    else {
        invocation.return_gerror(no_clipboard(&path));
        return;
    };
    let result = match method {
        "SetSelection" => portal::arguments::<(ObjectPath, VariantDict)>(method, parameters).map(
            |(_, options)| {
                clipboard.set_selection(
                    &options::option::<Vec<String>>(&options, "mime_types").unwrap_or_default(),
                );
                None
            },
        ),
        "SelectionWrite" => {
            portal::arguments::<(ObjectPath, u32)>(method, parameters).and_then(|(_, serial)| {
                clipboard.take_transfer(serial).map(Some).ok_or_else(|| {
                    glib::Error::new(
                        gio::DBusError::InvalidArgs,
                        &format!("nothing is waiting for data under serial {serial}"),
                    )
                })
            })
        }
        "SelectionWriteDone" => portal::arguments::<(ObjectPath, u32, bool)>(method, parameters)
            .map(|(_, serial, _)| {
                clipboard.transfer_done(serial);
                None
            }),
        "SelectionRead" => portal::arguments::<(ObjectPath, String)>(method, parameters).and_then(
            |(_, mime_type)| {
                clipboard.read(&mime_type).map(Some).ok_or_else(|| {
                    glib::Error::new(
                        gio::DBusError::InvalidArgs,
                        &format!("the clipboard holds nothing as {mime_type}"),
                    )
                })
            },
        ),
        _ => Err(portal::unknown_method(method)),
    };
    match result {
        Ok(None) => invocation.return_value(None),
        Ok(Some(fd)) => return_fd(invocation, fd),
        Err(error) => invocation.return_gerror(error),
    }
}

/// Answers with `fd`, which goes along beside the message.
pub fn return_fd(invocation: DBusMethodInvocation, fd: OwnedFd) {
    let fds = UnixFDList::from_array([fd]);
    invocation.return_value_with_unix_fd_list(
        Some(&(glib::variant::Handle(0),).to_variant()),
        Some(&fds),
    );
}

fn no_clipboard(path: &str) -> glib::Error {
    glib::Error::new(
        gio::DBusError::AccessDenied,
        &format!("the session at {path} has no clipboard"),
    )
}

enum Heard {
    Device(ext_data_control_device_v1::Event),
    Source(u64, ext_data_control_source_v1::Event),
    Settled,
}

struct Inner {
    wayland: Rc<Wayland>,
    connection: DBusConnection,
    session: String,
    hand_on: futures_channel::mpsc::UnboundedSender<Heard>,
    device: Option<ExtDataControlDeviceV1>,
    selection: Option<(ExtDataControlOfferV1, Vec<String>)>,
    source: Option<(u64, ExtDataControlSourceV1)>,
    generation: u64,
    settling: usize,
    transfers: HashMap<u32, OwnedFd>,
    next_serial: u32,
}

/// The clipboard as a session sees it.
pub struct SharedClipboard {
    inner: Rc<RefCell<Inner>>,
    task: Option<glib::JoinHandle<()>>,
}

impl SharedClipboard {
    pub fn new(wayland: &Rc<Wayland>, connection: &DBusConnection, session: &str) -> Option<Self> {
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
                let _ = device_events.unbounded_send(Heard::Device(event));
            }),
        );
        wayland.flush();
        let inner = Rc::new(RefCell::new(Inner {
            wayland: Rc::clone(wayland),
            connection: connection.clone(),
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
        let task = glib::spawn_future_local(async move {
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
        self.inner.borrow_mut().transfers.remove(&serial)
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
                glib::g_warning!(LOG_DOMAIN, "cannot make a pipe for the clipboard: {error}");
            })
            .ok()?;
        offer.receive(mime_type.to_owned(), write.as_fd());
        inner.wayland.flush();
        Some(read)
    }
}

impl Drop for SharedClipboard {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
        let mut inner = self.inner.borrow_mut();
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
    fn heard(&mut self, heard: Heard) {
        use ext_data_control_device_v1::Event as Device;
        use ext_data_control_source_v1::Event as Source;
        match heard {
            Heard::Device(Device::Selection { id }) => self.selection_changed(id),
            // Only the clipboard is shared.
            Heard::Device(Device::PrimarySelection { id: Some(offer) }) => {
                if self
                    .selection
                    .as_ref()
                    .is_none_or(|(selection, _)| *selection != offer)
                {
                    self.wayland.offer_types(&offer);
                    offer.destroy();
                }
            }
            Heard::Device(Device::Finished) => {
                if let Some(device) = self.device.take() {
                    device.destroy();
                }
            }
            Heard::Source(generation, Source::Send { mime_type, fd }) => {
                if self
                    .source
                    .as_ref()
                    .is_some_and(|(current, _)| *current == generation)
                {
                    let serial = self.next_serial;
                    self.next_serial = self.next_serial.wrapping_add(1).max(1);
                    self.transfers.insert(serial, fd);
                    self.emit(
                        "SelectionTransfer",
                        &(self.path(), mime_type, serial).to_variant(),
                    );
                }
            }
            Heard::Source(generation, Source::Cancelled) => {
                if self
                    .source
                    .as_ref()
                    .is_some_and(|(current, _)| *current == generation)
                    && let Some((_, source)) = self.source.take()
                {
                    source.destroy();
                    self.wayland.flush();
                }
            }
            Heard::Settled => {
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
        let options = VariantDict::new(None);
        options.insert_value("mime_types", &types.to_variant());
        // Once settled, a source of the session's that is still alive is
        // what the selection is: replacing it cancels it before the new
        // selection comes.
        options.insert_value("session_is_owner", &self.source.is_some().to_variant());
        self.emit(
            "SelectionOwnerChanged",
            &Variant::tuple_from_iter([self.path().to_variant(), options.end()]),
        );
    }

    fn set_selection(&mut self, mime_types: &[String]) {
        let Some(device) = self.device.clone() else {
            return;
        };
        let Some(manager) = self.wayland.globals.data_control.clone() else {
            return;
        };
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
                let _ = events.unbounded_send(Heard::Source(generation, event));
            }),
        );
        for mime_type in mime_types {
            source.offer(mime_type.clone());
        }
        device.set_selection(Some(&source));
        self.source = Some((generation, source));
        self.settling += 1;
        let settled = self.hand_on.clone();
        self.wayland.sync(Sink::new(move |_| {
            let _ = settled.unbounded_send(Heard::Settled);
        }));
    }

    fn path(&self) -> ObjectPath {
        ObjectPath::try_from(self.session.clone()).expect("a session is at an object path")
    }

    fn emit(&self, signal: &str, parameters: &Variant) {
        if let Err(error) =
            self.connection
                .emit_signal(None, OBJECT_PATH, NAME, signal, Some(parameters))
        {
            glib::g_warning!(
                LOG_DOMAIN,
                "cannot say what became of the clipboard: {error}"
            );
        }
    }
}
