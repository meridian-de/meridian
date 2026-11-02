//! The display a stream shows, lit by the screen of the device streaming: its
//! brightness is that screen's, told and set by the stream's server while it
//! is on the bus as `org.meridian.StreamDisplay`.

use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
};

use gio::{BusNameWatcherFlags, DBusCallFlags, DBusConnection, DBusSignalFlags, prelude::*};
use glib::VariantDict;

const NAME: &str = "org.meridian.StreamDisplay";
const PATH: &str = "/org/meridian/StreamDisplay";
const INTERFACE: &str = "org.meridian.StreamDisplay";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

pub struct Streamed {
    connection: DBusConnection,
    unwatch: Cell<Option<Box<dyn FnOnce()>>>,
    changes: RefCell<Option<gio::SignalSubscription>>,
    shown: RefCell<Option<(String, f64)>>,
    changed: Box<dyn Fn()>,
}

impl Streamed {
    /// Follows the display a stream shows, `changed` called as it comes, goes
    /// or its level moves.
    pub fn follow(connection: &DBusConnection, changed: impl Fn() + 'static) -> Rc<Self> {
        let streamed = Rc::new(Self {
            connection: connection.clone(),
            unwatch: Cell::default(),
            changes: RefCell::default(),
            shown: RefCell::default(),
            changed: Box::new(changed),
        });
        let told = Rc::downgrade(&streamed);
        streamed
            .changes
            .replace(Some(connection.subscribe_to_signal(
                Some(NAME),
                Some(PROPERTIES),
                Some("PropertiesChanged"),
                Some(PATH),
                Some(INTERFACE),
                DBusSignalFlags::NONE,
                move |signal| {
                    if let Some(streamed) = told.upgrade() {
                        let changed = VariantDict::new(Some(&signal.parameters.child_value(1)));
                        streamed.told(&changed);
                    }
                },
            )));
        let (appeared, vanished) = (Rc::downgrade(&streamed), Rc::downgrade(&streamed));
        let watcher = gio::bus_watch_name_on_connection(
            connection,
            NAME,
            BusNameWatcherFlags::NONE,
            move |_, _, _| read(&appeared),
            move |_, _| {
                if let Some(streamed) = vanished.upgrade()
                    && streamed.shown.take().is_some()
                {
                    (streamed.changed)();
                }
            },
        );
        streamed
            .unwatch
            .set(Some(Box::new(move || gio::bus_unwatch_name(watcher))));
        streamed
    }

    /// The display shown and its level.
    pub fn shown(&self) -> Option<(String, f64)> {
        self.shown.borrow().clone()
    }

    /// Sets the display named `name`, if it is the one shown; whether it was.
    pub fn set(&self, name: &str, level: f64) -> bool {
        {
            let mut shown = self.shown.borrow_mut();
            match shown.as_mut() {
                Some((shown, kept)) if shown == name => *kept = level,
                _ => return false,
            }
        }
        self.connection.call(
            Some(NAME),
            PATH,
            INTERFACE,
            "SetBrightness",
            Some(&(level,).to_variant()),
            None,
            DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
            |answer| {
                if let Err(error) = answer {
                    tracing::warn!("the streamed display's brightness was not set: {error}");
                }
            },
        );
        true
    }

    fn told(&self, changed: &VariantDict) {
        let moved = {
            let mut shown = self.shown.borrow_mut();
            let Some((name, level)) = shown.as_mut() else {
                return;
            };
            let mut moved = false;
            if let Some(told) = changed.lookup::<String>("Display").ok().flatten() {
                moved |= *name != told;
                *name = told;
            }
            if let Some(told) = changed.lookup::<f64>("Brightness").ok().flatten() {
                moved |= (*level - told).abs() > f64::EPSILON;
                *level = told;
            }
            moved
        };
        if moved {
            (self.changed)();
        }
    }
}

impl Drop for Streamed {
    fn drop(&mut self) {
        if let Some(unwatch) = self.unwatch.take() {
            unwatch();
        }
    }
}

fn read(streamed: &Weak<Streamed>) {
    let Some(asking) = streamed.upgrade() else {
        return;
    };
    let streamed = streamed.clone();
    asking.connection.call(
        Some(NAME),
        PATH,
        PROPERTIES,
        "GetAll",
        Some(&(INTERFACE,).to_variant()),
        Some(glib::VariantTy::new("(a{sv})").expect("a type")),
        DBusCallFlags::NONE,
        -1,
        gio::Cancellable::NONE,
        move |answer| {
            let Some(streamed) = streamed.upgrade() else {
                return;
            };
            let all = match answer {
                Ok(all) => VariantDict::new(Some(&all.child_value(0))),
                Err(error) => {
                    tracing::warn!("the streamed display cannot be read: {error}");
                    return;
                }
            };
            let name = all.lookup::<String>("Display").ok().flatten();
            let level = all.lookup::<f64>("Brightness").ok().flatten();
            if let (Some(name), Some(level)) = (name, level) {
                streamed.shown.replace(Some((name, level)));
                (streamed.changed)();
            }
        },
    );
}
