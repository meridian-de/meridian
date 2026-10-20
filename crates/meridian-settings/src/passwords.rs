//! The keyrings and what they keep: each keyring to lock, unlock or give a
//! new password, the passwords saved in the login keyring to delete, and
//! the ssh keys with whether each is unlocked. A saved secret is never read
//! here; reading one is for the app that saved it.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    time::Duration,
};

use gio::prelude::*;
use glib::{Variant, variant::ObjectPath};
use meridian_i18n::{gettext, gettext_f};
use meridian_toolkit::{
    Align, Sender, View, action_row, boxed_list, label, preferences_group,
    style::{DIM, Style},
};

use crate::{privacy::Message, rows::row_button, window::Message as Shown};

const SECRETS: &str = "org.freedesktop.secrets";
const SERVICE_PATH: &str = "/org/freedesktop/secrets";
const SERVICE: &str = "org.freedesktop.Secret.Service";
const COLLECTION: &str = "org.freedesktop.Secret.Collection";
const ITEM: &str = "org.freedesktop.Secret.Item";
const PROMPT: &str = "org.freedesktop.Secret.Prompt";
const LOGIN: &str = "/org/freedesktop/secrets/collection/login";
const SESSION: &str = "/org/freedesktop/secrets/collection/session";
const KEYRING_PATH: &str = "/org/meridian/Keyring";
const KEYRING: &str = "org.meridian.Keyring1";
const APP_SECRET: &str = "org.freedesktop.impl.portal.Secret";

type Properties = HashMap<String, Variant>;

#[derive(Debug, Clone)]
pub struct Keyring {
    pub path: String,
    pub label: String,
    pub locked: bool,
}

#[derive(Debug, Clone)]
pub struct Saved {
    pub path: String,
    pub label: String,
    pub app: String,
    pub modified: u64,
    /// A sandboxed app's own secret, which the passwords it keeps itself
    /// are locked with.
    pub app_secret: bool,
}

#[derive(Debug, Clone)]
pub struct SshKey {
    pub path: String,
    pub name: String,
    pub loaded: bool,
}

/// What the keyrings hold, as last read.
#[derive(Debug, Clone, Default)]
pub struct Read {
    pub keyrings: Vec<Keyring>,
    /// None while the login keyring is locked or there is none.
    pub saved: Option<Vec<Saved>>,
    /// Whether the login keyring is locked, none while there is none.
    pub login_locked: Option<bool>,
    pub keys: Vec<SshKey>,
}

/// Follows the keyrings, telling the page what they hold as it changes.
pub struct Passwords {
    connection: gio::DBusConnection,
    sender: Sender<Shown>,
    /// Counts readings, so that only the latest is told.
    reading: Cell<u64>,
    due: Cell<bool>,
    subscriptions: RefCell<Vec<gio::SignalSubscription>>,
}

/// Starts following the keyrings once the session bus is there.
pub fn follow(sender: &Sender<Shown>) {
    let sender = sender.clone();
    glib::spawn_future_local(async move {
        let connection = match gio::bus_get_future(gio::BusType::Session).await {
            Ok(connection) => connection,
            Err(error) => {
                tracing::warn!("no session bus to read the keyrings from: {error}");
                return;
            }
        };
        let passwords = Rc::new(Passwords {
            connection: connection.clone(),
            sender: sender.clone(),
            reading: Cell::new(0),
            due: Cell::new(false),
            subscriptions: RefCell::default(),
        });
        // Whatever the keyring says changed, and the keyring coming or going.
        for (from, interface) in [
            (Some(SECRETS), None),
            (Some("org.freedesktop.DBus"), Some("org.freedesktop.DBus")),
        ] {
            let changed = Rc::downgrade(&passwords);
            let subscription = connection.subscribe_to_signal(
                from,
                interface,
                None,
                None,
                interface.map(|_| SECRETS),
                gio::DBusSignalFlags::NONE,
                move |_| {
                    if let Some(changed) = changed.upgrade() {
                        changed.show_soon();
                    }
                },
            );
            passwords.subscriptions.borrow_mut().push(subscription);
        }
        passwords.show();
        sender.send(Shown::Privacy(Message::Passwords(Rc::clone(&passwords))));
    });
}

