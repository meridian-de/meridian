//! When the screen locks; whether the shell keeps a clipboard history;
//! screen sharing and remote control that apps may
//! start again without asking, as the portal frontend keeps them in the
//! permission store, and the records sandboxed apps were let use, one row
//! an app and kind, each to be forgotten; and the keyrings.

use std::{cell::Cell, collections::HashMap, rc::Rc};

use gio::prelude::*;
use meridian_i18n::{gettext, gettext_f, gettext_noop};
use meridian_toolkit::{
    Answer, Sender, View, Widget, WidgetInput, WidgetLook, action_row, alert, boxed_list, gio_icon,
    icon, preferences_group, preferences_groups, style::DISABLED,
};

use crate::{
    passwords::{self, Passwords, Read},
    rows::{
        Choice, app_name_and_icon, choices, describe_seconds, group, installed_settings,
        row_button, switch,
    },
    window::{Message as Shown, Page, Ui},
};

const STORE: &str = "org.freedesktop.impl.portal.PermissionStore";
const STORE_PATH: &str = "/org/freedesktop/impl/portal/PermissionStore";

const TABLES: [(&str, &str); 2] = [
    (
        "screencast",
        gettext_noop("Shares the screen without asking"),
    ),
    (
        "remote-desktop",
        gettext_noop("Controls this computer without asking"),
    ),
];

const RECORDS: &str = "meridian-records";
const RECORD_KINDS: [(&str, &str, &str); 5] = [
    (
        "contacts",
        gettext_noop("Uses your contacts"),
        gettext_noop("Kept from your contacts"),
    ),
    (
        "calls",
        gettext_noop("Uses your call history"),
        gettext_noop("Kept from your call history"),
    ),
    (
        "messages",
        gettext_noop("Uses your text messages"),
        gettext_noop("Kept from your text messages"),
    ),
    (
        "mail",
        gettext_noop("Uses your mail"),
        gettext_noop("Kept from your mail"),
    ),
    (
        "calendars",
        gettext_noop("Uses your calendars"),
        gettext_noop("Kept from your calendars"),
    ),
];

/// An entry of a table, for one app: the whole entry is the app's, or,
/// in the records' table, the app's part of it.
#[derive(Debug, Clone)]
pub struct Granted {
    table: &'static str,
    id: String,
    app: Option<String>,
    name: String,
    icon: Option<gio::Icon>,
    does: &'static str,
}

#[derive(Clone, Debug)]
pub enum Message {
    Store(Rc<Store>),
    Remembered(Rc<[Granted]>),
    Forget(Rc<Granted>),
    Passwords(Rc<Passwords>),
    Keyrings(Rc<Read>),
    Lock(String, bool),
    ChangePassword(String),
    LockKey(String),
    AskDelete {
        path: String,
        label: String,
        warning: String,
    },
    Delete(String),
    Failed(String),
    Close,
}

enum Asking {
    Delete {
        path: String,
        label: String,
        warning: String,
    },
    Failed(String),
}

struct Privacy {
    screensaver: Option<gio::Settings>,
    behaviour: Option<gio::Settings>,
    store: Option<Rc<Store>>,
    remembered: Rc<[Granted]>,
    passwords: Option<Rc<Passwords>>,
    keyrings: Rc<Read>,
    asking: Option<Asking>,
}

pub fn page(sender: &Sender<Shown>) -> Box<dyn Page> {
    passwords::follow(sender);
    let told = sender.clone();
    glib::spawn_future_local(async move {
        let connection = match gio::bus_get_future(gio::BusType::Session).await {
            Ok(connection) => connection,
            Err(error) => {
                tracing::warn!("no session bus to read remembered sharing from: {error}");
                return;
            }
        };
        let store = Rc::new(Store {
            connection: connection.clone(),
            sender: told.clone(),
            reading: Cell::new(0),
            subscription: std::cell::OnceCell::new(),
        });
        let changed = Rc::downgrade(&store);
        let subscription = connection.subscribe_to_signal(
            None,
            Some(STORE),
            Some("Changed"),
            Some(STORE_PATH),
            None,
            gio::DBusSignalFlags::NONE,
            move |_| {
                if let Some(changed) = changed.upgrade() {
                    changed.show();
                }
            },
        );
        let _ = store.subscription.set(subscription);
        store.show();
        told.send(Shown::Privacy(Message::Store(store)));
    });
    Box::new(Privacy {
        screensaver: installed_settings(sender, "org.gnome.desktop.screensaver"),
        behaviour: installed_settings(sender, "org.meridian.behaviour"),
        store: None,
        remembered: Rc::from([]),
        passwords: None,
        keyrings: Rc::default(),
        asking: None,
    })
}

