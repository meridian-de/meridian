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

use adw::prelude::*;
use glib::{Variant, variant::ObjectPath};
use meridian_i18n::{gettext, gettext_f};

use crate::rows::{builder, object, row_button};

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

struct Keyring {
    path: String,
    label: String,
    locked: bool,
}

struct Saved {
    path: String,
    label: String,
    app: String,
    modified: u64,
    app_secret: bool,
}

struct SshKey {
    path: String,
    name: String,
    loaded: bool,
}

struct Passwords {
    connection: gio::DBusConnection,
    keyrings: gtk::ListBox,
    saved: gtk::ListBox,
    saved_group: adw::PreferencesGroup,
    keys: gtk::ListBox,
    keys_group: adw::PreferencesGroup,
    /// Counts readings, so that only the latest is shown.
    reading: Cell<u64>,
    due: Cell<bool>,
    subscriptions: RefCell<Vec<gio::SignalSubscription>>,
}

pub fn page() -> gtk::Widget {
    let builder = builder("passwords");
    let lists: [gtk::ListBox; 3] = [
        object(&builder, "keyrings"),
        object(&builder, "saved"),
        object(&builder, "keys"),
    ];
    let groups: [adw::PreferencesGroup; 2] = [
        object(&builder, "saved_group"),
        object(&builder, "keys_group"),
    ];
    glib::spawn_future_local(async move {
        let connection = match gio::bus_get_future(gio::BusType::Session).await {
            Ok(connection) => connection,
            Err(error) => {
                tracing::warn!("no session bus to read the keyrings from: {error}");
                return;
            }
        };
        let [keyrings, saved, keys] = lists;
        let [saved_group, keys_group] = groups;
        let passwords = Rc::new(Passwords {
            connection: connection.clone(),
            keyrings,
            saved,
            saved_group,
            keys,
            keys_group,
            reading: Cell::new(0),
            due: Cell::new(false),
            subscriptions: RefCell::default(),
        });
        // Whatever the keyring says changed, and the keyring coming or going.
        for (sender, interface) in [
            (Some(SECRETS), None),
            (Some("org.freedesktop.DBus"), Some("org.freedesktop.DBus")),
        ] {
            let changed = Rc::clone(&passwords);
            let subscription = connection.subscribe_to_signal(
                sender,
                interface,
                None,
                None,
                interface.map(|_| SECRETS),
                gio::DBusSignalFlags::NONE,
                move |_| changed.show_soon(),
            );
            passwords.subscriptions.borrow_mut().push(subscription);
        }
        passwords.show();
    });
    object(&builder, "page")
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
            if passwords.reading.get() != reading {
                return;
            }
            passwords.keyrings.remove_all();
            for keyring in &keyrings {
                passwords.keyrings.append(&passwords.keyring_row(keyring));
            }
            passwords.keyrings.set_visible(!keyrings.is_empty());
            passwords.show_saved(saved.as_deref(), login_locked);
            passwords.keys.remove_all();
            for key in &keys {
                passwords.keys.append(&passwords.key_row(key));
            }
            passwords.keys.set_visible(!keys.is_empty());
            passwords.keys_group.set_visible(!keys.is_empty());
        });
    }

    fn show_saved(self: &Rc<Self>, saved: Option<&[Saved]>, login_locked: Option<bool>) {
        self.saved.remove_all();
        let description = match (saved, login_locked) {
            (_, None) => gettext("There is no login keyring yet."),
            (_, Some(true)) | (None, _) => {
                gettext("The login keyring is locked. Unlock it to see the passwords in it.")
            }
            (Some([]), Some(false)) => gettext("No app has saved a password yet."),
            (Some(_), Some(false)) => gettext(
                "Passwords that apps saved in the login keyring. Delete one and the app asks for it again.",
            ),
        };
        self.saved_group.set_description(Some(&description));
        for saved in saved.unwrap_or_default() {
            self.saved.append(&self.saved_row(saved));
        }
        self.saved
            .set_visible(saved.is_some_and(|saved| !saved.is_empty()));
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

    fn keyring_row(self: &Rc<Self>, keyring: &Keyring) -> adw::ActionRow {
        let row = adw::ActionRow::builder()
            .use_markup(false)
            .title(&keyring.label)
            .subtitle(if keyring.locked {
                gettext("Locked")
            } else {
                gettext("Unlocked")
            })
            .build();
        let (icon, tooltip, method) = if keyring.locked {
            ("changes-allow-symbolic", gettext("Unlock"), "Unlock")
        } else {
            ("changes-prevent-symbolic", gettext("Lock"), "Lock")
        };
        let toggle = row_button(icon, &tooltip);
        let (weak, path) = (Rc::downgrade(self), keyring.path.clone());
        toggle.connect_clicked(move |_| {
            if let Some(passwords) = weak.upgrade() {
                passwords.ask(SERVICE, method, (vec![object_path(&path)],).to_variant());
            }
        });
        let change = row_button("document-edit-symbolic", &gettext("Change Password"));
        let (weak, path) = (Rc::downgrade(self), keyring.path.clone());
        change.connect_clicked(move |_| {
            if let Some(passwords) = weak.upgrade() {
                passwords.ask(SERVICE, "ChangeLock", (object_path(&path),).to_variant());
            }
        });
        row.add_suffix(&toggle);
        row.add_suffix(&change);
        row
    }

    fn saved_row(self: &Rc<Self>, saved: &Saved) -> adw::ActionRow {
        let date = glib::DateTime::from_unix_local(i64::try_from(saved.modified).unwrap_or(0))
            .and_then(|date| date.format("%x"))
            .map(|date| date.to_string())
            .unwrap_or_default();
        let subtitle = match (saved.app.is_empty(), date.is_empty()) {
            (false, false) => format!("{} · {date}", saved.app),
            (false, true) => saved.app.clone(),
            (true, _) => date,
        };
        let row = adw::ActionRow::builder()
            .use_markup(false)
            .title(&saved.label)
            .subtitle(subtitle)
            .build();
        let delete = row_button("user-trash-symbolic", &gettext("Delete"));
        let (weak, path, label) = (Rc::downgrade(self), saved.path.clone(), saved.label.clone());
        let warning = if saved.app_secret {
            gettext_f(
                "{app} locks the passwords it keeps itself with it. They can no longer be read, \
                 and {app} starts over without them.",
                &[("app", &saved.app)],
            )
        } else {
            gettext("The app that saved it will ask for it again.")
        };
        delete.connect_clicked(move |button| {
            let Some(passwords) = weak.upgrade() else {
                return;
            };
            let (path, label, button) = (path.clone(), label.clone(), button.clone());
            let warning = warning.clone();
            glib::spawn_future_local(async move {
                let alert = adw::AlertDialog::new(
                    Some(&gettext_f("Delete “{label}”?", &[("label", &label)])),
                    Some(&warning),
                );
                alert.add_response("cancel", &gettext("_Cancel"));
                alert.add_response("delete", &gettext("_Delete"));
                alert.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
                alert.set_close_response("cancel");
                if alert.choose_future(Some(&button)).await == "delete" {
                    passwords.ask_at(&path, ITEM, "Delete", ().to_variant());
                }
            });
        });
        row.add_suffix(&delete);
        row
    }

    fn key_row(self: &Rc<Self>, key: &SshKey) -> adw::ActionRow {
        let row = adw::ActionRow::builder()
            .use_markup(false)
            .title(&key.name)
            .subtitle(&key.path)
            .build();
        let state = gtk::Label::builder()
            .label(if key.loaded {
                gettext("Unlocked")
            } else {
                gettext("Locked")
            })
            .css_classes(["dim-label"])
            .build();
        row.add_suffix(&state);
        if key.loaded {
            let lock = row_button("changes-prevent-symbolic", &gettext("Lock"));
            let (weak, path) = (Rc::downgrade(self), key.path.clone());
            lock.connect_clicked(move |_| {
                if let Some(passwords) = weak.upgrade() {
                    passwords.ask_at(
                        KEYRING_PATH,
                        KEYRING,
                        "LockSshKey",
                        (path.as_str(),).to_variant(),
                    );
                }
            });
            row.add_suffix(&lock);
        }
        row
    }

    fn ask(self: &Rc<Self>, interface: &str, method: &str, parameters: Variant) {
        self.ask_at(SERVICE_PATH, interface, method, parameters);
    }

    fn ask_at(self: &Rc<Self>, path: &str, interface: &str, method: &str, parameters: Variant) {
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
                    let alert = adw::AlertDialog::new(
                        Some(&gettext("The Keyring Did Not Do It")),
                        Some(error.message()),
                    );
                    alert.add_response("close", &gettext("_Close"));
                    alert.choose_future(Some(&passwords.keyrings)).await;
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
