//! What the daemon tells the user: notifications on behalf of the Dialer
//! and Messages, whose buttons it answers itself, and those apps brought up
//! through `org.freedesktop.Application`, D-Bus starting them as needed, so
//! that they never run as part of the daemon.

use std::collections::HashMap;

use futures_util::StreamExt;
use meridian_loop::Task;
use zbus::{Connection, zvariant::Value};

const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
const NOTIFICATIONS_PATH: &str = "/org/freedesktop/Notifications";
const APPLICATION: &str = "org.freedesktop.Application";
pub const DIALER: &str = "org.meridian.Dialer";
pub const MESSAGES: &str = "org.meridian.Messages";

/// A notification to send.
pub struct Notice<'a> {
    /// The app it is told for, by its app id.
    pub app: &'a str,
    pub app_name: &'a str,
    pub icon: &'a str,
    pub summary: &'a str,
    pub body: &'a str,
    pub category: &'a str,
    /// Pairs of key and label.
    pub actions: &'a [(&'a str, &'a str)],
    /// A call ringing: it stays until acted on, rings through Do Not
    /// Disturb, and makes no sound of its own, the ring being the sound.
    pub ringing: bool,
}

/// Sends `notice` in place of the notification `replaces` (0 for none),
/// its body shown as written: its id, none when it could not be sent.
pub async fn notify(bus: &Connection, notice: &Notice<'_>, replaces: u32) -> Option<u32> {
    let mut hints: HashMap<&str, Value<'_>> = HashMap::from([
        ("desktop-entry", Value::from(notice.app)),
        ("category", Value::from(notice.category)),
    ]);
    if notice.ringing {
        hints.insert("urgency", Value::from(2u8));
        hints.insert("resident", Value::from(true));
        hints.insert("suppress-sound", Value::from(true));
    }
    let actions: Vec<&str> = notice
        .actions
        .iter()
        .flat_map(|(key, label)| [*key, *label])
        .collect();
    let expires: i32 = if notice.ringing { 0 } else { -1 };
    let body = (
        notice.app_name,
        replaces,
        notice.icon,
        notice.summary,
        meridian_loop::bus::markup_escaped(notice.body),
        actions,
        hints,
        expires,
    );
    bus.call_method(
        Some(NOTIFICATIONS),
        NOTIFICATIONS_PATH,
        Some(NOTIFICATIONS),
        "Notify",
        &body,
    )
    .await
    .and_then(|reply| reply.body().deserialize::<(u32,)>())
    .inspect_err(|error| tracing::warn!("cannot tell {}: {error}", notice.summary))
    .ok()
    .map(|(id,)| id)
}

pub fn close(bus: &Connection, id: u32) {
    let bus = bus.clone();
    meridian_loop::spawn(async move {
        let closed = bus
            .call_method(
                Some(NOTIFICATIONS),
                NOTIFICATIONS_PATH,
                Some(NOTIFICATIONS),
                "CloseNotification",
                &(id,),
            )
            .await;
        if let Err(error) = closed {
            tracing::debug!("notification {id} did not close: {error}");
        }
    });
}

/// Calls `invoked` with a notification's id and the key of its action
/// each time one is acted on, for as long as the task is kept.
pub fn on_action(bus: &Connection, invoked: impl Fn(u32, String) + 'static) -> Task {
    let bus = bus.clone();
    Task::start(async move {
        let told = meridian_loop::bus::signals(
            &bus,
            (Some(NOTIFICATIONS), NOTIFICATIONS_PATH, NOTIFICATIONS),
            Some("ActionInvoked"),
        )
        .await;
        match told {
            Ok(told) => {
                let mut told = std::pin::pin!(told);
                while let Some(signal) = told.next().await {
                    if let Some((id, action)) = meridian_loop::bus::body::<(u32, String)>(&signal) {
                        invoked(id, action);
                    }
                }
            }
            Err(error) => tracing::warn!("notifications are not followed: {error}"),
        }
    })
}

fn app_path(app: &str) -> String {
    format!("/{}", app.replace('.', "/").replace('-', "_"))
}

/// Brings up the app `app`, D-Bus starting it if it does not run.
pub fn activate(bus: &Connection, app: &str) {
    let none: HashMap<&str, Value<'_>> = HashMap::new();
    ask(bus, app, "Activate", (none,));
}

/// Asks the app `app` for its action `action` with `target`, D-Bus
/// starting it if it does not run.
pub fn activate_action(bus: &Connection, app: &str, action: &str, target: Value<'static>) {
    let none: HashMap<&'static str, Value<'static>> = HashMap::new();
    ask(
        bus,
        app,
        "ActivateAction",
        (action.to_owned(), vec![target], none),
    );
}

fn ask<B>(bus: &Connection, app: &str, method: &'static str, body: B)
where
    B: serde::Serialize + zbus::zvariant::DynamicType + 'static,
{
    let (bus, app) = (bus.clone(), app.to_owned());
    meridian_loop::spawn(async move {
        let answer = bus
            .call_method(
                Some(app.as_str()),
                app_path(&app).as_str(),
                Some(APPLICATION),
                method,
                &body,
            )
            .await;
        if let Err(error) = answer {
            tracing::warn!("cannot bring up {app} {method}: {error}");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::app_path;

    #[test]
    fn an_app_is_asked_at_the_path_its_id_names() {
        assert_eq!(app_path("org.meridian.Dialer"), "/org/meridian/Dialer");
        assert_eq!(app_path("org.example.my-app"), "/org/example/my_app");
    }
}
