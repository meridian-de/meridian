//! org.meridian.Sharing: whether an app controls input through a remote
//! desktop session, for the panel, which can also end every session from
//! here.

use std::rc::Rc;

use gio::DBusConnection;
use glib::{Variant, prelude::*};

use crate::{
    portal::{self, Registration},
    session::Sessions,
};

pub const PATH: &str = "/org/meridian/Sharing";
const NAME: &str = "org.meridian.Sharing";
const INTERFACE: &str = r#"<node>
  <interface name="org.meridian.Sharing">
    <method name="Stop"/>
    <property name="Controlled" type="b" access="read"/>
  </interface>
</node>"#;

pub struct Sharing {
    _registration: Registration,
}

impl Sharing {
    pub fn export(
        connection: &DBusConnection,
        sessions: &Rc<Sessions>,
    ) -> Result<Self, glib::Error> {
        let (stopping, reading) = (Rc::downgrade(sessions), Rc::downgrade(sessions));
        let id = connection
            .register_object(PATH, &portal::interface(INTERFACE, NAME))
            .method_call(move |_, _, _, _, method, _, invocation| {
                if method != "Stop" {
                    invocation.return_gerror(portal::unknown_method(method));
                    return;
                }
                invocation.return_value(None);
                if let Some(sessions) = stopping.upgrade() {
                    sessions.close_all();
                }
            })
            .property(move |_, _, _, _, _| {
                reading
                    .upgrade()
                    .is_some_and(|sessions| sessions.controlled())
                    .to_variant()
            })
            .build()?;
        Ok(Self {
            _registration: Registration::new(connection, id),
        })
    }
}

/// Tells the panel whether an app controls input now.
pub fn announce(connection: &DBusConnection, controlled: bool) {
    let changed = Variant::tuple_from_iter([
        NAME.to_variant(),
        [("Controlled", controlled.to_variant())]
            .into_iter()
            .collect::<std::collections::HashMap<_, _>>()
            .to_variant(),
        Vec::<String>::new().to_variant(),
    ]);
    if let Err(error) = connection.emit_signal(
        None,
        PATH,
        "org.freedesktop.DBus.Properties",
        "PropertiesChanged",
        Some(&changed),
    ) {
        tracing::warn!("cannot say whether input is controlled: {error}");
    }
}
