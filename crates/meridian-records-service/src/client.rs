//! Calls the records make to other services on the session bus, and the
//! signals they follow there.

use std::time::Duration;

use futures_util::{Stream, StreamExt};
use serde::{Serialize, de::DeserializeOwned};
use zbus::{
    Connection, MatchRule, Message, MessageStream,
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

/// The signals `member` of `interface` that `sender` sends from `path`,
/// any member for none; listened for once this is ready.
pub async fn signals(
    bus: &Connection,
    (sender, path, interface): (Option<&str>, &str, &str),
    member: Option<&str>,
) -> zbus::Result<impl Stream<Item = Message> + use<>> {
    let mut rule = MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .path(path)?
        .interface(interface)?;
    if let Some(sender) = sender {
        rule = rule.sender(sender)?;
    }
    if let Some(member) = member {
        rule = rule.member(member)?;
    }
    let stream = MessageStream::for_match_rule(rule.build(), bus, None).await?;
    Ok(stream.filter_map(|message| std::future::ready(message.ok())))
}

/// What `message` carries, as `T`.
pub fn body<T: DeserializeOwned + Type>(message: &Message) -> Option<T> {
    message.body().deserialize().ok()
}
