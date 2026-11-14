//! New mail told as notifications for the Mail app, which the service
//! answers itself: acted on, one opens its message in the app through
//! `org.freedesktop.Application`, D-Bus starting the app as needed.

use std::collections::HashMap;

use glib::{Variant, variant::ToVariant};

const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
const NOTIFICATIONS_PATH: &str = "/org/freedesktop/Notifications";
const MAIL_APP: &str = "org.meridian.Mail";
const MAIL_APP_PATH: &str = "/org/meridian/Mail";
const OPEN_MAIL: &str = "open-mail";

/// Tells of new mail from `sender` about `subject`: the notification's id,
/// none when it could not be sent.
pub async fn notify(bus: &gio::DBusConnection, sender: &str, subject: &str) -> Option<u32> {
    let hints: HashMap<&str, Variant> = HashMap::from([
        ("desktop-entry", MAIL_APP.to_variant()),
        ("category", "email.arrived".to_variant()),
    ]);
    let parameters = (
        "Mail",
        0u32,
        "mail-unread-symbolic",
        sender,
        subject,
        vec!["default", "Open"],
        hints,
        -1i32,
    )
        .to_variant();
    bus.call_future(
        Some(NOTIFICATIONS),
        NOTIFICATIONS_PATH,
        NOTIFICATIONS,
        "Notify",
        Some(&parameters),
        None,
        gio::DBusCallFlags::NONE,
        -1,
    )
    .await
    .inspect_err(|error| tracing::warn!("cannot tell of mail from {sender}: {error}"))
    .ok()
    .and_then(|reply| reply.get::<(u32,)>())
    .map(|(id,)| id)
}

/// Calls `follow` with a notification's id, and whether it was acted on,
/// each time one is acted on or closed.
pub fn follow(
    bus: &gio::DBusConnection,
    follow: impl Fn(u32, bool) + 'static,
) -> gio::SignalSubscription {
    bus.subscribe_to_signal(
        None,
        Some(NOTIFICATIONS),
        None,
        Some(NOTIFICATIONS_PATH),
        None,
        gio::DBusSignalFlags::NONE,
        move |signal| match signal.signal_name {
            "ActionInvoked" => {
                if let Some((id, _)) = signal.parameters.get::<(u32, String)>() {
                    follow(id, true);
                }
            }
            "NotificationClosed" => {
                if let Some((id, _)) = signal.parameters.get::<(u32, u32)>() {
                    follow(id, false);
                }
            }
            _ => {}
        },
    )
}

/// Opens the message `mail` in the Mail app, or the app alone for none,
/// bringing its window forward.
pub fn open_mail(bus: &gio::DBusConnection, mail: Option<i64>) {
    if let Some(mail) = mail {
        let opened = (
            OPEN_MAIL,
            vec![mail.to_variant()],
            HashMap::<&str, Variant>::new(),
        )
            .to_variant();
        application(bus, "ActivateAction", &opened);
    }
    // Calls on one connection arrive in order: the message is open as the
    // window comes forward.
    application(
        bus,
        "Activate",
        &(HashMap::<&str, Variant>::new(),).to_variant(),
    );
}

fn application(bus: &gio::DBusConnection, method: &str, parameters: &Variant) {
    bus.call(
        Some(MAIL_APP),
        MAIL_APP_PATH,
        "org.freedesktop.Application",
        method,
        Some(parameters),
        None,
        gio::DBusCallFlags::NONE,
        -1,
        gio::Cancellable::NONE,
        |answer| {
            if let Err(error) = answer {
                tracing::warn!("cannot open the Mail app: {error}");
            }
        },
    );
}
