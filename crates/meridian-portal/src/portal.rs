//! The object xdg-desktop-portal looks for, and what every interface on it
//! shares.

use gio::{DBusConnection, DBusInterfaceInfo, DBusNodeInfo};
use glib::{Variant, VariantDict, prelude::*, variant::FromVariant};

use std::rc::Rc;

use crate::{
    access::Access,
    clipboard::Clipboard,
    global_shortcuts::GlobalShortcuts,
    input_capture::InputCapture,
    remotedesktop::RemoteDesktop,
    screencast::{Recorder, ScreenCast},
    screenshot::Screenshot,
    secret::Secret,
    session::Sessions,
    settings::Settings,
    sharing::Sharing,
    wayland::Wayland,
};

pub const BUS_NAME: &str = "org.freedesktop.impl.portal.desktop.meridian";
/// The frontend expects every interface a backend implements on this path.
pub const OBJECT_PATH: &str = "/org/freedesktop/portal/desktop";

/// What a call that asked the user answers with, as the Request interface
/// numbers it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Response {
    Success = 0,
    Cancelled = 1,
    Other = 2,
}

/// The answer of a call that returns `(ua{sv})`.
pub fn response(response: Response, results: &VariantDict) -> Variant {
    Variant::tuple_from_iter([(response as u32).to_variant(), results.end()])
}

/// The interface `name` described in `xml`, which is this program's own
/// and so always well formed.
pub fn interface(xml: &str, name: &str) -> DBusInterfaceInfo {
    DBusNodeInfo::for_xml(xml)
        .expect("the interface description parses")
        .lookup_interface(name)
        .expect("the description has the interface")
}

/// The arguments of a call to `method`, when they are what it takes.
pub fn arguments<T: FromVariant>(method: &str, parameters: &Variant) -> Result<T, glib::Error> {
    parameters.get().ok_or_else(|| {
        glib::Error::new(
            gio::DBusError::InvalidArgs,
            &format!("{method} does not take {}", parameters.type_()),
        )
    })
}

/// The object path a call starts with, which is the session it is about
/// for those that take one.
pub fn first_path(parameters: &Variant) -> String {
    parameters
        .try_child_value(0)
        .and_then(|path| path.get::<glib::variant::ObjectPath>())
        .map(|path| path.as_str().to_owned())
        .unwrap_or_default()
}

pub fn unknown_method(method: &str) -> glib::Error {
    glib::Error::new(
        gio::DBusError::UnknownMethod,
        &format!("no method {method}"),
    )
}

/// The interfaces of the backend, each registered on the bus for as long
/// as it is held.
pub struct Portal {
    _settings: Settings,
    _access: Access,
    _screenshot: Screenshot,
    _screen_cast: ScreenCast,
    _remote_desktop: RemoteDesktop,
    _clipboard: Clipboard,
    _global_shortcuts: GlobalShortcuts,
    _input_capture: InputCapture,
    _secret: Secret,
    _sharing: Sharing,
}

impl Portal {
    /// Puts the interfaces up; those that need the compositor refuse every
    /// call without `wayland`, and the screenshot without `display`.
    pub fn export(
        connection: &DBusConnection,
        wayland: Option<&Rc<Wayland>>,
        display: Option<&meridian_toolkit::Display>,
    ) -> Result<Self, glib::Error> {
        let sessions = Sessions::new(connection);
        let recorder = Recorder::new(Rc::clone(&sessions), wayland.cloned());
        Ok(Self {
            _settings: Settings::export(connection, wayland)?,
            _access: Access::export(connection)?,
            _screenshot: Screenshot::export(connection, display)?,
            _screen_cast: ScreenCast::export(connection, &recorder)?,
            _remote_desktop: RemoteDesktop::export(connection, &recorder)?,
            _clipboard: Clipboard::export(connection, &sessions)?,
            _global_shortcuts: GlobalShortcuts::export(connection, wayland)?,
            _input_capture: InputCapture::export(connection, wayland)?,
            _secret: Secret::export(connection)?,
            _sharing: Sharing::export(connection, &sessions)?,
        })
    }
}

/// An object registered on a connection until dropped.
pub struct Registration {
    connection: DBusConnection,
    id: Option<gio::RegistrationId>,
}

impl Registration {
    pub fn new(connection: &DBusConnection, id: gio::RegistrationId) -> Self {
        Self {
            connection: connection.clone(),
            id: Some(id),
        }
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        if let Some(id) = self.id.take() {
            let _ = self.connection.unregister_object(id);
        }
    }
}
