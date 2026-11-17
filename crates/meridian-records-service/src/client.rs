//! Calls the records make to other services on the session bus.

use std::time::Duration;

use serde::{Serialize, de::DeserializeOwned};
use zbus::{
    Connection,
    zvariant::{DynamicType, Type},
};

use crate::net;

const ANSWER_WITHIN: Duration = Duration::from_secs(25);

/// Calls `interface`.`method` of `destination` at `path`, waiting at most
/// `within`, or for as long as it takes for none.
pub async fn call<R: DeserializeOwned + Type>(
    bus: &Connection,
    (destination, path, interface): (&str, &str, &str),
    method: &str,
    body: &(impl Serialize + DynamicType),
    within: Option<Duration>,
) -> zbus::Result<R> {
    let calling = bus.call_method(Some(destination), path, Some(interface), method, body);
    let reply = match within {
        Some(within) => net::in_time(within, calling).await.ok_or_else(|| {
            zbus::Error::Failure(format!("{destination} did not answer {method} in time"))
        })??,
        None => calling.await?,
    };
    reply.body().deserialize()
}

/// [`call`] within the time an ordinary call has.
pub async fn ask<R: DeserializeOwned + Type>(
    bus: &Connection,
    at: (&str, &str, &str),
    method: &str,
    body: &(impl Serialize + DynamicType),
) -> zbus::Result<R> {
    call(bus, at, method, body, Some(ANSWER_WITHIN)).await
}
