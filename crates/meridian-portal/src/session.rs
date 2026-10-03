//! org.freedesktop.impl.portal.Session: the screen casts and remote
//! desktops that outlive the call that started them, each at a path the
//! frontend chose.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::{Rc, Weak},
};

use gio::DBusConnection;
use glib::prelude::*;

use crate::{
    clipboard::SharedClipboard,
    portal::{self, Registration},
    remote_input::RemoteInput,
    sharing,
    stream::Stream,
};

const NAME: &str = "org.freedesktop.impl.portal.Session";
const INTERFACE: &str = r#"<node>
  <interface name="org.freedesktop.impl.portal.Session">
    <method name="Close"/>
    <signal name="Closed"/>
    <property name="version" type="u" access="read"/>
  </interface>
</node>"#;

pub const SOURCE_MONITOR: u32 = 1;
pub const SOURCE_WINDOW: u32 = 2;
pub const CURSOR_HIDDEN: u32 = 1;
pub const CURSOR_EMBEDDED: u32 = 2;
pub const CURSOR_METADATA: u32 = 4;
pub const DEVICE_KEYBOARD: u32 = 1;
pub const DEVICE_POINTER: u32 = 2;
pub const DEVICE_TOUCHSCREEN: u32 = 4;
pub const DEVICES_ALL: u32 = DEVICE_KEYBOARD | DEVICE_POINTER | DEVICE_TOUCHSCREEN;
pub const PERSIST_NONE: u32 = 0;
pub const PERSIST_UNTIL_REVOKED: u32 = 2;

/// Something that can be recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub kind: u32,
    /// A connector for a monitor, an identifier for a window.
    pub key: String,
    pub title: String,
    /// A monitor's connector, or the app a window belongs to.
    pub subtitle: String,
    /// Where a monitor sits in the layout: x, y, width and height.
    pub area: Option<(i32, i32, i32, i32)>,
}

/// A source being recorded for the session.
pub struct Shared {
    pub target: Target,
    pub stream: Stream,
    /// Pairs the stream with its region of a remote desktop session's
    /// input.
    pub mapping_id: String,
}

/// What the app asked of the session before starting it.
pub struct Selection {
    pub types: u32,
    pub multiple: bool,
    pub cursor_mode: u32,
    pub sources_selected: bool,
    pub devices: u32,
    pub clipboard_requested: bool,
    /// How long the app asked to keep the choice for, and what it was, if
    /// it has been made before.
    pub persist_mode: u32,
    pub restore: Vec<Target>,
    /// The devices of an earlier remote desktop choice, and whether it
    /// gave the clipboard.
    pub restore_devices: Option<u32>,
    pub restore_clipboard: bool,
}

impl Default for Selection {
    fn default() -> Self {
        Self {
            types: SOURCE_MONITOR,
            multiple: false,
            cursor_mode: CURSOR_HIDDEN,
            sources_selected: false,
            devices: DEVICES_ALL,
            clipboard_requested: false,
            persist_mode: PERSIST_NONE,
            restore: Vec::new(),
            restore_devices: None,
            restore_clipboard: false,
        }
    }
}

pub struct Started {
    pub shared: Vec<Shared>,
    /// What a remote desktop session was granted besides.
    pub input: Option<RemoteInput>,
    pub devices: u32,
    pub clipboard: Option<SharedClipboard>,
    /// The app took connections to emulate input with, and so sends no
    /// more through the portal.
    pub eis: bool,
    watch: Option<glib::JoinHandle<()>>,
}

impl Started {
    pub fn new(shared: Vec<Shared>) -> Self {
        Self {
            shared,
            input: None,
            devices: 0,
            clipboard: None,
            eis: false,
            watch: None,
        }
    }

    /// The mapping of the stream on node `node`.
    pub fn mapping(&self, node: u32) -> String {
        self.shared
            .iter()
            .find(|shared| shared.stream.node() == Some(node))
            .map(|shared| shared.mapping_id.clone())
            .unwrap_or_default()
    }
}

pub struct Session {
    pub path: String,
    /// Controls input as well, and only casts if sources were selected.
    pub remote: bool,
    pub selection: RefCell<Selection>,
    /// A Start is being answered.
    pub starting: std::cell::Cell<bool>,
    pub started: RefCell<Option<Started>>,
    _registration: Registration,
}

impl Session {
    /// Waiting for what to record or control, neither started nor
    /// starting.
    pub fn waiting(&self) -> bool {
        !self.starting.get() && self.started.borrow().is_none()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(watch) = self
            .started
            .get_mut()
            .as_mut()
            .and_then(|started| started.watch.take())
        {
            watch.abort();
        }
    }
}

