//! What the daemon tells the user: notifications on behalf of the Dialer
//! and Messages, whose buttons it answers itself, and those apps brought up
//! through `org.freedesktop.Application`, D-Bus starting them as needed, so
//! that they never run as part of the daemon.

use std::collections::HashMap;

use glib::{Variant, variant::ToVariant};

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

/// Sends `notice` in place of the notification `replaces` (0 for none):
/// its id, none when it could not be sent.
pub async fn notify(bus: &gio::DBusConnection, notice: &Notice<'_>, replaces: u32) -> Option<u32> {
    let mut hints: HashMap<&str, Variant> = HashMap::from([
        ("desktop-entry", notice.app.to_variant()),
        ("category", notice.category.to_variant()),
    ]);
    if notice.ringing {
        hints.insert("urgency", 2u8.to_variant());
        hints.insert("resident", true.to_variant());
        hints.insert("suppress-sound", true.to_variant());
    }
    let actions: Vec<&str> = notice
        .actions
        .iter()
        .flat_map(|(key, label)| [*key, *label])
        .collect();
    let expires: i32 = if notice.ringing { 0 } else { -1 };
    let parameters = (
        notice.app_name,
        replaces,
        notice.icon,
        notice.summary,
        notice.body,
        actions,
        hints,
        expires,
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
    .inspect_err(|error| tracing::warn!("cannot tell {}: {error}", notice.summary))
    .ok()
    .and_then(|reply| reply.get::<(u32,)>())
    .map(|(id,)| id)
}

pub fn close(bus: &gio::DBusConnection, id: u32) {
    bus.call(
        Some(NOTIFICATIONS),
        NOTIFICATIONS_PATH,
        NOTIFICATIONS,
        "CloseNotification",
        Some(&(id,).to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        -1,
        gio::Cancellable::NONE,
        |_| {},
    );
}

/// Calls `invoked` with a notification's id and the key of its action
/// each time one is acted on.
pub fn on_action(
    bus: &gio::DBusConnection,
    invoked: impl Fn(u32, String) + 'static,
) -> gio::SignalSubscription {
    bus.subscribe_to_signal(
        None,
        Some(NOTIFICATIONS),
        Some("ActionInvoked"),
        Some(NOTIFICATIONS_PATH),
        None,
        gio::DBusSignalFlags::NONE,
        move |signal| {
            if let Some((id, action)) = signal.parameters.get::<(u32, String)>() {
                invoked(id, action);
            }
        },
    )
}

fn app_path(app: &str) -> String {
    format!("/{}", app.replace('.', "/").replace('-', "_"))
}

/// Brings up the app `app`, D-Bus starting it if it does not run.
pub fn activate(bus: &gio::DBusConnection, app: &str) {
    ask(
        bus,
        app,
        "Activate",
        &(HashMap::<&str, Variant>::new(),).to_variant(),
    );
}

/// Asks the app `app` for its action `action` with `target`, D-Bus
/// starting it if it does not run.
pub fn activate_action(bus: &gio::DBusConnection, app: &str, action: &str, target: &Variant) {
    let parameters = (
        action,
        vec![target.clone()],
        HashMap::<&str, Variant>::new(),
    )
        .to_variant();
    ask(bus, app, "ActivateAction", &parameters);
}

fn ask(bus: &gio::DBusConnection, app: &str, method: &str, parameters: &Variant) {
    let what = format!("{app} {method}");
    bus.call(
        Some(app),
        &app_path(app),
        APPLICATION,
        method,
        Some(parameters),
        None,
        gio::DBusCallFlags::NONE,
        -1,
        gio::Cancellable::NONE,
        move |answer| {
            if let Err(error) = answer {
                tracing::warn!("cannot bring up {what}: {error}");
            }
        },
    );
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
