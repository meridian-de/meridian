//! The session's sounds as it starts and as it ends, which meridian-daemon
//! plays.

use std::{ffi::OsString, thread, time::Duration};

use crate::session::{self, BusType};

const PATIENCE: Duration = Duration::from_secs(2);

pub(crate) fn play(
    environment: &[(OsString, OsString)],
    name: &'static str,
) -> thread::JoinHandle<()> {
    let address = session::bus_address(environment, BusType::Session);
    thread::spawn(move || {
        // A connection of its own, whose calls wait no longer than that.
        let builder = match &address {
            Some(address) => zbus::blocking::connection::Builder::address(address.as_str()),
            None => zbus::blocking::connection::Builder::session(),
        };
        let played = builder
            .map(|builder| builder.method_timeout(PATIENCE))
            .and_then(zbus::blocking::connection::Builder::build)
            .and_then(|bus| {
                bus.call_method(
                    Some("org.meridian.Daemon"),
                    "/org/meridian/Audio",
                    Some("org.meridian.Audio"),
                    "Play",
                    &(name,),
                )
            });
        if let Err(error) = played {
            tracing::debug!("{name} not played: {error}");
        }
    })
}