impl std::fmt::Debug for Passwords {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Passwords").finish_non_exhaustive()
    }
}

impl Passwords {
    fn show_soon(self: &Rc<Self>) {
        if self.due.replace(true) {
            return;
        }
        let passwords = Rc::clone(self);
        glib::timeout_add_local_once(Duration::from_millis(100), move || {
            passwords.due.set(false);
            passwords.show();
        });
    }

    fn show(self: &Rc<Self>) {
        let reading = self.reading.get() + 1;
        self.reading.set(reading);
        let passwords = Rc::clone(self);
        glib::spawn_future_local(async move {
            let keyrings = passwords.read_keyrings().await;
            let login = keyrings.iter().find(|keyring| keyring.path == LOGIN);
            let saved = match login {
                Some(login) if !login.locked => Some(passwords.read_saved().await),
                _ => None,
            };
            let login_locked = login.map(|login| login.locked);
            let keys = passwords.read_keys().await;
            if passwords.reading.get() == reading {
                passwords
                    .sender
                    .send(Shown::Privacy(Message::Keyrings(Rc::new(Read {
                        keyrings,
                        saved,
                        login_locked,
                        keys,
                    }))));
            }
        });
    }

    async fn call(
        &self,
        path: &str,
        interface: &str,
        method: &str,
        parameters: Variant,
    ) -> Option<Variant> {
        self.connection
            .call_future(
                Some(SECRETS),
                path,
                interface,
                method,
                Some(&parameters),
                None,
                gio::DBusCallFlags::NONE,
                -1,
            )
            .await
            .inspect_err(|error| tracing::debug!("{interface}.{method} at {path}: {error}"))
            .ok()
    }

    async fn properties(&self, path: &str, interface: &str) -> Properties {
        self.call(
            path,
            "org.freedesktop.DBus.Properties",
            "GetAll",
            (interface,).to_variant(),
        )
        .await
        .and_then(|reply| reply.child_value(0).get())
        .unwrap_or_default()
    }

    async fn read_keyrings(&self) -> Vec<Keyring> {
        let paths: Vec<ObjectPath> = self
            .properties(SERVICE_PATH, SERVICE)
            .await
            .get("Collections")
            .and_then(Variant::get)
            .unwrap_or_default();
        let mut keyrings = Vec::new();
        for path in paths.iter().filter(|path| path.as_str() != SESSION) {
            let properties = self.properties(path.as_str(), COLLECTION).await;
            keyrings.push(Keyring {
                path: path.as_str().to_owned(),
                label: get(&properties, "Label").unwrap_or_default(),
                locked: get(&properties, "Locked").unwrap_or(true),
            });
        }
        keyrings
            .sort_by_cached_key(|keyring| (keyring.path != LOGIN, keyring.label.to_lowercase()));
        keyrings
    }

    async fn read_saved(&self) -> Vec<Saved> {
        let paths: Vec<ObjectPath> = self
            .properties(LOGIN, COLLECTION)
            .await
            .get("Items")
            .and_then(Variant::get)
            .unwrap_or_default();
        let mut saved = Vec::new();
        for path in &paths {
            let properties = self.properties(path.as_str(), ITEM).await;
            let attributes: HashMap<String, String> =
                get(&properties, "Attributes").unwrap_or_default();
            saved.push(Saved {
                path: path.as_str().to_owned(),
                label: get(&properties, "Label").unwrap_or_default(),
                app: app_of(&attributes),
                modified: get(&properties, "Modified").unwrap_or_default(),
                app_secret: attributes.get("xdg:schema").map(String::as_str) == Some(APP_SECRET),
            });
        }
        saved.sort_by_cached_key(|saved| saved.label.to_lowercase());
        saved
    }

    async fn read_keys(&self) -> Vec<SshKey> {
        self.call(KEYRING_PATH, KEYRING, "SshKeys", ().to_variant())
            .await
            .and_then(|reply| reply.child_value(0).get::<Vec<(String, String, bool)>>())
            .unwrap_or_default()
            .into_iter()
            .map(|(path, name, loaded)| SshKey { path, name, loaded })
            .collect()
    }

