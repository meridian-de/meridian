//! Whether the session is locked, as logind's hint for the user's session
//! tells: locked, the lock screen draws a call itself; unlocked, the Dialer
//! is brought up for it.

use std::collections::HashMap;

use futures_util::StreamExt;
use meridian_loop::Task;
use zbus::{
    Connection,
    zvariant::{OwnedObjectPath, OwnedValue},
};

const LOGIND: &str = "org.freedesktop.login1";
const MANAGER_PATH: &str = "/org/freedesktop/login1";
const MANAGER: &str = "org.freedesktop.login1.Manager";
const SESSION: &str = "org.freedesktop.login1.Session";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

/// Calls `changed` with whether the session is locked once that is read
/// and each time it changes, for as long as the task is kept; never
/// without logind or a session.
pub fn follow(bus: &Connection, changed: impl Fn(bool) + 'static) -> Task {
    let bus = bus.clone();
    Task::start(async move {
        // "auto" is the caller's own session, or the user's graphical one
        // for a process started outside any, as a user unit is.
        let session = bus
            .call_method(
                Some(LOGIND),
                MANAGER_PATH,
                Some(MANAGER),
                "GetSession",
                &("auto",),
            )
            .await
            .and_then(|reply| reply.body().deserialize::<(OwnedObjectPath,)>());
        let session = match session {
            Ok((session,)) => session,
            Err(error) => {
                tracing::info!("no login session to follow the lock of: {error}");
                return;
            }
        };
        let told = meridian_loop::bus::signals(
            &bus,
            (Some(LOGIND), session.as_str(), PROPERTIES),
            Some("PropertiesChanged"),
        )
        .await;
        let told = match told {
            Ok(told) => told,
            Err(error) => {
                tracing::warn!("the lock is not followed: {error}");
                return;
            }
        };
        if let Some(locked) = hint(&bus, &session).await {
            changed(locked);
        }
        let mut told = std::pin::pin!(told);
        while let Some(signal) = told.next().await {
            type Changed = (String, HashMap<String, OwnedValue>, Vec<String>);
            let Some((interface, values, invalidated)) =
                meridian_loop::bus::body::<Changed>(&signal)
            else {
                continue;
            };
            if interface != SESSION {
                continue;
            }
            if let Some(locked) = values
                .get("LockedHint")
                .and_then(|locked| locked.downcast_ref::<bool>().ok())
            {
                changed(locked);
            } else if invalidated.iter().any(|name| name == "LockedHint")
                && let Some(locked) = hint(&bus, &session).await
            {
                changed(locked);
            }
        }
    })
}

async fn hint(bus: &Connection, session: &OwnedObjectPath) -> Option<bool> {
    let reply = bus
        .call_method(
            Some(LOGIND),
            session.as_str(),
            Some(PROPERTIES),
            "Get",
            &(SESSION, "LockedHint"),
        )
        .await
        .ok()?;
    let (hint,): (OwnedValue,) = reply.body().deserialize().ok()?;
    hint.downcast_ref::<bool>().ok()
}
