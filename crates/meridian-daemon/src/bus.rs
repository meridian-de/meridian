//! What the daemon's objects share on the bus.

use std::fmt::Display;

use gio::{DBusConnection, DBusInterfaceInfo, DBusNodeInfo, IOErrorEnum};
use glib::{Variant, prelude::*};

/// The interface named `name` in `introspection`.
pub fn interface(introspection: &str, name: &str) -> Result<DBusInterfaceInfo, glib::Error> {
    DBusNodeInfo::for_xml(introspection)?
        .lookup_interface(name)
        .ok_or_else(|| glib::Error::new(IOErrorEnum::NotFound, &format!("no {name} in its XML")))
}

pub fn invalid_call(method: &str, parameters: &Variant) -> glib::Error {
    glib::Error::new(
        gio::DBusError::InvalidArgs,
        &format!("{method} does not take {}", parameters.type_()),
    )
}

pub fn failed(error: impl Display) -> glib::Error {
    glib::Error::new(IOErrorEnum::Failed, &error.to_string())
}

/// Emits `PropertiesChanged` for `changed`, an `a{sv}` of what changed.
pub fn announce(connection: &DBusConnection, path: &str, interface: &str, changed: Variant) {
    let parameters = Variant::tuple_from_iter([
        interface.to_variant(),
        changed,
        Vec::<String>::new().to_variant(),
    ]);
    if let Err(error) = connection.emit_signal(
        None,
        path,
        "org.freedesktop.DBus.Properties",
        "PropertiesChanged",
        Some(&parameters),
    ) {
        glib::g_warning!(crate::LOG_DOMAIN, "could not announce {interface}: {error}");
    }
}