    /// Calls `method` of the service, and runs the prompt it answers with.
    pub fn ask(self: &Rc<Self>, interface: &str, method: &str, parameters: Variant) {
        self.ask_at(SERVICE_PATH, interface, method, parameters);
    }

    pub fn ask_at(self: &Rc<Self>, path: &str, interface: &str, method: &str, parameters: Variant) {
        let passwords = Rc::clone(self);
        let (path, interface, method) = (path.to_owned(), interface.to_owned(), method.to_owned());
        glib::spawn_future_local(async move {
            let reply = passwords
                .connection
                .call_future(
                    Some(SECRETS),
                    &path,
                    &interface,
                    &method,
                    Some(&parameters),
                    None,
                    gio::DBusCallFlags::NONE,
                    -1,
                )
                .await;
            let reply = match reply {
                Ok(reply) => reply,
                Err(mut error) => {
                    tracing::warn!("{interface}.{method} at {path}: {error}");
                    gio::DBusError::strip_remote_error(&mut error);
                    passwords
                        .sender
                        .send(Shown::Privacy(Message::Failed(error.message().to_owned())));
                    passwords.show();
                    return;
                }
            };
            // Each answers with a prompt last, "/" when it needs none.
            let prompt = reply
                .iter()
                .last()
                .and_then(|prompt| prompt.get::<ObjectPath>())
                .filter(|prompt| prompt.as_str() != "/");
            if let Some(prompt) = prompt {
                passwords
                    .call(prompt.as_str(), PROMPT, "Prompt", ("",).to_variant())
                    .await;
            }
            passwords.show();
        });
    }

    pub fn lock(self: &Rc<Self>, keyring: &str, locked: bool) {
        let method = if locked { "Unlock" } else { "Lock" };
        self.ask(SERVICE, method, (vec![object_path(keyring)],).to_variant());
    }

    pub fn change(self: &Rc<Self>, keyring: &str) {
        self.ask(SERVICE, "ChangeLock", (object_path(keyring),).to_variant());
    }

    pub fn delete(self: &Rc<Self>, item: &str) {
        self.ask_at(item, ITEM, "Delete", ().to_variant());
    }

    pub fn lock_key(self: &Rc<Self>, key: &str) {
        self.ask_at(KEYRING_PATH, KEYRING, "LockSshKey", (key,).to_variant());
    }
}

