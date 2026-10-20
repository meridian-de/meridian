//! Asking system services over D-Bus, for pages that follow more than one
//! of a service's objects.

use std::{collections::HashMap, rc::Rc, time::Duration};

use gio::prelude::*;
use glib::variant::ObjectPath;

pub type Properties = HashMap<String, glib::Variant>;

/// How long a burst of changes is let settle before the service is read.
const SETTLE: Duration = Duration::from_millis(100);

pub async fn properties(
    connection: &gio::DBusConnection,
    service: &str,
    path: &str,
    interface: &str,
) -> Properties {
    connection
        .call_future(
            Some(service),
            path,
            "org.freedesktop.DBus.Properties",
            "GetAll",
            Some(&(interface,).to_variant()),
            Some(glib::VariantTy::new("(a{sv})").expect("a type")),
            gio::DBusCallFlags::NONE,
            -1,
        )
        .await
        .ok()
        .and_then(|reply| reply.get::<(Properties,)>())
        .map(|(properties,)| properties)
        .unwrap_or_default()
}

pub fn get<T: glib::variant::FromVariant>(properties: &Properties, key: &str) -> Option<T> {
    properties.get(key)?.get()
}

pub fn path_of(properties: &Properties, key: &str) -> String {
    get::<ObjectPath>(properties, key).map_or_else(|| "/".to_owned(), |path| path.to_string())
}

pub fn paths_of(properties: &Properties, key: &str) -> Vec<String> {
    get::<Vec<ObjectPath>>(properties, key)
        .unwrap_or_default()
        .iter()
        .map(ToString::to_string)
        .collect()
}

pub fn object_path(path: &str) -> ObjectPath {
    ObjectPath::try_from(path.to_owned())
        .unwrap_or_else(|_| ObjectPath::try_from("/".to_owned()).expect("the root"))
}

/// Calls a method, saying so when the service refuses. It is sent at
/// once, so that one called as the app quits still goes, once [`flush`]
/// is run.
#[expect(
    clippy::needless_pass_by_value,
    reason = "callers hand over the parameters they build"
)]
pub fn call(
    connection: &gio::DBusConnection,
    service: &'static str,
    path: &str,
    interface: &str,
    method: &str,
    parameters: Option<glib::Variant>,
) {
    let refused = method.to_owned();
    connection.call(
        Some(service),
        path,
        interface,
        method,
        parameters.as_ref(),
        None,
        gio::DBusCallFlags::NONE,
        -1,
        None::<&gio::Cancellable>,
        move |reply| {
            if let Err(error) = reply {
                tracing::warn!("{service} refused {refused}: {error}");
            }
        },
    );
}

/// Writes out what was called on the buses, for the app to quit.
pub fn flush() {
    for bus in [gio::BusType::System, gio::BusType::Session] {
        if let Ok(connection) = gio::bus_get_sync(bus, gio::Cancellable::NONE)
            && let Err(error) = connection.flush_sync(gio::Cancellable::NONE)
        {
            tracing::warn!("cannot write out what was called on the bus: {error}");
        }
    }
}

pub fn set_property(
    connection: &gio::DBusConnection,
    service: &'static str,
    path: &str,
    interface: &str,
    name: &str,
    value: glib::Variant,
) {
    call(
        connection,
        service,
        path,
        "org.freedesktop.DBus.Properties",
        "Set",
        Some((interface, name, value).to_variant()),
    );
}

/// Runs `read` with the system bus once the service is known to be there or
/// not, and again, settled, after whatever it says and whenever it comes or
/// goes; the second argument says whether it is there.
pub fn follow(service: &'static str, read: impl Fn(&gio::DBusConnection, bool) + 'static) {
    glib::spawn_future_local(async move {
        let Ok(connection) = gio::bus_get_future(gio::BusType::System).await else {
            return;
        };
        let read = Rc::new(read);
        let running = Rc::new(std::cell::Cell::new(false));
        let pending: Rc<std::cell::RefCell<Option<glib::SourceId>>> = Rc::default();
        let soon = {
            let (connection, read, running, pending) = (
                connection.clone(),
                Rc::clone(&read),
                Rc::clone(&running),
                Rc::clone(&pending),
            );
            Rc::new(move || {
                if pending.borrow().is_some() {
                    return;
                }
                let (connection, read, running, cleared) = (
                    connection.clone(),
                    Rc::clone(&read),
                    Rc::clone(&running),
                    Rc::clone(&pending),
                );
                let source = glib::timeout_add_local_once(SETTLE, move || {
                    cleared.replace(None);
                    read(&connection, running.get());
                });
                pending.replace(Some(source));
            })
        };
        let heard = Rc::clone(&soon);
        let subscription = connection.subscribe_to_signal(
            Some(service),
            None,
            None,
            None,
            None,
            gio::DBusSignalFlags::NONE,
            move |_| heard(),
        );
        let (appeared, vanished) = (Rc::clone(&soon), Rc::clone(&soon));
        let (came, went) = (Rc::clone(&running), running);
        let _ = gio::bus_watch_name_on_connection(
            &connection,
            service,
            gio::BusNameWatcherFlags::NONE,
            move |_, _, _| {
                came.set(true);
                appeared();
            },
            move |_, _| {
                went.set(false);
                vanished();
            },
        );
        // Kept for as long as the page follows the service, which is as long
        // as Settings runs.
        std::mem::forget(subscription);
    });
}
