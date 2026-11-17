//! Whether a modem's call takes the microphone: one being dialled, ringing
//! on the other side, under way or held. Its speech goes from the
//! microphone to the modem without passing through the sound server, so
//! only `ModemManager` tells of it.

use std::{collections::HashMap, pin::pin};

use futures_util::{
    StreamExt,
    future::{Either, select},
    stream,
};
use serde::{Serialize, de::DeserializeOwned};
use zbus::{
    Connection, MatchRule, MessageStream, Proxy,
    fdo::DBusProxy,
    message::Type,
    proxy::{CacheProperties, MethodFlags},
    zvariant::{DynamicType, OwnedObjectPath, OwnedValue},
};

use crate::{PATH, SERVICE};

const VOICE: &str = "org.freedesktop.ModemManager1.Modem.Voice";
const CALL: &str = "org.freedesktop.ModemManager1.Call";
const OBJECT_MANAGER: &str = "org.freedesktop.DBus.ObjectManager";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

type ManagedObjects = HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedValue>>>;

fn takes_microphone(state: i32) -> bool {
    matches!(state, 1 | 2 | 4 | 5)
}

fn calls_of(objects: &ManagedObjects) -> Vec<OwnedObjectPath> {
    objects
        .values()
        .filter_map(|interfaces| interfaces.get(VOICE)?.get("Calls")?.try_clone().ok())
        .filter_map(|calls| Vec::<OwnedObjectPath>::try_from(calls).ok())
        .flatten()
        .collect()
}

async fn ask<B, R>(
    connection: &Connection,
    path: &str,
    interface: &str,
    method: &str,
    body: &B,
) -> zbus::Result<R>
where
    B: Serialize + DynamicType,
    R: DeserializeOwned + zbus::zvariant::Type,
{
    let proxy: Proxy<'_> = zbus::proxy::Builder::new(connection)
        .destination(SERVICE)?
        .path(path)?
        .interface(interface)?
        .cache_properties(CacheProperties::No)
        .build()
        .await?;
    proxy
        .call_with_flags(method, MethodFlags::NoAutoStart.into(), body)
        .await?
        .ok_or_else(|| zbus::Error::Failure(format!("{method} gave no answer")))
}

async fn calling(connection: &Connection) -> bool {
    let objects =
        ask::<_, ManagedObjects>(connection, PATH, OBJECT_MANAGER, "GetManagedObjects", &())
            .await
            .inspect_err(|error| tracing::debug!("ModemManager's calls are not read: {error}"))
            .unwrap_or_default();
    for call in calls_of(&objects) {
        let state = ask::<_, OwnedValue>(
            connection,
            call.as_str(),
            PROPERTIES,
            "Get",
            &(CALL, "State"),
        )
        .await
        .ok()
        .and_then(|state| i32::try_from(&state).ok());
        if state.is_some_and(takes_microphone) {
            return true;
        }
    }
    false
}

/// Follows `ModemManager`'s calls over `connection`, which is to the system
/// bus, calling `changed` with whether one takes the microphone once that
/// is read and each time it changes, for as long as the bus is there.
///
/// # Errors
///
/// What it is told of cannot be listened for.
pub async fn follow_calls(
    connection: &Connection,
    mut changed: impl FnMut(bool),
) -> zbus::Result<()> {
    // Read again for what tells of modems and calls, not for each change of
    // signal strength.
    let rule = MatchRule::builder()
        .msg_type(Type::Signal)
        .sender(SERVICE)?
        .build();
    let told = MessageStream::for_match_rule(rule, connection, None)
        .await?
        .filter(|message| {
            let changes_calls = message.as_ref().is_ok_and(|message| {
                let header = message.header();
                match header.interface().map(zbus::names::InterfaceName::as_str) {
                    Some(VOICE | CALL | OBJECT_MANAGER) => true,
                    Some(PROPERTIES) => message
                        .body()
                        .deserialize::<(String, HashMap<String, OwnedValue>, Vec<String>)>()
                        .is_ok_and(|(interface, _, _)| interface == VOICE || interface == CALL),
                    _ => false,
                }
            });
            std::future::ready(changes_calls)
        })
        .map(drop);
    let bus = DBusProxy::builder(connection)
        .cache_properties(CacheProperties::No)
        .build()
        .await?;
    let came_or_went = bus
        .receive_name_owner_changed_with_args(&[(0, SERVICE)])
        .await?
        .map(drop);
    let mut events = pin!(stream::select(told, came_or_went));
    let mut told = None;
    loop {
        // A read is begun again when something changes while it is under way.
        let now = loop {
            match select(pin!(calling(connection)), events.next()).await {
                Either::Left((now, _)) => break now,
                Either::Right((Some(()), _)) => {}
                Either::Right((None, _)) => return Ok(()),
            }
        };
        if told != Some(now) {
            told = Some(now);
            changed(now);
        }
        if events.next().await.is_none() {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use zbus::zvariant::Value;

    use super::*;

    #[test]
    fn a_call_takes_the_microphone_from_dialling_until_it_ends_but_not_ringing_here() {
        let taking: Vec<i32> = (0..=7).filter(|&state| takes_microphone(state)).collect();
        assert_eq!(taking, [1, 2, 4, 5]);
    }

    #[test]
    fn the_calls_of_every_modem_that_makes_them_are_listed() {
        let path = |path: &str| OwnedObjectPath::try_from(path).expect("an object path");
        let voice = |calls: &[&str]| {
            let calls: Vec<OwnedObjectPath> = calls.iter().map(|call| path(call)).collect();
            HashMap::from([(
                VOICE.to_owned(),
                HashMap::from([(
                    "Calls".to_owned(),
                    OwnedValue::try_from(Value::from(calls)).expect("an owned value"),
                )]),
            )])
        };
        let objects: ManagedObjects = HashMap::from([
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
