//! When the screen locks; whether the shell keeps a clipboard history;
//! screen sharing and remote control that apps may
//! start again without asking, as the portal frontend keeps them in the
//! permission store, one row an app and kind, each to be forgotten; and the
//! keyrings.

use std::{
    cell::{Cell, OnceCell},
    collections::HashMap,
    rc::Rc,
};

use adw::prelude::*;
use meridian_i18n::{gettext, gettext_noop};

use crate::{
    passwords,
    rows::{
        app_name_and_icon, bind_choices, builder, describe_seconds, installed_settings, object,
    },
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

struct Granted {
    table: &'static str,
    id: String,
    app_id: String,
    does: &'static str,
}

struct Remembered {
    connection: gio::DBusConnection,
    list: gtk::ListBox,
    group: adw::PreferencesGroup,
    /// Counts readings, so that only the latest is shown.
    reading: Cell<u64>,
    subscription: OnceCell<gio::SignalSubscription>,
}

pub fn page() -> gtk::Widget {
    let builder = builder("privacy");
    bind_lock(&builder);
    bind_clipboard(&builder);
    passwords::bind(&builder);
    let (list, group): (gtk::ListBox, adw::PreferencesGroup) = (
        object(&builder, "remembered"),
        object(&builder, "remembered_group"),
    );
    glib::spawn_future_local(async move {
        let connection = match gio::bus_get_future(gio::BusType::Session).await {
            Ok(connection) => connection,
            Err(error) => {
                tracing::warn!("no session bus to read remembered sharing from: {error}");
                return;
            }
        };
        let remembered = Rc::new(Remembered {
            connection: connection.clone(),
            list,
            group,
            reading: Cell::new(0),
            subscription: OnceCell::new(),
        });
        let changed = Rc::clone(&remembered);
        let subscription = connection.subscribe_to_signal(
            None,
            Some(STORE),
            Some("Changed"),
            Some(STORE_PATH),
            None,
            gio::DBusSignalFlags::NONE,
            move |_| changed.show(),
        );
        let _ = remembered.subscription.set(subscription);
        remembered.show();
    });
    object(&builder, "page")
}

fn bind_lock(builder: &gtk::Builder) {
    match installed_settings("org.gnome.desktop.screensaver") {
        Some(screensaver) => {
            let delay: adw::ComboRow = object(builder, "lock_delay");
            screensaver
                .bind(
                    "lock-enabled",
                    &object::<adw::SwitchRow>(builder, "lock_enabled"),
                    "active",
                )
                .build();
            screensaver
                .bind("lock-enabled", &delay, "sensitive")
                .get()
                .build();
            bind_choices(
                &delay,
                &screensaver,
                "lock-delay",
                [0u32, 30, 60, 120, 180, 300, 1800, 3600]
                    .map(|seconds| seconds.to_variant())
                    .into(),
                Some(describe_seconds),
            );
        }
        None => object::<gtk::Widget>(builder, "lock_group").set_visible(false),
    }
    let switch_away: adw::SwitchRow = object(builder, "lock_on_switch_away");
    match installed_settings("org.meridian.behaviour") {
        Some(behaviour) => behaviour
            .bind("lock-on-switch-away", &switch_away, "active")
            .build(),
        None => switch_away.set_visible(false),
    }
}

fn bind_clipboard(builder: &gtk::Builder) {
    match installed_settings("org.meridian.behaviour") {
        Some(behaviour) => behaviour
            .bind(
                "clipboard-history",
                &object::<adw::SwitchRow>(builder, "clipboard_history"),
                "active",
            )
            .build(),
        None => object::<gtk::Widget>(builder, "clipboard_group").set_visible(false),
    }
}

impl Remembered {
    fn show(self: &Rc<Self>) {
        let reading = self.reading.get() + 1;
        self.reading.set(reading);
        let remembered = Rc::clone(self);
        glib::spawn_future_local(async move {
            let granted = remembered.read().await;
            if remembered.reading.get() != reading {
                return;
            }
            remembered.list.remove_all();
            for granted in &granted {
                remembered.list.append(&remembered.row(granted));
            }
            remembered.list.set_visible(!granted.is_empty());
            remembered
                .group
                .set_description(Some(&if granted.is_empty() {
                    gettext("No app shares the screen or controls this computer without asking")
                } else {
                    gettext("Apps allowed to start again without asking. Forget one to be asked next time.")
                }));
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
                        .map(|(app_id, _)| Granted {
                            table,
                            id: id.clone(),
                            app_id,
                            does,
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

    fn row(self: &Rc<Self>, granted: &Granted) -> adw::ActionRow {
        let info = (!granted.app_id.is_empty())
            .then(|| gio_unix::DesktopAppInfo::new(&format!("{}.desktop", granted.app_id)))
            .flatten();
        let (name, named) = if granted.app_id.is_empty() {
            (Some(gettext("An application")), None)
        } else {
            app_name_and_icon(&granted.app_id, info.as_ref())
        };
        let row = adw::ActionRow::builder()
            .use_markup(false)
            .title(name.unwrap_or_else(|| granted.app_id.clone()))
            .subtitle(gettext(granted.does))
            .build();
        let icon = gtk::Image::builder().pixel_size(32).build();
        match named {
            Some(named) => icon.set_from_gicon(&named),
            None => icon.set_icon_name(Some("application-x-executable")),
        }
        row.add_prefix(&icon);
        let forget = gtk::Button::builder()
            .icon_name("user-trash-symbolic")
            .tooltip_text(gettext("Forget"))
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        let (weak, table, id) = (Rc::downgrade(self), granted.table, granted.id.clone());
        forget.connect_clicked(move |_| {
            let Some(remembered) = weak.upgrade() else {
                return;
            };
            let id = id.clone();
            glib::spawn_future_local(async move {
                if remembered
                    .call::<()>("Delete", (table, id.as_str()).to_variant())
                    .await
                    .is_none()
                {
                    tracing::warn!("cannot forget {id} in {table}");
                }
                remembered.show();
            });
        });
        row.add_suffix(&forget);
        row
    }
}
