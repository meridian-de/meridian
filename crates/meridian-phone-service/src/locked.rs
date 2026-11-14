//! Whether the session is locked, as logind's hint for the user's session
//! tells: locked, the lock screen draws a call itself; unlocked, the Dialer
//! is brought up for it.

use std::{collections::HashMap, rc::Rc};

use glib::{Variant, variant::ToVariant};

const LOGIND: &str = "org.freedesktop.login1";
const MANAGER_PATH: &str = "/org/freedesktop/login1";
const MANAGER: &str = "org.freedesktop.login1.Manager";
const SESSION: &str = "org.freedesktop.login1.Session";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

/// Follows the lock hint until dropped.
pub struct Locked {
    _changed: gio::SignalSubscription,
}

impl Locked {
    /// Calls `changed` with whether the session is locked once that is
    /// read and each time it changes; none without logind or a session.
    pub async fn follow(
        bus: &gio::DBusConnection,
        changed: impl Fn(bool) + 'static,
    ) -> Option<Self> {
        // "auto" is the caller's own session, or the user's graphical one
        // for a process started outside any, as a user unit is.
        let session = bus
            .call_future(
                Some(LOGIND),
                MANAGER_PATH,
                MANAGER,
                "GetSession",
                Some(&("auto",).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                -1,
            )
            .await
            .inspect_err(|error| tracing::info!("no login session to follow the lock of: {error}"))
            .ok()?
            .child_value(0)
            .str()
            .map(str::to_owned)?;
        let changed = Rc::new(changed);
        let (followed, heard, telling) = (bus.clone(), session.clone(), Rc::clone(&changed));
        let subscription = bus.subscribe_to_signal(
            Some(LOGIND),
            Some(PROPERTIES),
            Some("PropertiesChanged"),
            Some(&session),
            Some(SESSION),
            gio::DBusSignalFlags::NONE,
            move |signal| {
                let (_, values, invalidated) = signal
                    .parameters
                    .get::<(String, HashMap<String, Variant>, Vec<String>)>()
                    .unwrap_or_default();
                if let Some(locked) = values.get("LockedHint").and_then(Variant::get::<bool>) {
                    telling(locked);
                } else if invalidated.iter().any(|name| name == "LockedHint") {
                    tell(&followed, &heard, &telling);
                }
            },
        );
        tell(bus, &session, &changed);
        Some(Self {
            _changed: subscription,
        })
    }
}

fn tell(bus: &gio::DBusConnection, session: &str, changed: &Rc<impl Fn(bool) + 'static>) {
    let (bus, session, changed) = (bus.clone(), session.to_owned(), Rc::clone(changed));
    glib::spawn_future_local(async move {
        if let Some(locked) = hint(&bus, &session).await {
            changed(locked);
        }
    });
}

async fn hint(bus: &gio::DBusConnection, session: &str) -> Option<bool> {
    bus.call_future(
        Some(LOGIND),
        session,
        PROPERTIES,
        "Get",
        Some(&(SESSION, "LockedHint").to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        -1,
    )
    .await
    .ok()?
    .child_value(0)
    .as_variant()?
    .get::<bool>()
}
