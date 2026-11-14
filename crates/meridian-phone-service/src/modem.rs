//! The modem through `ModemManager` on the system bus: the calls it has and
//! makes, the text messages it receives and sends, and what becomes of
//! each.

use std::collections::HashMap;

use gio::prelude::*;
use glib::{Variant, variant::ObjectPath};
use meridian_phone::State;

const SERVICE: &str = "org.freedesktop.ModemManager1";
pub const MANAGER: &str = "/org/freedesktop/ModemManager1";
const OBJECT_MANAGER: &str = "org.freedesktop.DBus.ObjectManager";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const VOICE: &str = "org.freedesktop.ModemManager1.Modem.Voice";
const CALL: &str = "org.freedesktop.ModemManager1.Call";
const MESSAGING: &str = "org.freedesktop.ModemManager1.Modem.Messaging";
const SMS: &str = "org.freedesktop.ModemManager1.Sms";
const RECEIVED: u32 = 3;
const SENT: u32 = 5;
const INCOMING: i32 = 1;

type Objects = HashMap<ObjectPath, HashMap<String, HashMap<String, Variant>>>;

/// A call the modem has, as it is now.
#[derive(Debug, Clone)]
pub struct Call {
    pub path: String,
    pub number: String,
    pub incoming: bool,
    pub state: State,
}

/// A text message the modem holds.
#[derive(Debug, Clone)]
pub struct Sms {
    pub path: String,
    pub number: String,
    pub text: String,
    /// Seconds since the epoch, as the network stamped it.
    pub at: i64,
    /// Received whole: one still coming in is not yet.
    pub received: bool,
}

/// The modem that makes calls or handles messages, the first of them.
#[derive(Clone)]
pub struct Modem {
    bus: gio::DBusConnection,
    path: String,
    pub voice: bool,
    pub messaging: bool,
}

