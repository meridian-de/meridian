//! Notifications: Do Not Disturb, by hand and on a schedule, whether they
//! show on the lock screen, and what each app that sent one may do, in its
//! own org.gnome.desktop.notifications.application settings.

use std::{cell::RefCell, rc::Rc};

use adw::prelude::*;
use meridian_i18n::{gettext, gettext_noop};

use crate::rows::{app_name_and_icon, bind_time, builder, installed_settings, object};

const APP_SCHEMA: &str = "org.gnome.desktop.notifications.application";
const APP_PATH: &str = "/org/gnome/desktop/notifications/application";
const CHILDREN: &str = "application-children";
const APP_SWITCHES: [(&str, &str); 4] = [
    ("enable", gettext_noop("Notifications")),
    ("show-banners", gettext_noop("Banners")),
    ("enable-sound-alerts", gettext_noop("Sound")),
    ("show-in-lock-screen", gettext_noop("On the Lock Screen")),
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
        bind_time(
            settings,
            key,
            &object(builder, hour),
            &object(builder, minute),
        );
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
    let (name, icon) = if id.ends_with(".desktop") {
        app_name_and_icon(&id, info.as_ref())
    } else {
        (None, None)
    };
    let name = name.unwrap_or_else(|| {
        if id.is_empty() {
            child.to_owned()
        } else {
            id.to_string()
        }
    });
    let row = adw::ExpanderRow::builder()
        .title(name)
        .use_markup(false)
        .build();
    let icon = icon.map_or_else(
        || gtk::Image::from_icon_name("application-x-executable-symbolic"),
        |icon| gtk::Image::from_gicon(&icon),
    );
    icon.set_pixel_size(32);
    row.add_prefix(&icon);
    for (key, title) in APP_SWITCHES {
        let switch = adw::SwitchRow::builder().title(gettext(title)).build();
        settings.bind(key, &switch, "active").build();
        row.add_row(&switch);
    }
    // Off, while the app's notifications are kept out.
    let enabled = settings.boolean("enable");
    row.set_subtitle(&if enabled {
        String::new()
    } else {
        gettext("Off")
    });
    let shown = row.downgrade();
    settings.connect_changed(Some("enable"), move |settings, _| {
        if let Some(row) = shown.upgrade() {
            row.set_subtitle(&if settings.boolean("enable") {
                String::new()
            } else {
                gettext("Off")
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
