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

use futures_util::StreamExt;
use gio::prelude::AppInfoExt;
use meridian_i18n::{gettext, gettext_f};
use meridian_toolkit::{
    Align, Sender, View, Widget, WidgetLayout, WidgetLook, card_list, label, list_row, section,
    style::DIM,
};

use serde::Serialize;
use zbus::{
    Connection,
    zvariant::{DynamicType, OwnedObjectPath, Structure, Value},
};

use crate::{
    bus::{Properties, get},
    privacy::Message,
    rows::row_button,
    window::Message as Shown,
};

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
    connection: Connection,
    sender: Sender<Shown>,
    /// Counts readings, so that only the latest is told.
    reading: Cell<u64>,
    due: Cell<bool>,
    following: RefCell<Option<glib::JoinHandle<()>>>,
}

impl Drop for Passwords {
    fn drop(&mut self) {
        if let Some(following) = self.following.take() {
            following.abort();
        }
    }
}

/// Starts following the keyrings once the session bus is there.
pub fn follow(sender: &Sender<Shown>) {
    let sender = sender.clone();
    glib::spawn_future_local(async move {
        // Whatever the keyring says changed, and the keyring coming or going.
        let followed = async {
            let connection = meridian_loop::bus::session().await?;
            let said = meridian_loop::bus::signals_of(&connection, SECRETS)
                .await?
                .map(drop);
            let there = meridian_loop::bus::presence(&connection, SECRETS)
                .await?
                .skip(1)
                .map(drop);
            zbus::Result::Ok((connection, futures_util::stream::select(said, there)))
        };
        let (connection, told) = match followed.await {
            Ok(followed) => followed,
            Err(error) => {
                tracing::warn!("no session bus to read the keyrings from: {error}");
                return;
            }
        };
        let passwords = Rc::new(Passwords {
            connection,
            sender: sender.clone(),
            reading: Cell::new(0),
            due: Cell::new(false),
            following: RefCell::default(),
        });
        let changed = Rc::downgrade(&passwords);
        let following = glib::spawn_future_local(async move {
            let mut told = std::pin::pin!(told);
            while told.next().await.is_some() {
                if let Some(changed) = changed.upgrade() {
                    changed.show_soon();
                }
            }
        });
        passwords.following.replace(Some(following));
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
        body: &(impl Serialize + DynamicType),
    ) -> Option<zbus::Message> {
        self.connection
            .call_method(Some(SECRETS), path, Some(interface), method, body)
            .await
            .inspect_err(|error| tracing::debug!("{interface}.{method} at {path}: {error}"))
            .ok()
    }

    async fn properties(&self, path: &str, interface: &str) -> Properties {
        crate::bus::properties(&self.connection, SECRETS, path, interface).await
    }

    async fn read_keyrings(&self) -> Vec<Keyring> {
        let paths: Vec<OwnedObjectPath> =
            get(&self.properties(SERVICE_PATH, SERVICE).await, "Collections").unwrap_or_default();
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
        let paths: Vec<OwnedObjectPath> =
            get(&self.properties(LOGIN, COLLECTION).await, "Items").unwrap_or_default();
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
        self.call(KEYRING_PATH, KEYRING, "SshKeys", &())
            .await
            .and_then(|reply| {
                reply
                    .body()
                    .deserialize::<(Vec<(String, String, bool)>,)>()
                    .ok()
            })
            .map(|(keys,)| keys)
            .unwrap_or_default()
            .into_iter()
            .map(|(path, name, loaded)| SshKey { path, name, loaded })
            .collect()
    }

    /// Calls `method` of the service, and runs the prompt it answers with.
    pub fn ask(
        self: &Rc<Self>,
        interface: &str,
        method: &str,
        body: impl Serialize + DynamicType + 'static,
    ) {
        self.ask_at(SERVICE_PATH, interface, method, body);
    }

    pub fn ask_at(
        self: &Rc<Self>,
        path: &str,
        interface: &str,
        method: &str,
        body: impl Serialize + DynamicType + 'static,
    ) {
        let passwords = Rc::clone(self);
        let (path, interface, method) = (path.to_owned(), interface.to_owned(), method.to_owned());
        glib::spawn_future_local(async move {
            let reply = passwords
                .connection
                .call_method(
                    Some(SECRETS),
                    path.as_str(),
                    Some(interface.as_str()),
                    method.as_str(),
                    &body,
                )
                .await;
            let reply = match reply {
                Ok(reply) => reply,
                Err(error) => {
                    tracing::warn!("{interface}.{method} at {path}: {error}");
                    let words = match error {
                        zbus::Error::MethodError(_, Some(words), _) => words,
                        error => error.to_string(),
                    };
                    passwords
                        .sender
                        .send(Shown::Privacy(Message::Failed(words)));
                    passwords.show();
                    return;
                }
            };
            // Each answers with a prompt last, "/" when it needs none.
            let body = reply.body();
            let prompt = body
                .deserialize::<Structure<'_>>()
                .ok()
                .and_then(|answer| match answer.fields().last() {
                    Some(Value::ObjectPath(prompt)) => Some(prompt.to_string()),
                    _ => None,
                })
                .filter(|prompt| prompt != "/");
            if let Some(prompt) = prompt {
                passwords.call(&prompt, PROMPT, "Prompt", &("",)).await;
            }
            passwords.show();
        });
    }

    pub fn lock(self: &Rc<Self>, keyring: &str, locked: bool) {
        let method = if locked { "Unlock" } else { "Lock" };
        self.ask(SERVICE, method, (vec![object_path(keyring)],));
    }

    pub fn change(self: &Rc<Self>, keyring: &str) {
        self.ask(SERVICE, "ChangeLock", (object_path(keyring),));
    }

    pub fn delete(self: &Rc<Self>, item: &str) {
        self.ask_at(item, ITEM, "Delete", ());
    }

    pub fn lock_key(self: &Rc<Self>, key: &str) {
        self.ask_at(KEYRING_PATH, KEYRING, "LockSshKey", (key.to_owned(),));
    }
}

/// The keyrings, the passwords saved in the login keyring and the ssh
/// keys, as groups of the page.
pub fn groups(read: &Read) -> Vec<View<Shown>> {
    let keyrings: Vec<View<Shown>> = read
        .keyrings
        .iter()
        .map(|keyring| {
            let (icon, tooltip) = if keyring.locked {
                ("changes-allow-symbolic", gettext("Unlock"))
            } else {
                ("changes-prevent-symbolic", gettext("Lock"))
            };
            list_row(keyring.label.clone())
                .subtitle(if keyring.locked {
                    gettext("Locked")
                } else {
                    gettext("Unlocked")
                })
                .suffix(row_button(
                    icon,
                    &tooltip,
                    Shown::Privacy(Message::Lock(keyring.path.clone(), keyring.locked)),
                ))
                .suffix(row_button(
                    "document-edit-symbolic",
                    &gettext("Change Password"),
                    Shown::Privacy(Message::ChangePassword(keyring.path.clone())),
                ))
                .key(keyring.path.clone())
        })
        .map(Into::into)
        .collect();
    let mut groups = vec![
        section(gettext("Keyrings")).description(gettext(
                "Each keyring keeps its passwords under a password of its own. The login keyring opens when you log in.",
            )).contents((!keyrings.is_empty()).then(|| card_list(keyrings)))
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
    let saved: Vec<View<Shown>> = read.saved.iter().flatten().map(saved_row).collect();
    groups.push(
        section(gettext("Saved Passwords"))
            .description(description)
            .contents((!saved.is_empty()).then(|| card_list(saved)))
            .key("saved"),
    );
    if !read.keys.is_empty() {
        let keys = read.keys.iter().map(|key| {
            let mut suffixes: Vec<View<_>> = vec![
                label(if key.loaded {
                    gettext("Unlocked")
                } else {
                    gettext("Locked")
                })
                .opacity(DIM)
                .align(Align::End, Align::Center)
                .into(),
            ];
            if key.loaded {
                suffixes.push(row_button(
                    "changes-prevent-symbolic",
                    &gettext("Lock"),
                    Shown::Privacy(Message::LockKey(key.path.clone())),
                ));
            }
            list_row(key.name.clone())
                .subtitle(key.path.clone())
                .suffixes(suffixes)
                .key(key.path.clone())
        });
        groups.push(
            section(gettext("SSH Keys")).description(gettext(
                    "The keys in your .ssh folder. Each is unlocked the first time ssh uses it, and stays unlocked until you log out or lock it here.",
                )).rows(keys)
            .key("keys"),
        );
    }
    groups.into_iter().map(Into::into).collect()
}

fn saved_row(saved: &Saved) -> View<Shown> {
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
    list_row(saved.label.clone())
        .subtitle(subtitle)
        .suffix(row_button(
            "user-trash-symbolic",
            &gettext("Delete"),
            Shown::Privacy(Message::AskDelete {
                path: saved.path.clone(),
                label: saved.label.clone(),
                warning,
            }),
        ))
        .key(saved.path.clone())
        .into()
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

fn object_path(path: &str) -> OwnedObjectPath {
    OwnedObjectPath::try_from(path)
        .unwrap_or_else(|_| OwnedObjectPath::try_from("/").expect("/ is a path"))
}