impl Modem {
    /// The first modem that makes calls or handles messages, if
    /// `ModemManager` runs and has one; it is never started for the asking.
    pub async fn find(bus: &gio::DBusConnection) -> Option<Self> {
        let objects = bus
            .call_future(
                Some(SERVICE),
                MANAGER,
                OBJECT_MANAGER,
                "GetManagedObjects",
                None,
                None,
                gio::DBusCallFlags::NO_AUTO_START,
                -1,
            )
            .await
            .inspect_err(|error| tracing::debug!("no modems: {error}"))
            .ok()?;
        let (objects,): (Objects,) = objects.get()?;
        let mut modems: Vec<Self> = objects
            .into_iter()
            .map(|(path, interfaces)| Self {
                bus: bus.clone(),
                path: path.to_string(),
                voice: interfaces.contains_key(VOICE),
                messaging: interfaces.contains_key(MESSAGING),
            })
            .filter(|modem| modem.voice || modem.messaging)
            .collect();
        modems.sort_by(|a, b| a.path.cmp(&b.path));
        modems.into_iter().next()
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    /// Calls `changed` whenever `ModemManager` comes, goes, or has a modem
    /// or one of its interfaces added or taken away.
    pub fn on_modems(
        bus: &gio::DBusConnection,
        changed: impl Fn() + Clone + 'static,
    ) -> Vec<gio::SignalSubscription> {
        let owner = changed.clone();
        let mut followed = vec![bus.subscribe_to_signal(
            Some("org.freedesktop.DBus"),
            Some("org.freedesktop.DBus"),
            Some("NameOwnerChanged"),
            Some("/org/freedesktop/DBus"),
            Some(SERVICE),
            gio::DBusSignalFlags::NONE,
            move |_| owner(),
        )];
        for signal in ["InterfacesAdded", "InterfacesRemoved"] {
            let changed = changed.clone();
            followed.push(bus.subscribe_to_signal(
                Some(SERVICE),
                Some(OBJECT_MANAGER),
                Some(signal),
                Some(MANAGER),
                None,
                gio::DBusSignalFlags::NONE,
                move |_| changed(),
            ));
        }
        followed
    }

    /// The calls the modem has.
    pub async fn calls(&self) -> Vec<Call> {
        let listed = self
            .call(VOICE, &self.path, "ListCalls", None)
            .await
            .and_then(|listed| listed.get::<(Vec<ObjectPath>,)>())
            .map(|(paths,)| paths)
            .unwrap_or_default();
        let mut calls = Vec::new();
        for path in listed {
            if let Some(call) = self.read_call(path.as_str()).await {
                calls.push(call);
            }
        }
        calls
    }

    /// The call at `path`, as it is now.
    pub async fn read_call(&self, path: &str) -> Option<Call> {
        let properties = self.properties(path, CALL).await?;
        let int = |name: &str| properties.get(name).and_then(Variant::get::<i32>);
        Some(Call {
            path: path.to_owned(),
            number: properties
                .get("Number")
                .and_then(Variant::get::<String>)
                .unwrap_or_default(),
            incoming: int("Direction") == Some(INCOMING),
            state: State::of_modem(int("State").unwrap_or(0)),
        })
    }

    /// Calls `number`, giving back the call's path once it is under way.
    pub async fn dial(&self, number: &str) -> Option<String> {
        let properties = glib::VariantDict::new(None);
        properties.insert("number", number);
        let (path,) = self
            .call(
                VOICE,
                &self.path,
                "CreateCall",
                Some(&Variant::tuple_from_iter([properties.end()])),
            )
            .await?
            .get::<(ObjectPath,)>()?;
        self.call(CALL, path.as_str(), "Start", None).await?;
        Some(path.to_string())
    }

    pub async fn accept(&self, path: &str) -> bool {
        self.call(CALL, path, "Accept", None).await.is_some()
    }

    pub async fn hang_up(&self, path: &str) -> bool {
        self.call(CALL, path, "Hangup", None).await.is_some()
    }

    /// Puts the call under way on hold, taking the one waiting, or takes
    /// the held one back when none is.
    pub async fn swap(&self) -> bool {
        self.call(VOICE, &self.path, "HoldAndAccept", None)
            .await
            .is_some()
    }

    pub async fn tones(&self, path: &str, keys: &str) -> bool {
        self.call(CALL, path, "SendDtmf", Some(&(keys,).to_variant()))
            .await
            .is_some()
    }

    /// Lets go of an ended call.
    pub async fn forget_call(&self, path: &str) {
        let Ok(path) = ObjectPath::try_from(path.to_owned()) else {
            return;
        };
        self.call(VOICE, &self.path, "DeleteCall", Some(&(path,).to_variant()))
            .await;
    }

    /// Calls `added` with the path of each call the modem makes or takes.
    pub fn on_call_added(&self, added: impl Fn(String) + 'static) -> gio::SignalSubscription {
        self.bus.subscribe_to_signal(
            Some(SERVICE),
            Some(VOICE),
            Some("CallAdded"),
            Some(&self.path),
            None,
            gio::DBusSignalFlags::NONE,
            move |signal| {
                if let Some((path,)) = signal.parameters.get::<(ObjectPath,)>() {
                    added(path.to_string());
                }
            },
        )
    }

    /// Calls `changed` with the new state of the call at `path` each time
    /// it changes.
    pub fn on_call_state(
        &self,
        path: &str,
        changed: impl Fn(State) + 'static,
    ) -> gio::SignalSubscription {
        self.bus.subscribe_to_signal(
            Some(SERVICE),
            Some(CALL),
            Some("StateChanged"),
            Some(path),
            None,
            gio::DBusSignalFlags::NONE,
            move |signal| {
                if let Some((_, new, _)) = signal.parameters.get::<(i32, i32, u32)>() {
                    changed(State::of_modem(new));
                }
            },
        )
    }

    /// The messages the modem holds.
    pub async fn messages(&self) -> Vec<Sms> {
        let listed = self
            .call(MESSAGING, &self.path, "List", None)
            .await
            .and_then(|listed| listed.get::<(Vec<ObjectPath>,)>())
            .map(|(paths,)| paths)
            .unwrap_or_default();
        let mut messages = Vec::new();
        for path in listed {
            if let Some(sms) = self.sms(path.as_str()).await {
                messages.push(sms);
            }
        }
        messages
    }

    /// What the modem holds at `path`.
    pub async fn sms(&self, path: &str) -> Option<Sms> {
        let properties = self.properties(path, SMS).await?;
        let text = |name: &str| {
            properties
                .get(name)
                .and_then(Variant::get::<String>)
                .unwrap_or_default()
        };
        let state = properties
            .get("State")
            .and_then(Variant::get::<u32>)
            .unwrap_or(0);
        Some(Sms {
            path: path.to_owned(),
            number: text("Number"),
            text: text("Text"),
            at: stamped(&text("Timestamp")),
            received: state == RECEIVED,
        })
    }

    /// Takes the message at `path` off the modem.
    pub async fn delete(&self, path: &str) {
        let Ok(path) = ObjectPath::try_from(path.to_owned()) else {
            return;
        };
        self.call(MESSAGING, &self.path, "Delete", Some(&(path,).to_variant()))
            .await;
    }

    /// Sends `text` to `number`: whether it went.
    pub async fn send(&self, number: &str, text: &str) -> bool {
        let properties = glib::VariantDict::new(None);
        properties.insert("number", number);
        properties.insert("text", text);
        let Some((path,)) = self
            .call(
                MESSAGING,
                &self.path,
                "Create",
                Some(&Variant::tuple_from_iter([properties.end()])),
            )
            .await
            .and_then(|created| created.get::<(ObjectPath,)>())
        else {
            return false;
        };
        let sent = self.call(SMS, path.as_str(), "Send", None).await.is_some()
            && self
                .properties(path.as_str(), SMS)
                .await
                .and_then(|properties| properties.get("State")?.get::<u32>())
                == Some(SENT);
        self.delete(path.as_str()).await;
        sent
    }

    /// Calls `added` with the path of each message the modem receives.
    pub fn on_received(&self, added: impl Fn(String) + 'static) -> gio::SignalSubscription {
        self.bus.subscribe_to_signal(
            Some(SERVICE),
            Some(MESSAGING),
            Some("Added"),
            Some(&self.path),
            None,
            gio::DBusSignalFlags::NONE,
            move |signal| {
                if let Some((path, true)) = signal.parameters.get::<(ObjectPath, bool)>() {
                    added(path.to_string());
                }
            },
        )
    }

    /// Calls `changed` each time a property of the message at `path`
    /// changes, as its parts come in.
    pub fn on_sms_changed(
        &self,
        path: &str,
        changed: impl Fn() + 'static,
    ) -> gio::SignalSubscription {
        self.bus.subscribe_to_signal(
            Some(SERVICE),
            Some(PROPERTIES),
            Some("PropertiesChanged"),
            Some(path),
            None,
            gio::DBusSignalFlags::NONE,
            move |_| changed(),
        )
    }

    async fn properties(&self, path: &str, interface: &str) -> Option<HashMap<String, Variant>> {
        let all = self
            .call(PROPERTIES, path, "GetAll", Some(&(interface,).to_variant()))
            .await?;
        all.get::<(HashMap<String, Variant>,)>()
            .map(|(properties,)| properties)
    }

    async fn call(
        &self,
        interface: &str,
        path: &str,
        method: &str,
        parameters: Option<&Variant>,
    ) -> Option<Variant> {
        self.bus
            .call_future(
                Some(SERVICE),
                path,
                interface,
                method,
                parameters,
                None,
                gio::DBusCallFlags::NO_AUTO_START,
                -1,
            )
            .await
            .inspect_err(|error| tracing::warn!("{interface}.{method} on {path} failed: {error}"))
            .ok()
    }
}

/// Seconds since the epoch of a stamp as `ModemManager` writes it, as
/// `2026-11-14T09:30:00+01`; now for one it cannot read.
pub fn stamped(stamp: &str) -> i64 {
    let whole = match stamp.rsplit_once(['+', '-']) {
        Some((_, zone)) if zone.len() == 2 && stamp.contains('T') => format!("{stamp}:00"),
        _ => stamp.to_owned(),
    };
    glib::DateTime::from_iso8601(&whole, None)
        .or_else(|_| glib::DateTime::now_utc())
        .map_or(0, |time| time.to_unix())
}

#[cfg(test)]
mod tests {
    use super::stamped;

    #[test]
    fn a_stamp_with_an_hour_offset_is_read() {
        assert_eq!(stamped("2026-11-14T09:30:00+01"), 1_794_645_000);
        assert_eq!(stamped("2026-11-14T08:30:00Z"), 1_794_645_000);
    }
}