impl Granted {
    fn new(
        table: &'static str,
        id: String,
        app: Option<String>,
        app_id: &str,
        does: &'static str,
    ) -> Self {
        let info = (!app_id.is_empty())
            .then(|| gio_unix::DesktopAppInfo::new(&format!("{app_id}.desktop")))
            .flatten();
        let (name, icon) = if app_id.is_empty() {
            (Some(gettext("An application")), None)
        } else {
            app_name_and_icon(app_id, info.as_ref())
        };
        Self {
            table,
            id,
            app,
            name: name.unwrap_or_else(|| app_id.to_owned()),
            icon,
            does,
        }
    }
}

impl Page for Privacy {
    fn update(&mut self, _: &Ui, message: &Shown) {
        let message = match message {
            Shown::Privacy(message) => message,
            Shown::Escape if self.asking.is_some() => &Message::Close,
            _ => return,
        };
        match message {
            Message::Store(store) => self.store = Some(Rc::clone(store)),
            Message::Remembered(granted) => self.remembered = Rc::clone(granted),
            Message::Forget(granted) => {
                if let Some(store) = &self.store {
                    store.forget(granted);
                }
            }
            Message::Passwords(passwords) => self.passwords = Some(Rc::clone(passwords)),
            Message::Keyrings(read) => self.keyrings = Rc::clone(read),
            Message::Lock(keyring, locked) => {
                if let Some(passwords) = &self.passwords {
                    passwords.lock(keyring, *locked);
                }
            }
            Message::ChangePassword(keyring) => {
                if let Some(passwords) = &self.passwords {
                    passwords.change(keyring);
                }
            }
            Message::LockKey(key) => {
                if let Some(passwords) = &self.passwords {
                    passwords.lock_key(key);
                }
            }
            Message::AskDelete {
                path,
                label,
                warning,
            } => {
                self.asking = Some(Asking::Delete {
                    path: path.clone(),
                    label: label.clone(),
                    warning: warning.clone(),
                });
            }
            Message::Delete(path) => {
                self.asking = None;
                if let Some(passwords) = &self.passwords {
                    passwords.delete(path);
                }
            }
            Message::Failed(text) => self.asking = Some(Asking::Failed(text.clone())),
            Message::Close => self.asking = None,
        }
    }

    #[expect(clippy::too_many_lines, reason = "a row for each setting it shows")]
    fn view(&self, ui: &Ui) -> View<Shown> {
        let mut groups = Vec::new();
        let mut lock = Vec::new();
        if let Some(screensaver) = &self.screensaver {
            let enabled = screensaver.boolean("lock-enabled");
            lock.push(switch(
                screensaver,
                "lock-enabled",
                gettext("Automatic Screen Lock"),
                gettext("Lock after the screen turns off, and before the computer sleeps"),
            ));
            let delays: &[u32] = if meridian_device::Device::current().handheld() {
                &[0, 5, 15, 30, 60, 120, 300, 1800]
            } else {
                &[0, 30, 60, 120, 180, 300, 1800, 3600]
            };
            lock.push(
                choices(
                    ui,
                    screensaver,
                    "lock-delay",
                    gettext("Lock Delay"),
                    gettext("How long after the screen turns off it locks"),
                    delays
                        .iter()
                        .map(|&delay| {
                            let label = if delay == 0 {
                                gettext("Screen Turns Off")
                            } else {
                                describe_seconds(&delay.to_variant())
                            };
                            Choice::new(delay, label)
                        })
                        .collect(),
                    Some(describe_seconds),
                )
                .enabled(enabled)
                .opacity(if enabled { 1.0 } else { DISABLED }),
            );
        }
        if let Some(behaviour) = &self.behaviour {
            lock.push(switch(
                behaviour,
                "lock-on-switch-away",
                gettext("Lock When Switching Away"),
                gettext("Lock as the login screen or another terminal is switched to"),
            ));
        }
        if self.screensaver.is_some() {
            groups.push(group(gettext("Screen Lock"), "", lock).key("lock"));
        }
        if let Some(behaviour) = &self.behaviour {
            groups.push(
                group(
                    gettext("Clipboard"),
                    "",
                    [switch(
                        behaviour,
                        "clipboard-history",
                        gettext("Clipboard History"),
                        gettext("Keep the text copied since login, in memory only"),
                    )],
                )
                .key("clipboard"),
            );
        }
        let remembered: Vec<View<Shown>> = self
            .remembered
            .iter()
            .map(|granted| {
                let icon = granted.icon.as_ref().map_or_else(
                    || icon("application-x-executable", 32.0).into(),
                    |named| gio_icon(named, 32.0),
                );
                action_row(
                    granted.name.clone(),
                    gettext(granted.does),
                    [icon],
                    [row_button(
                        "user-trash-symbolic",
                        &gettext("Forget"),
                        Shown::Privacy(Message::Forget(Rc::new(granted.clone()))),
                    )],
                    None,
                )
                .key((granted.table, granted.id.clone(), granted.name.clone()))
            })
            .collect();
        let description = if remembered.is_empty() {
            gettext(
                "No app shares the screen, controls this computer or uses your records without asking",
            )
        } else {
            gettext(
                "What apps were allowed or kept from, so that they are not asked again. Forget one to be asked next time.",
            )
        };
        groups.push(
            preferences_group(
                gettext("Remembered Sharing"),
                description,
                None,
                (!remembered.is_empty()).then(|| boxed_list(false, None, remembered)),
            )
            .key("remembered"),
        );
        groups.extend(passwords::groups(&self.keyrings));
        preferences_groups(groups)
    }

