//! Whether a modem's call takes the microphone: one being dialled, ringing
//! on the other side, under way or held. Its speech goes from the
//! microphone to the modem without passing through the sound server, so
//! only `ModemManager` tells of it.

use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
};

use glib::variant::{ObjectPath, ToVariant};

use crate::{Objects, PATH, SERVICE};

const VOICE: &str = "org.freedesktop.ModemManager1.Modem.Voice";
const CALL: &str = "org.freedesktop.ModemManager1.Call";
const OBJECT_MANAGER: &str = "org.freedesktop.DBus.ObjectManager";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

fn takes_microphone(state: i32) -> bool {
    matches!(state, 1 | 2 | 4 | 5)
}

fn calls_of(objects: &Objects) -> Vec<ObjectPath> {
    objects
        .values()
        .filter_map(|interfaces| interfaces.get(VOICE)?.get("Calls"))
        .filter_map(glib::Variant::get::<Vec<ObjectPath>>)
        .flatten()
        .collect()
}

async fn calling(connection: &gio::DBusConnection) -> bool {
    let ask = |path: &str, interface: &str, method: &str, parameters: Option<glib::Variant>| {
        connection.call_future(
            Some(SERVICE),
            path,
            interface,
            method,
            parameters.as_ref(),
            None,
            gio::DBusCallFlags::NO_AUTO_START,
            -1,
        )
    };
    let objects = match ask(PATH, OBJECT_MANAGER, "GetManagedObjects", None).await {
        Ok(reply) => reply.get::<(Objects,)>().map(|(objects,)| objects),
        Err(error) => {
            tracing::debug!("ModemManager's calls are not read: {error}");
            None
        }
    };
    for call in calls_of(&objects.unwrap_or_default()) {
        let state = ask(
            call.as_str(),
            PROPERTIES,
            "Get",
            Some((CALL, "State").to_variant()),
        )
        .await
        .ok()
        .and_then(|reply| reply.child_value(0).as_variant())
        .and_then(|state| state.get::<i32>());
        if state.is_some_and(takes_microphone) {
            return true;
        }
    }
    false
}

/// Follows `ModemManager`'s calls, telling whether one takes the microphone
/// once that is read and each time it changes.
pub struct CallWatch {
    connection: gio::DBusConnection,
    changed: Box<dyn Fn(bool)>,
    told: Cell<Option<bool>>,
    reading: RefCell<Option<glib::JoinHandle<()>>>,
    following: RefCell<Option<gio::SignalSubscription>>,
    unwatch: RefCell<Option<Box<dyn FnOnce()>>>,
}

impl CallWatch {
    /// Follows it over `connection`, which is to the system bus.
    pub fn start(connection: &gio::DBusConnection, changed: impl Fn(bool) + 'static) -> Rc<Self> {
        let watch = Rc::new(Self {
            connection: connection.clone(),
            changed: Box::new(changed),
            told: Cell::default(),
            reading: RefCell::default(),
            following: RefCell::default(),
            unwatch: RefCell::default(),
        });
        let read = |weak: Weak<Self>| {
            move || {
                if let Some(watch) = weak.upgrade() {
                    watch.read();
                }
            }
        };
        let told = read(Rc::downgrade(&watch));
        // Read again for what tells of modems and calls, not for each
        // change of signal strength.
        watch.following.replace(Some(connection.subscribe_to_signal(
            Some(SERVICE),
            None,
            None,
            None,
            None,
            gio::DBusSignalFlags::NONE,
            move |signal| {
                let changes_calls = match signal.interface_name {
                    VOICE | CALL | OBJECT_MANAGER => true,
                    PROPERTIES => signal
                        .parameters
                        .child_value(0)
                        .str()
                        .is_some_and(|interface| interface == VOICE || interface == CALL),
                    _ => false,
                };
                if changes_calls {
                    told();
                }
            },
        )));
        let (appeared, vanished) = (read(Rc::downgrade(&watch)), read(Rc::downgrade(&watch)));
        let id = gio::bus_watch_name_on_connection(
            connection,
            SERVICE,
            gio::BusNameWatcherFlags::NONE,
            move |_, _, _| appeared(),
            move |_, _| vanished(),
        );
        watch
            .unwatch
            .replace(Some(Box::new(move || gio::bus_unwatch_name(id))));
        watch
    }

    fn read(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let connection = self.connection.clone();
        let reading = glib::spawn_future_local(async move {
            let now = calling(&connection).await;
            let Some(watch) = weak.upgrade() else {
                return;
            };
            if watch.told.get() != Some(now) {
                watch.told.set(Some(now));
                (watch.changed)(now);
            }
        });
        if let Some(earlier) = self.reading.replace(Some(reading)) {
            earlier.abort();
        }
    }
}

impl Drop for CallWatch {
    fn drop(&mut self) {
        if let Some(reading) = self.reading.take() {
            reading.abort();
        }
        if let Some(unwatch) = self.unwatch.take() {
            unwatch();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    #[test]
    fn a_call_takes_the_microphone_from_dialling_until_it_ends_but_not_ringing_here() {
        let taking: Vec<i32> = (0..=7).filter(|&state| takes_microphone(state)).collect();
        assert_eq!(taking, [1, 2, 4, 5]);
    }

    #[test]
    fn the_calls_of_every_modem_that_makes_them_are_listed() {
        let path = |path: &str| ObjectPath::try_from(path.to_owned()).expect("an object path");
        let voice = |calls: &[&str]| {
            HashMap::from([(
                VOICE.to_owned(),
                HashMap::from([(
                    "Calls".to_owned(),
                    calls
                        .iter()
                        .map(|call| path(call))
                        .collect::<Vec<_>>()
                        .to_variant(),
                )]),
            )])
        };
        let objects: Objects = HashMap::from([
            (path("/m/0"), voice(&["/c/1", "/c/2"])),
            (path("/m/1"), voice(&["/c/3"])),
            (
                path("/m/2"),
                HashMap::from([(
                    "org.freedesktop.ModemManager1.Modem".to_owned(),
                    HashMap::new(),
                )]),
            ),
        ]);
        let mut calls: Vec<String> = calls_of(&objects).iter().map(ToString::to_string).collect();
        calls.sort();
        assert_eq!(calls, ["/c/1", "/c/2", "/c/3"]);
    }
}
