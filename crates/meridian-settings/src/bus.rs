//! Asking system services over D-Bus, for pages that follow more than one
//! of a service's objects.

use std::{
    pin::pin,
    rc::Rc,
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};

use futures_util::{StreamExt, future::Either};
pub use meridian_loop::bus::{Properties, get, owned, path_of, paths_of, properties};
use serde::Serialize;
use zbus::{
    Connection,
    zvariant::{DynamicType, OwnedObjectPath, OwnedValue},
};

/// How long a burst of changes is let settle before the service is read.
const SETTLE: Duration = Duration::from_millis(100);
const ANSWER_WITHIN: Duration = Duration::from_secs(25);

pub fn object_path(path: &str) -> OwnedObjectPath {
    OwnedObjectPath::try_from(path.to_owned())
        .unwrap_or_else(|_| OwnedObjectPath::try_from("/").expect("the root"))
}

static IN_FLIGHT: Mutex<Option<(async_channel::Sender<()>, async_channel::Receiver<()>)>> =
    Mutex::new(None);

/// Calls a method, saying so when the service refuses. It goes on zbus's
/// own thread, so that one called as the app quits is still answered once
/// [`flush`] is run.
pub fn call(
    connection: &Connection,
    service: &'static str,
    path: &str,
    interface: &str,
    method: &str,
    body: impl Serialize + DynamicType + Send + Sync + 'static,
) {
    let in_flight = IN_FLIGHT
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_or_insert_with(|| async_channel::bounded(1))
        .0
        .clone();
    let (bus, path, interface, method) = (
        connection.clone(),
        path.to_owned(),
        interface.to_owned(),
        method.to_owned(),
    );
    connection
        .executor()
        .spawn(
            async move {
                let called = bus
                    .call_method(
                        Some(service),
                        path.as_str(),
                        Some(interface.as_str()),
                        method.as_str(),
                        &body,
                    )
                    .await;
                if let Err(error) = called {
                    tracing::warn!("{service} refused {method}: {error}");
                }
                drop(in_flight);
            },
            "call",
        )
        .detach();
}

/// Waits for what was called on the buses to be answered, for the app to
/// quit.
pub fn flush() {
    let Some((sender, in_flight)) = IN_FLIGHT
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()
    else {
        return;
    };
    drop(sender);
    let answered = zbus::block_on(async {
        let (answered, waited) = (
            pin!(in_flight.recv()),
            pin!(async_io::Timer::after(ANSWER_WITHIN)),
        );
        matches!(
            futures_util::future::select(answered, waited).await,
            Either::Left(_)
        )
    });
    if !answered {
        tracing::warn!("calls on the bus were not answered before quitting");
    }
}

pub fn set_property(
    connection: &Connection,
    service: &'static str,
    path: &str,
    interface: &str,
    name: &str,
    value: OwnedValue,
) {
    call(
        connection,
        service,
        path,
        "org.freedesktop.DBus.Properties",
        "Set",
        (interface.to_owned(), name.to_owned(), value),
    );
}

/// Runs `read` with the system bus once the service is known to be there or
/// not, and again, settled, after whatever it says and whenever it comes or
/// goes; the second argument says whether it is there.
pub fn follow(service: &'static str, read: impl Fn(&Connection, bool) + 'static) {
    let read = Rc::new(read);
    // Followed for as long as Settings runs.
    glib::spawn_future_local(async move {
        if let Err(error) = follow_on(service, &*read).await {
            tracing::warn!("{service} is not followed: {error}");
        }
    });
}

async fn follow_on(service: &str, read: &dyn Fn(&Connection, bool)) -> zbus::Result<()> {
    enum Told {
        There(bool),
        Said,
    }
    let connection = meridian_loop::bus::system().await?;
    let there = meridian_loop::bus::presence(&connection, service)
        .await?
        .map(Told::There);
    let said = meridian_loop::bus::signals_of(&connection, service)
        .await?
        .map(|_| Told::Said);
    let mut told = pin!(futures_util::stream::select(there, said));
    let mut running = false;
    while let Some(first) = told.next().await {
        if let Told::There(there) = first {
            running = there;
        }
        // What else is told meanwhile is read with it.
        let settled = Instant::now() + SETTLE;
        loop {
            let waited = pin!(async_io::Timer::at(settled));
            match futures_util::future::select(told.next(), waited).await {
                Either::Left((Some(Told::There(there)), _)) => running = there,
                Either::Left((Some(Told::Said), _)) => {}
                Either::Left((None, _)) => return Ok(()),
                Either::Right(_) => break,
            }
        }
        read(&connection, running);
    }
    Ok(())
}

/// Runs `show` with the properties of `interface` of `service`'s object at
/// `path` once they are read, and again after each change and as the
/// service comes and goes, for as long as Settings runs; none while it is
/// gone. With `start`, the first read starts a service D-Bus can start.
pub fn watch(
    (service, path, interface): (&str, &str, &str),
    start: bool,
    show: impl Fn(&Properties) + 'static,
) {
    let (service, path, interface) = (service.to_owned(), path.to_owned(), interface.to_owned());
    glib::spawn_future_local(async move {
        let watched = match meridian_loop::bus::system().await {
            Ok(connection) => {
                meridian_loop::bus::watch_properties(
                    &connection,
                    (&service, &path, &interface),
                    start,
                )
                .await
            }
            Err(error) => Err(error),
        };
        match watched {
            Ok(watched) => {
                let mut watched = pin!(watched);
                while let Some(properties) = watched.next().await {
                    show(&properties);
                }
            }
            Err(error) => tracing::warn!("{interface} of {service} is not followed: {error}"),
        }
    });
}