/// Puts a session up at `path`, the path the frontend chose for it, with
/// `closed` run once the frontend closes it.
pub fn export(
    connection: &DBusConnection,
    path: &str,
    closed: impl Fn(&str) + 'static,
) -> Result<Registration, glib::Error> {
    let id = connection
        .register_object(path, &portal::interface(INTERFACE, NAME))
        .method_call(move |_, _, path, _, method, _, invocation| {
            if method != "Close" {
                invocation.return_gerror(portal::unknown_method(method));
                return;
            }
            invocation.return_value(None);
            closed(path);
        })
        .property(|_, _, _, _, _| 1u32.to_variant())
        .build()?;
    Ok(Registration::new(connection, id))
}

/// Every session there is, by path.
pub struct Sessions {
    connection: DBusConnection,
    held: RefCell<HashMap<String, Rc<Session>>>,
    controlled: Cell<bool>,
    weak: Weak<Sessions>,
}

impl Sessions {
    pub fn new(connection: &DBusConnection) -> Rc<Self> {
        Rc::new_cyclic(|weak| Self {
            connection: connection.clone(),
            held: RefCell::default(),
            controlled: Cell::new(false),
            weak: weak.clone(),
        })
    }

    pub fn find(&self, path: &str) -> Option<Rc<Session>> {
        self.held.borrow().get(path).cloned()
    }

    /// A remote desktop session waiting to start, which may then be given
    /// the clipboard.
    pub fn waiting_remote(&self, path: &str, what: &str) -> Result<Rc<Session>, glib::Error> {
        self.find(path)
            .filter(|session| session.remote && session.waiting())
            .ok_or_else(|| {
                glib::Error::new(
                    gio::DBusError::AccessDenied,
                    &format!("no remote desktop session at {path} waiting {what}"),
                )
            })
    }

    pub fn request_clipboard(&self, path: &str) -> Result<(), glib::Error> {
        let session = self.waiting_remote(path, "to start")?;
        session.selection.borrow_mut().clipboard_requested = true;
        Ok(())
    }

    /// Puts a session up at `path`.
    pub fn create(&self, path: &str, remote: bool) -> Result<(), glib::Error> {
        if self.held.borrow().contains_key(path) {
            return Err(glib::Error::new(
                gio::DBusError::InvalidArgs,
                &format!("there is already a session at {path}"),
            ));
        }
        let weak = self.weak.clone();
        let registration = export(&self.connection, path, move |path| {
            if let Some(sessions) = weak.upgrade() {
                sessions.close(path, false);
            }
        })?;
        self.held.borrow_mut().insert(
            path.to_owned(),
            Rc::new(Session {
                path: path.to_owned(),
                remote,
                selection: RefCell::default(),
                starting: std::cell::Cell::new(false),
                started: RefCell::default(),
                _registration: registration,
            }),
        );
        Ok(())
    }

    /// Ends the session; pass `announce = true` when initiated by this
    /// backend so the frontend is notified.
    pub fn close(&self, path: &str, announce: bool) {
        let Some(session) = self.held.borrow_mut().remove(path) else {
            return;
        };
        if announce
            && let Err(error) = self
                .connection
                .emit_signal(None, path, NAME, "Closed", None)
        {
            tracing::warn!("cannot say {path} is closed: {error}");
        }
        drop(session);
        self.tell_control();
    }

    /// Ends every started session, as the user asked from the panel.
    pub fn close_all(&self) {
        let paths: Vec<String> = self
            .held
            .borrow()
            .values()
            .filter(|session| session.started.borrow().is_some())
            .map(|session| session.path.clone())
            .collect();
        for path in paths {
            self.close(&path, true);
        }
    }

    /// Whether an app controls input through a started session.
    pub fn controlled(&self) -> bool {
        self.held.borrow().values().any(|session| {
            session
                .started
                .borrow()
                .as_ref()
                .is_some_and(|started| started.input.is_some())
        })
    }

    fn tell_control(&self) {
        let controlled = self.controlled();
        if self.controlled.replace(controlled) != controlled {
            sharing::announce(&self.connection, controlled);
        }
    }

    /// Keeps what the session was started with, and closes it once any of
    /// its streams ends.
    pub fn start(&self, session: &Session, mut started: Started) {
        let ends: Vec<_> = started
            .shared
            .iter()
            .map(|shared| Box::pin(shared.stream.ended_signal()))
            .collect();
        if !ends.is_empty() {
            let (weak, path) = (self.weak.clone(), session.path.clone());
            started.watch = Some(glib::spawn_future_local(async move {
                futures_util::future::select_all(ends).await;
                if let Some(sessions) = weak.upgrade() {
                    sessions.close(&path, true);
                }
            }));
        }
        session.started.replace(Some(started));
        self.tell_control();
    }
}
