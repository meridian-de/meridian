//! New mail told as notifications for the Mail app, which the service
//! answers itself: acted on, one opens its message in the app through
//! `org.freedesktop.Application`, D-Bus starting the app as needed.

use std::collections::HashMap;

use futures_util::StreamExt;
use meridian_loop::Task;
use zbus::{Connection, zvariant::Value};

use crate::client;

const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
const NOTIFICATIONS_PATH: &str = "/org/freedesktop/Notifications";
const MAIL_APP: &str = "org.meridian.Mail";
const MAIL_APP_PATH: &str = "/org/meridian/Mail";
const APPLICATION: &str = "org.freedesktop.Application";
const OPEN_MAIL: &str = "open-mail";

/// Tells of new mail from `sender` about `subject`, shown as written: the
/// notification's id, none when it could not be sent.
pub async fn notify(bus: &Connection, sender: &str, subject: &str) -> Option<u32> {
    let hints: HashMap<&str, Value<'_>> = HashMap::from([
        ("desktop-entry", Value::from(MAIL_APP)),
        ("category", Value::from("email.arrived")),
    ]);
    let body = (
        "Mail",
        0u32,
        "mail-unread-symbolic",
        sender,
        meridian_loop::bus::markup_escaped(subject),
        vec!["default", "Open"],
        hints,
        -1i32,
    );
    client::ask::<(u32,)>(
        bus,
        (NOTIFICATIONS, NOTIFICATIONS_PATH, NOTIFICATIONS),
        "Notify",
        &body,
    )
    .await
    .inspect_err(|error| tracing::warn!("cannot tell of mail from {sender}: {error}"))
    .ok()
    .map(|(id,)| id)
}

/// Calls `follow` with a notification's id, and whether it was acted on,
/// each time one is acted on or closed, for as long as the task is kept.
pub fn follow(bus: &Connection, follow: impl Fn(u32, bool) + 'static) -> Task {
    let bus = bus.clone();
    Task::start(async move {
        let told = meridian_loop::bus::signals(
            &bus,
            (Some(NOTIFICATIONS), NOTIFICATIONS_PATH, NOTIFICATIONS),
            None,
        )
        .await;
        let told = match told {
            Ok(told) => told,
            Err(error) => {
                tracing::warn!("notifications are not followed: {error}");
                return;
            }
        };
        let mut told = std::pin::pin!(told);
        while let Some(signal) = told.next().await {
            let member = signal.header().member().map(ToString::to_string);
            match member.as_deref() {
                Some("ActionInvoked") => {
                    if let Some((id, _)) = meridian_loop::bus::body::<(u32, String)>(&signal) {
                        follow(id, true);
                    }
                }
                Some("NotificationClosed") => {
                    if let Some((id, _)) = meridian_loop::bus::body::<(u32, u32)>(&signal) {
                        follow(id, false);
                    }
                }
                _ => {}
            }
        }
    })
}

/// Opens the message `mail` in the Mail app, or the app alone for none,
/// bringing its window forward.
pub fn open_mail(bus: &Connection, mail: Option<i64>) {
    let bus = bus.clone();
    meridian_loop::spawn(async move {
        let none: HashMap<&str, Value<'_>> = HashMap::new();
        let at = (MAIL_APP, MAIL_APP_PATH, APPLICATION);
        // The message is open before the window comes forward.
        if let Some(mail) = mail {
            let opened = (OPEN_MAIL, vec![Value::from(mail)], none.clone());
            if let Err(error) = client::ask::<()>(&bus, at, "ActivateAction", &opened).await {
                tracing::warn!("cannot open the Mail app: {error}");
            }
        }
        if let Err(error) = client::ask::<()>(&bus, at, "Activate", &(none,)).await {
            tracing::warn!("cannot open the Mail app: {error}");
        }
    });
}
