//! When the screen locks; whether the shell keeps a clipboard history;
//! screen sharing and remote control that apps may
//! start again without asking, as the portal frontend keeps them in the
//! permission store, one row an app and kind, each to be forgotten; and the
//! keyrings.

use std::{cell::Cell, collections::HashMap, rc::Rc};

use gio::prelude::*;
use meridian_i18n::{gettext, gettext_f, gettext_noop};
use meridian_toolkit::{
    Answer, Sender, View, action_row, alert, boxed_list, gio_icon, icon, preferences_group,
    preferences_page,
    style::{DISABLED, Style},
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

/// An entry of a table, for one app.
#[derive(Debug, Clone)]
pub struct Granted {
    table: &'static str,
    id: String,
    name: String,
    icon: Option<gio::Icon>,
    does: &'static str,
}

#[derive(Clone, Debug)]
pub enum Message {
    Store(Rc<Store>),
    Remembered(Rc<[Granted]>),
    Forget(&'static str, String),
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
            Message::Forget(table, id) => {
                if let Some(store) = &self.store {
                    store.forget(table, id);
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
    fn view(&self, ui: &Ui, style: &Style) -> View<Shown> {
        let mut groups = Vec::new();
        let mut lock = Vec::new();
        if let Some(screensaver) = &self.screensaver {
            let enabled = screensaver.boolean("lock-enabled");
            lock.push(switch(
                style,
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
                    style,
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
                .sensitive(enabled)
                .opacity(if enabled { 1.0 } else { DISABLED }),
            );
        }
        if let Some(behaviour) = &self.behaviour {
            lock.push(switch(
                style,
                behaviour,
                "lock-on-switch-away",
                gettext("Lock When Switching Away"),
                gettext("Lock as the login screen or another terminal is switched to"),
            ));
        }
        if self.screensaver.is_some() {
            groups.push(group(style, gettext("Screen Lock"), "", lock).key("lock"));
        }
        if let Some(behaviour) = &self.behaviour {
            groups.push(
                group(
                    style,
                    gettext("Clipboard"),
                    "",
                    [switch(
                        style,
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
                    || icon("application-x-executable", 32.0),
                    |named| gio_icon(named, 32.0),
                );
                action_row(
                    style,
                    granted.name.clone(),
                    gettext(granted.does),
                    [icon],
                    [row_button(
                        "user-trash-symbolic",
                        &gettext("Forget"),
                        Shown::Privacy(Message::Forget(granted.table, granted.id.clone())),
                    )],
                    None,
                )
                .key((granted.table, granted.id.clone(), granted.name.clone()))
            })
            .collect();
        let description = if remembered.is_empty() {
            gettext("No app shares the screen or controls this computer without asking")
        } else {
            gettext("Apps allowed to start again without asking. Forget one to be asked next time.")
        };
        groups.push(
            preferences_group(
                gettext("Remembered Sharing"),
                description,
                None,
                (!remembered.is_empty()).then(|| boxed_list(style, false, None, remembered)),
            )
            .key("remembered"),
        );
        groups.extend(passwords::groups(style, &self.keyrings));
        preferences_page(groups)
    }

    fn dialog(&self, _: &Ui, style: &Style) -> Option<View<Shown>> {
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
                style,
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
                style,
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

    fn forget(self: &Rc<Self>, table: &'static str, id: &str) {
        let (store, id) = (Rc::clone(self), id.to_owned());
        glib::spawn_future_local(async move {
            if store
                .call::<()>("Delete", (table, id.as_str()).to_variant())
                .await
                .is_none()
            {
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
                let Some((apps, _)) = self
                    .call::<(HashMap<String, Vec<String>>, glib::Variant)>(
                        "Lookup",
                        (table, id.as_str()).to_variant(),
                    )
                    .await
                else {
                    continue;
                };
                granted.extend(
                    apps.into_iter()
                        .filter(|(_, permissions)| permissions.iter().any(|kept| kept == "yes"))
                        .map(|(app_id, _)| {
                            let info = (!app_id.is_empty())
                                .then(|| {
                                    gio_unix::DesktopAppInfo::new(&format!("{app_id}.desktop"))
                                })
                                .flatten();
                            let (name, icon) = if app_id.is_empty() {
                                (Some(gettext("An application")), None)
                            } else {
                                app_name_and_icon(&app_id, info.as_ref())
                            };
                            Granted {
                                table,
                                id: id.clone(),
                                name: name.unwrap_or_else(|| app_id.clone()),
                                icon,
                                does,
                            }
                        }),
                );
            }
        }
        granted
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
