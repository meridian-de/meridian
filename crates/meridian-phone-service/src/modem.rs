//! The modem through `ModemManager` on the system bus: the calls it has and
//! makes, the text messages it receives and sends, and what becomes of
//! each.

use std::{collections::HashMap, time::Duration};

use futures_util::StreamExt;
use meridian_loop::Task;
use meridian_phone::State;
use serde::{Serialize, de::DeserializeOwned};
use zbus::{
    Connection, Proxy,
    proxy::{CacheProperties, MethodFlags},
    zvariant::{DynamicType, ObjectPath, OwnedObjectPath, OwnedValue, Type, Value},
};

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
const ANSWER_WITHIN: Duration = Duration::from_secs(25);

type Objects = HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedValue>>>;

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
    bus: Connection,
    path: String,
    pub voice: bool,
    pub messaging: bool,
}

impl Modem {
    /// The first modem that makes calls or handles messages, if
    /// `ModemManager` runs and has one; it is never started for the asking.
    pub async fn find(bus: &Connection) -> Option<Self> {
        let (objects,): (Objects,) = ask(bus, OBJECT_MANAGER, MANAGER, "GetManagedObjects", &())
            .await
            .inspect_err(|error| tracing::debug!("no modems: {error}"))
            .ok()?;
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
    /// or one of its interfaces added or taken away, for as long as the
    /// task is kept.
    pub fn on_modems(bus: &Connection, changed: impl Fn() + 'static) -> Task {
        let bus = bus.clone();
        Task::start(async move {
            let followed = async {
                let owners = zbus::fdo::DBusProxy::builder(&bus)
                    .cache_properties(CacheProperties::No)
                    .build()
                    .await?
                    .receive_name_owner_changed_with_args(&[(0, SERVICE)])
                    .await?
                    .map(drop);
                let objects = meridian_loop::bus::signals(
                    &bus,
                    (Some(SERVICE), MANAGER, OBJECT_MANAGER),
                    None,
                )
                .await?
                .map(drop);
                zbus::Result::Ok(futures_util::stream::select(owners, objects))
            };
            match followed.await {
                Ok(told) => {
                    let mut told = std::pin::pin!(told);
                    while told.next().await.is_some() {
                        changed();
                    }
                }
                Err(error) => tracing::warn!("the modems are not followed: {error}"),
            }
        })
    }

    /// The calls the modem has.
    pub async fn calls(&self) -> Vec<Call> {
        let listed: Vec<OwnedObjectPath> = self
            .call(VOICE, &self.path, "ListCalls", &())
            .await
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
        let int = |name: &str| properties.get(name)?.downcast_ref::<i32>().ok();
        Some(Call {
            path: path.to_owned(),
            number: text_of(&properties, "Number"),
            incoming: int("Direction") == Some(INCOMING),
            state: State::of_modem(int("State").unwrap_or(0)),
        })
    }

    /// Calls `number`, giving back the call's path once it is under way.
    pub async fn dial(&self, number: &str) -> Option<String> {
        let properties = HashMap::from([("number", Value::from(number))]);
        let (path,): (OwnedObjectPath,) = self
            .call(VOICE, &self.path, "CreateCall", &(properties,))
            .await?;
        self.call::<()>(CALL, path.as_str(), "Start", &()).await?;
        Some(path.to_string())
    }

    pub async fn accept(&self, path: &str) -> bool {
        self.call::<()>(CALL, path, "Accept", &()).await.is_some()
    }

    pub async fn hang_up(&self, path: &str) -> bool {
        self.call::<()>(CALL, path, "Hangup", &()).await.is_some()
    }

    /// Puts the call under way on hold, taking the one waiting, or takes
    /// the held one back when none is.
    pub async fn swap(&self) -> bool {
        self.call::<()>(VOICE, &self.path, "HoldAndAccept", &())
            .await
            .is_some()
    }

    pub async fn tones(&self, path: &str, keys: &str) -> bool {
        self.call::<()>(CALL, path, "SendDtmf", &(keys,))
            .await
            .is_some()
    }

    /// Lets go of an ended call.
    pub async fn forget_call(&self, path: &str) {
        let Ok(path) = ObjectPath::try_from(path) else {
            return;
        };
        self.call::<()>(VOICE, &self.path, "DeleteCall", &(path,))
            .await;
    }

    /// Calls `added` with the path of each call the modem makes or takes,
    /// for as long as the task is kept.
    pub fn on_call_added(&self, added: impl Fn(String) + 'static) -> Task {
        let (bus, path) = (self.bus.clone(), self.path.clone());
        Task::start(async move {
            let told =
                meridian_loop::bus::signals(&bus, (Some(SERVICE), &path, VOICE), Some("CallAdded"))
                    .await;
            match told {
                Ok(told) => {
                    let mut told = std::pin::pin!(told);
                    while let Some(signal) = told.next().await {
                        if let Some((call,)) =
                            meridian_loop::bus::body::<(OwnedObjectPath,)>(&signal)
                        {
                            added(call.to_string());
                        }
                    }
                }
                Err(error) => tracing::warn!("the calls of {path} are not followed: {error}"),
            }
        })
    }

    /// Calls `changed` with the state of the call at `path` once it is
    /// followed, read again for a change before then, and each time it
    /// changes, for as long as the task is kept.
    pub fn on_call_state(&self, path: &str, changed: impl Fn(State) + 'static) -> Task {
        let (modem, path) = (self.clone(), path.to_owned());
        Task::start(async move {
            let told = meridian_loop::bus::signals(
                &modem.bus,
                (Some(SERVICE), &path, CALL),
                Some("StateChanged"),
            )
            .await;
            let told = match told {
                Ok(told) => told,
                Err(error) => {
                    tracing::warn!("the call {path} is not followed: {error}");
                    return;
                }
            };
            if let Some(call) = modem.read_call(&path).await {
                changed(call.state);
            }
            let mut told = std::pin::pin!(told);
            while let Some(signal) = told.next().await {
                if let Some((_, new, _)) = meridian_loop::bus::body::<(i32, i32, u32)>(&signal) {
                    changed(State::of_modem(new));
                }
            }
        })
    }

    /// The messages the modem holds.
    pub async fn messages(&self) -> Vec<Sms> {
        let listed: Vec<OwnedObjectPath> = self
            .call(MESSAGING, &self.path, "List", &())
            .await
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
        let state = properties
            .get("State")
            .and_then(|state| state.downcast_ref::<u32>().ok())
            .unwrap_or(0);
        Some(Sms {
            path: path.to_owned(),
            number: text_of(&properties, "Number"),
            text: text_of(&properties, "Text"),
            at: stamped(&text_of(&properties, "Timestamp")),
            received: state == RECEIVED,
        })
    }

    /// Takes the message at `path` off the modem.
    pub async fn delete(&self, path: &str) {
        let Ok(path) = ObjectPath::try_from(path) else {
            return;
        };
        self.call::<()>(MESSAGING, &self.path, "Delete", &(path,))
            .await;
    }

    /// Sends `text` to `number`: whether it went.
    pub async fn send(&self, number: &str, text: &str) -> bool {
        let properties =
            HashMap::from([("number", Value::from(number)), ("text", Value::from(text))]);
        let Some((path,)) = self
            .call::<(OwnedObjectPath,)>(MESSAGING, &self.path, "Create", &(properties,))
            .await
        else {
            return false;
        };
        let sent = self
            .call::<()>(SMS, path.as_str(), "Send", &())
            .await
            .is_some()
            && self
                .properties(path.as_str(), SMS)
                .await
                .and_then(|properties| properties.get("State")?.downcast_ref::<u32>().ok())
                == Some(SENT);
        self.delete(path.as_str()).await;
        sent
    }

    /// Calls `added` with the path of each message the modem receives, for
    /// as long as the task is kept.
    pub fn on_received(&self, added: impl Fn(String) + 'static) -> Task {
        let (bus, path) = (self.bus.clone(), self.path.clone());
        Task::start(async move {
            let told =
                meridian_loop::bus::signals(&bus, (Some(SERVICE), &path, MESSAGING), Some("Added"))
                    .await;
            match told {
                Ok(told) => {
                    let mut told = std::pin::pin!(told);
                    while let Some(signal) = told.next().await {
                        if let Some((sms, true)) =
                            meridian_loop::bus::body::<(OwnedObjectPath, bool)>(&signal)
                        {
                            added(sms.to_string());
                        }
                    }
                }
                Err(error) => tracing::warn!("the messages of {path} are not followed: {error}"),
            }
        })
    }

    /// Calls `changed` once the message at `path` is followed, for a change
    /// before then, and each time a property of it changes as its parts
    /// come in, for as long as the task is kept.
    pub fn on_sms_changed(&self, path: &str, changed: impl Fn() + 'static) -> Task {
        let (bus, path) = (self.bus.clone(), path.to_owned());
        Task::start(async move {
            let told = meridian_loop::bus::signals(
                &bus,
                (Some(SERVICE), &path, PROPERTIES),
                Some("PropertiesChanged"),
            )
            .await;
            match told {
                Ok(told) => {
                    changed();
                    let mut told = std::pin::pin!(told);
                    while told.next().await.is_some() {
                        changed();
                    }
                }
                Err(error) => tracing::warn!("the message {path} is not followed: {error}"),
            }
        })
    }

    async fn properties(&self, path: &str, interface: &str) -> Option<HashMap<String, OwnedValue>> {
        self.call::<(HashMap<String, OwnedValue>,)>(PROPERTIES, path, "GetAll", &(interface,))
            .await
            .map(|(properties,)| properties)
    }

    async fn call<R: DeserializeOwned + Type>(
        &self,
        interface: &str,
        path: &str,
        method: &str,
        body: &(impl Serialize + DynamicType),
    ) -> Option<R> {
        ask(&self.bus, interface, path, method, body)
            .await
            .inspect_err(|error| tracing::warn!("{interface}.{method} on {path} failed: {error}"))
            .ok()
    }
}

fn text_of(properties: &HashMap<String, OwnedValue>, name: &str) -> String {
    properties
        .get(name)
        .and_then(|value| value.downcast_ref::<&str>().ok())
        .unwrap_or_default()
        .to_owned()
}

async fn ask<R: DeserializeOwned + Type>(
    bus: &Connection,
    interface: &str,
    path: &str,
    method: &str,
    body: &(impl Serialize + DynamicType),
) -> zbus::Result<R> {
    let proxy: Proxy<'_> = zbus::proxy::Builder::new(bus)
        .destination(SERVICE)?
        .path(path)?
        .interface(interface)?
        .cache_properties(CacheProperties::No)
        .build()
        .await?;
    let calling = proxy.call_with_flags::<_, _, R>(method, MethodFlags::NoAutoStart.into(), body);
    let (calling, waiting) = (
        std::pin::pin!(calling),
        std::pin::pin!(meridian_loop::sleep(ANSWER_WITHIN)),
    );
    match futures_util::future::select(calling, waiting).await {
        futures_util::future::Either::Left((reply, _)) => {
            reply?.ok_or_else(|| zbus::Error::Failure(format!("{method} gave no answer")))
        }
        futures_util::future::Either::Right(_) => Err(zbus::Error::Failure(format!(
            "ModemManager did not answer {method} in time"
        ))),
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