    fn dialog(&self, _: &Ui) -> Option<View<Shown>> {
        let close = || {
            (
                gettext("Cancel"),
                Answer::Plain,
                Shown::Privacy(Message::Close),
            )
        };
        match self.asking.as_ref()? {
            Asking::Delete {
                path,
                label,
                warning,
            } => Some(alert(
                gettext_f("Delete “{label}”?", &[("label", label)]),
                warning.clone(),
                None,
                vec![
                    close(),
                    (
                        gettext("Delete"),
                        Answer::Destructive,
                        Shown::Privacy(Message::Delete(path.clone())),
                    ),
                ],
            )),
            Asking::Failed(text) => Some(alert(
                gettext("The Keyring Did Not Do It"),
                text.clone(),
                None,
                vec![(
                    gettext("Close"),
                    Answer::Plain,
                    Shown::Privacy(Message::Close),
                )],
            )),
        }
    }
}

/// The permission store, read again as it changes.
pub struct Store {
    connection: gio::DBusConnection,
    sender: Sender<Shown>,
    /// Counts readings, so that only the latest is told.
    reading: Cell<u64>,
    subscription: std::cell::OnceCell<gio::SignalSubscription>,
}

impl std::fmt::Debug for Store {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Store").finish_non_exhaustive()
    }
}

impl Store {
    fn show(self: &Rc<Self>) {
        let reading = self.reading.get() + 1;
        self.reading.set(reading);
        let store = Rc::clone(self);
        glib::spawn_future_local(async move {
            let granted = store.read().await;
            if store.reading.get() == reading {
                store
                    .sender
                    .send(Shown::Privacy(Message::Remembered(granted.into())));
            }
        });
    }

    fn forget(self: &Rc<Self>, granted: &Granted) {
        let (store, table, id) = (Rc::clone(self), granted.table, granted.id.clone());
        let app = granted.app.clone();
        glib::spawn_future_local(async move {
            let forgotten = match &app {
                Some(app) => {
                    store
                        .call::<()>(
                            "DeletePermission",
                            (table, id.as_str(), app.as_str()).to_variant(),
                        )
                        .await
                }
                None => {
                    store
                        .call::<()>("Delete", (table, id.as_str()).to_variant())
                        .await
                }
            };
            if forgotten.is_none() {
                tracing::warn!("cannot forget {id} in {table}");
            }
            store.show();
        });
    }

    async fn read(&self) -> Vec<Granted> {
        let mut granted = Vec::new();
        for (table, does) in TABLES {
            // A table the frontend has not written yet is not there at all.
            let Some((ids,)) = self
                .call::<(Vec<String>,)>("List", (table,).to_variant())
                .await
            else {
                continue;
            };
            for id in ids {
                for (app_id, allowed) in self.answers(table, &id).await {
                    if allowed {
                        granted.push(Granted::new(table, id.clone(), None, &app_id, does));
                    }
                }
            }
        }
        // A refusal is listed too: it is kept, and the app is not asked
        // again until it is forgotten.
        for (kind, uses, kept_from) in RECORD_KINDS {
            for (app_id, allowed) in self.answers(RECORDS, kind).await {
                granted.push(Granted::new(
                    RECORDS,
                    kind.to_owned(),
                    Some(app_id.clone()),
                    &app_id,
                    if allowed { uses } else { kept_from },
                ));
            }
        }
        granted
    }

    async fn answers(&self, table: &str, id: &str) -> Vec<(String, bool)> {
        let Some((apps, _)) = self
            .call::<(HashMap<String, Vec<String>>, glib::Variant)>(
                "Lookup",
                (table, id).to_variant(),
            )
            .await
        else {
            return Vec::new();
        };
        apps.into_iter()
            .filter_map(|(app_id, permissions)| {
                if permissions.iter().any(|kept| kept == "yes") {
                    Some((app_id, true))
                } else if permissions.iter().any(|kept| kept == "no") {
                    Some((app_id, false))
                } else {
                    None
                }
            })
            .collect()
    }

    async fn call<T: glib::variant::FromVariant>(
        &self,
        method: &str,
        parameters: glib::Variant,
    ) -> Option<T> {
        self.connection
            .call_future(
                Some(STORE),
                STORE_PATH,
                STORE,
                method,
                Some(&parameters),
                None,
                gio::DBusCallFlags::NONE,
                -1,
            )
            .await
            .ok()?
            .get()
    }
}
