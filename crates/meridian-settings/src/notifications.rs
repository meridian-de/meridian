//! Notifications: Do Not Disturb, by hand and on a schedule, whether they
//! show on the lock screen, and what each app that sent one may do, in its
//! own org.gnome.desktop.notifications.application settings.

use std::{cell::RefCell, rc::Rc};

use adw::prelude::*;

use crate::rows::{builder, installed_settings, object};

const APP_SCHEMA: &str = "org.gnome.desktop.notifications.application";
const APP_PATH: &str = "/org/gnome/desktop/notifications/application";
const CHILDREN: &str = "application-children";
const APP_SWITCHES: [(&str, &str); 4] = [
    ("enable", "Notifications"),
    ("show-banners", "Banners"),
    ("enable-sound-alerts", "Sound"),
    ("show-in-lock-screen", "On the Lock Screen"),
];

pub fn page() -> gtk::Widget {
    let builder = builder("notifications");
    let page: gtk::Widget = object(&builder, "page");
    let Some(notifications) = installed_settings("org.gnome.desktop.notifications") else {
        page.set_sensitive(false);
        return page;
    };
    notifications
        .bind(
            "show-banners",
            &object::<adw::SwitchRow>(&builder, "do_not_disturb"),
            "active",
        )
        .invert_boolean()
        .build();
    notifications
        .bind(
            "show-in-lock-screen",
            &object::<adw::SwitchRow>(&builder, "lock_screen"),
            "active",
        )
        .build();
    let schedule: adw::ExpanderRow = object(&builder, "schedule");
    match installed_settings("org.meridian.notifications") {
        Some(settings) => follow_schedule(&builder, &settings),
        None => schedule.set_visible(false),
    }
    let apps = Rc::new(Apps {
        group: object(&builder, "apps"),
        rows: RefCell::default(),
    });
    apps.show(&notifications);
    notifications.connect_changed(Some(CHILDREN), move |notifications, _| {
        apps.show(notifications);
    });
    page
}

fn follow_schedule(builder: &gtk::Builder, settings: &gio::Settings) {
    settings
        .bind(
            "do-not-disturb-scheduled",
            &object::<adw::ExpanderRow>(builder, "schedule"),
            "enable-expansion",
        )
        .build();
    for (key, hour, minute) in [
        ("do-not-disturb-from", "from_hour", "from_minute"),
        ("do-not-disturb-until", "until_hour", "until_minute"),
    ] {
        let hour: gtk::SpinButton = object(builder, hour);
        let minute: gtk::SpinButton = object(builder, minute);
        let show = {
            let (hour, minute) = (hour.clone(), minute.clone());
            move |settings: &gio::Settings| {
                let minutes = settings.uint(key);
                hour.set_value(f64::from(minutes / 60));
                minute.set_value(f64::from(minutes % 60));
            }
        };
        show(settings);
        settings.connect_changed(Some(key), move |settings, _| show(settings));
        for spin in [&hour, &minute] {
            // As a clock shows it: 07:05.
            spin.connect_output(|spin| {
                spin.set_text(&format!("{:02}", spin.value_as_int()));
                glib::Propagation::Stop
            });
            let (settings, hour, minute) = (settings.clone(), hour.downgrade(), minute.downgrade());
            spin.connect_value_changed(move |_| {
                let (Some(hour), Some(minute)) = (hour.upgrade(), minute.upgrade()) else {
                    return;
                };
                let minutes = u32::try_from(hour.value_as_int() * 60 + minute.value_as_int())
                    .unwrap_or_default();
                if settings.uint(key) != minutes {
                    let _ = settings.set_uint(key, minutes);
                }
            });
        }
    }
}

struct Apps {
    group: adw::PreferencesGroup,
    rows: RefCell<Vec<adw::ExpanderRow>>,
}

impl Apps {
    fn show(&self, notifications: &gio::Settings) {
        for row in self.rows.take() {
            self.group.remove(&row);
        }
        let Some(schema) =
            gio::SettingsSchemaSource::default().and_then(|source| source.lookup(APP_SCHEMA, true))
        else {
            self.group.set_visible(false);
            return;
        };
        let mut rows = Vec::new();
        for child in notifications.strv(CHILDREN) {
            let settings = gio::Settings::new_full(
                &schema,
                None::<&gio::SettingsBackend>,
                Some(&format!("{APP_PATH}/{child}/")),
            );
            let row = app_row(&settings, child.as_str());
            self.group.add(&row);
            rows.push(row);
        }
        self.group.set_visible(!rows.is_empty());
        self.rows.replace(rows);
    }
}

fn app_row(settings: &gio::Settings, child: &str) -> adw::ExpanderRow {
    let id = settings.string("application-id");
    let info = id.ends_with(".desktop").then(|| desktop_app(&id)).flatten();
    let name = info.as_ref().map_or_else(
        || {
            if id.is_empty() {
                child.to_owned()
            } else {
                id.to_string()
            }
        },
        |info| info.name().to_string(),
    );
    let row = adw::ExpanderRow::builder()
        .title(name)
        .use_markup(false)
        .build();
    let icon = info.as_ref().and_then(AppInfoExt::icon).map_or_else(
        || gtk::Image::from_icon_name("application-x-executable-symbolic"),
        |icon| gtk::Image::from_gicon(&icon),
    );
    icon.set_pixel_size(32);
    row.add_prefix(&icon);
    for (key, title) in APP_SWITCHES {
        let switch = adw::SwitchRow::builder().title(title).build();
        settings.bind(key, &switch, "active").build();
        row.add_row(&switch);
    }
    // Off, while the app's notifications are kept out.
    let enabled = settings.boolean("enable");
    row.set_subtitle(if enabled { "" } else { "Off" });
    let shown = row.downgrade();
    settings.connect_changed(Some("enable"), move |settings, _| {
        if let Some(row) = shown.upgrade() {
            row.set_subtitle(if settings.boolean("enable") {
                ""
            } else {
                "Off"
            });
        }
    });
    row
}

fn desktop_app(id: &str) -> Option<gio::AppInfo> {
    gio::AppInfo::all()
        .into_iter()
        .find(|info| info.id().is_some_and(|known| known == id))
}
