//! Which sandboxed apps may use which kind of records. The user is asked
//! once an app and kind, through the session portal's access question, and
//! the answer is kept in the portal's permission store, where Settings
//! lists the apps let in to forget them.

use gio::{DBusConnection, prelude::*};
use glib::{Variant, VariantDict};
use meridian_records::{CALENDARS, CALLS, CONTACTS, MAIL, MESSAGES};

/// The permission store's table: one entry a kind, each app's answer in it.
pub const TABLE: &str = "meridian-records";

const STORE: &str = "org.freedesktop.impl.portal.PermissionStore";
const STORE_PATH: &str = "/org/freedesktop/impl/portal/PermissionStore";
const PORTAL: &str = "org.freedesktop.impl.portal.desktop.meridian";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const ACCESS: &str = "org.freedesktop.impl.portal.Access";
const YES: &str = "yes";
const NO: &str = "no";

/// What a sandboxed app is let use, each kind asked for on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Contacts,
    Calls,
    Messages,
    Mail,
    Calendars,
}

impl Kind {
    /// What the records' `interface` gives; none for accounts, which no
    /// sandboxed app is let use.
    pub fn of(interface: &str) -> Option<Self> {
        match interface {
            CONTACTS => Some(Self::Contacts),
            CALLS => Some(Self::Calls),
            MESSAGES => Some(Self::Messages),
            MAIL => Some(Self::Mail),
            CALENDARS => Some(Self::Calendars),
            _ => None,
        }
    }

    /// The kind's entry in the permission store.
    pub fn id(self) -> &'static str {
        match self {
            Self::Contacts => "contacts",
            Self::Calls => "calls",
            Self::Messages => "messages",
            Self::Mail => "mail",
            Self::Calendars => "calendars",
        }
    }

    fn of_id(id: &str) -> Option<Self> {
        [
            Self::Contacts,
            Self::Calls,
            Self::Messages,
            Self::Mail,
            Self::Calendars,
        ]
        .into_iter()
        .find(|kind| kind.id() == id)
    }

    fn question(self) -> (&'static str, &'static str, &'static str, &'static str) {
        match self {
            Self::Contacts => (
                "Contacts",
                "Allow access to your contacts?",
                "read and change your contacts",
                "x-office-address-book-symbolic",
            ),
            Self::Calls => (
                "Call History",
                "Allow access to your call history?",
                "read and change the calls made and taken",
                "call-start-symbolic",
            ),
            Self::Messages => (
                "Messages",
                "Allow access to your messages?",
                "read and change your text messages",
                "mail-unread-symbolic",
            ),
            Self::Mail => (
                "Mail",
                "Allow access to your mail?",
                "read, change and send your mail",
                "mail-unread-symbolic",
            ),
            Self::Calendars => (
                "Calendars",
                "Allow access to your calendars?",
                "read and change your calendars",
                "x-office-calendar-symbolic",
            ),
        }
    }
}

/// The answer kept for `app` and `kind`, if there is one.
pub async fn remembered(connection: &DBusConnection, app: &str, kind: Kind) -> Option<bool> {
    // An entry not written yet is an error, as is a store that is not there.
    let (apps, _) = connection
        .call_future(
            Some(STORE),
            STORE_PATH,
            STORE,
            "Lookup",
            Some(&(TABLE, kind.id()).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            -1,
        )
        .await
        .ok()?
        .get::<(std::collections::HashMap<String, Vec<String>>, Variant)>()?;
    answer_in(apps.get(app)?)
}

fn answer_in(permissions: &[String]) -> Option<bool> {
    if permissions.iter().any(|kept| kept == YES) {
        Some(true)
    } else if permissions.iter().any(|kept| kept == NO) {
        Some(false)
    } else {
        None
    }
}

/// Keeps `granted` as the answer for `app` and `kind`.
pub async fn remember(connection: &DBusConnection, app: &str, kind: Kind, granted: bool) {
    let permissions = [if granted { YES } else { NO }];
    if let Err(error) = connection
        .call_future(
            Some(STORE),
            STORE_PATH,
            STORE,
            "SetPermission",
            Some(&(TABLE, true, kind.id(), app, permissions.as_slice()).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            -1,
        )
        .await
    {
        tracing::warn!(
            "cannot keep the answer for {app} and {}: {error}",
            kind.id()
        );
    }
}

/// Asks the user whether `app` may use `kind`, as `handle` while it is
/// asked: whether it may, or none when the question was closed or could
/// not be asked.
pub async fn ask(connection: &DBusConnection, handle: &str, app: &str, kind: Kind) -> Option<bool> {
    let (title, subtitle, does, icon) = kind.question();
    let body = format!(
        "“{}” wants to {does}. The answer is kept until it is forgotten in \
         Settings, under Privacy.",
        app_name(app)
    );
    let options = VariantDict::new(None);
    options.insert("deny_label", "Don't Allow");
    options.insert("grant_label", "Allow");
    options.insert("icon", icon);
    let Ok(handle) = glib::variant::ObjectPath::try_from(handle.to_owned()) else {
        return None;
    };
    let parameters = (handle, app, "", title, subtitle, body, options).to_variant();
    // The question waits for the user as long as they take.
    let reply = connection
        .call_future(
            Some(PORTAL),
            PORTAL_PATH,
            ACCESS,
            "AccessDialog",
            Some(&parameters),
            None,
            gio::DBusCallFlags::NONE,
            i32::MAX,
        )
        .await;
    match reply.map(|reply| reply.get::<(u32, VariantDict)>()) {
        Ok(Some((0, _))) => Some(true),
        Ok(Some((1, _))) => Some(false),
        Ok(_) => None,
        Err(error) => {
            tracing::warn!("cannot ask whether {app} may use {}: {error}", kind.id());
            None
        }
    }
}

/// Calls `forgotten` with each kind whose answers change in the store.
pub fn follow(
    connection: &DBusConnection,
    forgotten: impl Fn(Kind) + 'static,
) -> gio::SignalSubscription {
    connection.subscribe_to_signal(
        Some(STORE),
        Some(STORE),
        Some("Changed"),
        Some(STORE_PATH),
        Some(TABLE),
        gio::DBusSignalFlags::NONE,
        move |signal| {
            if let Some(kind) = signal
                .parameters
                .try_child_value(1)
                .and_then(|id| id.get::<String>())
                .and_then(|id| Kind::of_id(&id))
            {
                forgotten(kind);
            }
        },
    )
}

fn app_name(app: &str) -> String {
    let entry = format!("{app}.desktop");
    gio::AppInfo::all()
        .into_iter()
        .find(|info| info.id().is_some_and(|id| id == entry))
        .map_or_else(|| app.to_owned(), |info| info.display_name().to_string())
}

#[cfg(test)]
mod tests {
    use super::{Kind, answer_in};

    #[test]
    fn each_interface_but_accounts_is_a_kind_with_its_own_entry() {
        for interface in [
            meridian_records::CONTACTS,
            meridian_records::CALLS,
            meridian_records::MESSAGES,
            meridian_records::MAIL,
            meridian_records::CALENDARS,
        ] {
            let kind = Kind::of(interface).unwrap();
            assert_eq!(Kind::of_id(kind.id()), Some(kind));
        }
        assert_eq!(Kind::of(meridian_records::ACCOUNTS), None);
    }

    #[test]
    fn an_answer_is_yes_or_no_and_anything_else_none() {
        assert_eq!(answer_in(&["yes".to_owned()]), Some(true));
        assert_eq!(answer_in(&["no".to_owned()]), Some(false));
        assert_eq!(answer_in(&["maybe".to_owned()]), None);
    }
}