/// The keyrings, the passwords saved in the login keyring and the ssh
/// keys, as groups of the page.
#[expect(clippy::too_many_lines, reason = "a row for each setting it shows")]
pub fn groups(style: &Style, read: &Read) -> Vec<View<Shown>> {
    let keyrings: Vec<View<Shown>> = read
        .keyrings
        .iter()
        .map(|keyring| {
            let (icon, tooltip) = if keyring.locked {
                ("changes-allow-symbolic", gettext("Unlock"))
            } else {
                ("changes-prevent-symbolic", gettext("Lock"))
            };
            action_row(
                style,
                keyring.label.clone(),
                if keyring.locked {
                    gettext("Locked")
                } else {
                    gettext("Unlocked")
                },
                [],
                [
                    row_button(
                        icon,
                        &tooltip,
                        Shown::Privacy(Message::Lock(keyring.path.clone(), keyring.locked)),
                    ),
                    row_button(
                        "document-edit-symbolic",
                        &gettext("Change Password"),
                        Shown::Privacy(Message::ChangePassword(keyring.path.clone())),
                    ),
                ],
                None,
            )
            .key(keyring.path.clone())
        })
        .collect();
    let mut groups = vec![
        preferences_group(
            gettext("Keyrings"),
            gettext(
                "Each keyring keeps its passwords under a password of its own. The login keyring opens when you log in.",
            ),
            None,
            (!keyrings.is_empty()).then(|| boxed_list(style, false, None, keyrings)),
        )
        .key("keyrings"),
    ];
    let description = match (&read.saved, read.login_locked) {
        (_, None) => gettext("There is no login keyring yet."),
        (_, Some(true)) | (None, _) => {
            gettext("The login keyring is locked. Unlock it to see the passwords in it.")
        }
        (Some(saved), Some(false)) if saved.is_empty() => {
            gettext("No app has saved a password yet.")
        }
        (Some(_), Some(false)) => gettext(
            "Passwords that apps saved in the login keyring. Delete one and the app asks for it again.",
        ),
    };
    let saved: Vec<View<Shown>> = read
        .saved
        .iter()
        .flatten()
        .map(|saved| saved_row(style, saved))
        .collect();
    groups.push(
        preferences_group(
            gettext("Saved Passwords"),
            description,
            None,
            (!saved.is_empty()).then(|| boxed_list(style, false, None, saved)),
        )
        .key("saved"),
    );
    if !read.keys.is_empty() {
        let keys = read.keys.iter().map(|key| {
            let mut suffixes = vec![
                label(if key.loaded {
                    gettext("Unlocked")
                } else {
                    gettext("Locked")
                })
                .opacity(DIM)
                .align(Align::End, Align::Center),
            ];
            if key.loaded {
                suffixes.push(row_button(
                    "changes-prevent-symbolic",
                    &gettext("Lock"),
                    Shown::Privacy(Message::LockKey(key.path.clone())),
                ));
            }
            action_row(
                style,
                key.name.clone(),
                key.path.clone(),
                [],
                suffixes,
                None,
            )
            .key(key.path.clone())
        });
        groups.push(
            preferences_group(
                gettext("SSH Keys"),
                gettext(
                    "The keys in your .ssh folder. Each is unlocked the first time ssh uses it, and stays unlocked until you log out or lock it here.",
                ),
                None,
                [boxed_list(style, false, None, keys)],
            )
            .key("keys"),
        );
    }
    groups
}

fn saved_row(style: &Style, saved: &Saved) -> View<Shown> {
    let date = glib::DateTime::from_unix_local(i64::try_from(saved.modified).unwrap_or(0))
        .and_then(|date| date.format("%x"))
        .map(|date| date.to_string())
        .unwrap_or_default();
    let subtitle = match (saved.app.is_empty(), date.is_empty()) {
        (false, false) => format!("{} · {date}", saved.app),
        (false, true) => saved.app.clone(),
        (true, _) => date,
    };
    let warning = if saved.app_secret {
        gettext_f(
            "{app} locks the passwords it keeps itself with it. They can no longer be read, \
             and {app} starts over without them.",
            &[("app", &saved.app)],
        )
    } else {
        gettext("The app that saved it will ask for it again.")
    };
    action_row(
        style,
        saved.label.clone(),
        subtitle,
        [],
        [row_button(
            "user-trash-symbolic",
            &gettext("Delete"),
            Shown::Privacy(Message::AskDelete {
                path: saved.path.clone(),
                label: saved.label.clone(),
                warning,
            }),
        )],
        None,
    )
    .key(saved.path.clone())
}

fn app_of(attributes: &HashMap<String, String>) -> String {
    match attributes.get("xdg:schema").map(String::as_str) {
        Some("org.meridian.keyring.SshKey") => gettext("SSH key passphrase"),
        Some(APP_SECRET) => attributes
            .get("app_id")
            .map(|app_id| {
                gio_unix::DesktopAppInfo::new(&format!("{app_id}.desktop"))
                    .map_or_else(|| app_id.clone(), |info| info.display_name().to_string())
            })
            .unwrap_or_default(),
        schema => attributes
            .get("application")
            .cloned()
            .or_else(|| schema.map(ToOwned::to_owned))
            .unwrap_or_default(),
    }
}

fn get<T: glib::variant::FromVariant>(properties: &Properties, name: &str) -> Option<T> {
    properties.get(name)?.get()
}

fn object_path(path: &str) -> ObjectPath {
    ObjectPath::try_from(path).unwrap_or_else(|_| ObjectPath::try_from("/").expect("/ is a path"))
}
