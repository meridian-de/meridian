//! Posting notifications through the notification server, and hearing
//! what is done with them.

use std::collections::HashMap;

use futures_util::{Stream, StreamExt};
use zbus::zvariant::Value;

pub const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
pub const NOTIFICATIONS_PATH: &str = "/org/freedesktop/Notifications";

/// A notification to post.
pub struct Notice<'a> {
    pub app: &'a str,
    /// The notification it takes the place of, or 0.
    pub replaces: u32,
    pub icon: &'a str,
    pub summary: &'a str,
    pub body: &'a str,
    /// Each action's key followed by its label.
    pub actions: &'a [&'a str],
    pub hints: HashMap<&'a str, Value<'a>>,
}

/// Posts `notice`, its body shown as written, giving the id it is shown
/// as.
pub async fn post(notice: Notice<'_>) -> zbus::Result<u32> {
    let Notice {
        app,
        replaces,
        icon,
        summary,
        body,
        actions,
        hints,
    } = notice;
    let (id,) = meridian_loop::bus::session()
        .await?
        .call_method(
            Some(NOTIFICATIONS),
            NOTIFICATIONS_PATH,
            Some(NOTIFICATIONS),
            "Notify",
            &(
                app,
                replaces,
                icon,
                summary,
                meridian_loop::bus::markup_escaped(body),
                actions,
                hints,
                -1_i32,
            ),
        )
        .await?
        .body()
        .deserialize()?;
    Ok(id)
}

/// Takes the notification `id` away.
pub async fn close(id: u32) -> zbus::Result<()> {
    meridian_loop::bus::session()
        .await?
        .call_method(
            Some(NOTIFICATIONS),
            NOTIFICATIONS_PATH,
            Some(NOTIFICATIONS),
            "CloseNotification",
            &(id,),
        )
        .await?;
    Ok(())
}

/// What was done with a notification.
pub enum Event {
    /// Its action of this key was chosen.
    Invoked(u32, String),
    Closed(u32),
}

/// What is done with notifications from now on, posted by anyone: each
/// is told apart by its id.
pub async fn follow() -> zbus::Result<impl Stream<Item = Event> + use<>> {
    let bus = meridian_loop::bus::session().await?;
    let names = (Some(NOTIFICATIONS), NOTIFICATIONS_PATH, NOTIFICATIONS);
    let signals = meridian_loop::bus::signals(&bus, names, None).await?;
    Ok(signals.filter_map(|signal| {
        let header = signal.header();
        let heard = match header.member().map(zbus::names::MemberName::as_str) {
            Some("ActionInvoked") => meridian_loop::bus::body::<(u32, String)>(&signal)
                .map(|(id, action)| Event::Invoked(id, action)),
            Some("NotificationClosed") => {
                meridian_loop::bus::body::<(u32, u32)>(&signal).map(|(id, _)| Event::Closed(id))
            }
            _ => None,
        };
        std::future::ready(heard)
    }))
}
