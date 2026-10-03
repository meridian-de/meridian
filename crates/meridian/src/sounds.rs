//! The session's sounds as it starts and as it ends, which meridian-daemon
//! plays.

use std::{ffi::OsString, thread};

use gio::prelude::*;

use crate::session;

const PATIENCE_MSEC: i32 = 2000;

pub(crate) fn play(
    environment: &[(OsString, OsString)],
    name: &'static str,
) -> thread::JoinHandle<()> {
    let address = session::bus_address(environment, gio::BusType::Session);
    thread::spawn(move || {
        let Some(bus) = session::bus(address.as_deref()) else {
            return;
        };
        if let Err(error) = bus.call_sync(
            Some("org.meridian.Daemon"),
            "/org/meridian/Audio",
            "org.meridian.Audio",
            "Play",
            Some(&(name,).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            PATIENCE_MSEC,
            gio::Cancellable::NONE,
        ) {
            tracing::debug!("{name} not played: {error}");
        }
    })
}
