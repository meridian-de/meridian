//! Notifications: dots on the icons of apps with notifications, Do Not
//! Disturb, by hand and on a schedule, whether they show on the lock
//! screen, and what each app that sent one may do, in its own
//! org.gnome.desktop.notifications.application settings and, for its dot,
//! in org.meridian.notifications.

use std::rc::Rc;

use gio::prelude::*;
use meridian_i18n::{gettext, gettext_noop};
use meridian_toolkit::{
    Sender, View, action_row, boxed_list, expander_row, gio_icon, preferences_group,
    preferences_page, style::Style, switch_row,
};

use crate::{
    rows::{app_name_and_icon, group, installed_settings, switch, time},
    window::{Message, Page, Ui},
};

const APP_SCHEMA: &str = "org.gnome.desktop.notifications.application";
const APP_PATH: &str = "/org/gnome/desktop/notifications/application";
const CHILDREN: &str = "application-children";
const SCHEDULE: &str = "schedule";
const DOTS: &str = "dots";
const NO_DOTS: &str = "apps-without-dots";
const NO_VIBRATION: &str = "apps-without-vibration";
const APP_SWITCHES: [(&str, &str); 4] = [
    ("enable", gettext_noop("Notifications")),
    ("show-banners", gettext_noop("Banners")),
    ("enable-sound-alerts", gettext_noop("Sound")),
    ("show-in-lock-screen", gettext_noop("On the Lock Screen")),
];

struct App {
    child: String,
    settings: gio::Settings,
    name: String,
    icon: Option<gio::Icon>,
}

struct Notifications {
    sender: Sender<Message>,
    notifications: Option<gio::Settings>,
    own: Option<gio::Settings>,
    children: Vec<String>,
    apps: Vec<App>,
}

pub fn page(sender: &Sender<Message>) -> Box<dyn Page> {
    let mut page = Notifications {
        sender: sender.clone(),
        notifications: installed_settings(sender, "org.gnome.desktop.notifications"),
        own: installed_settings(sender, "org.meridian.notifications"),
        children: Vec::new(),
        apps: Vec::new(),
    };
    page.read_apps();
    Box::new(page)
}

impl Notifications {
    fn read_apps(&mut self) {
        let Some(notifications) = &self.notifications else {
            return;
        };
        let children: Vec<String> = notifications
            .strv(CHILDREN)
            .iter()
            .map(ToString::to_string)
            .collect();
        if children == self.children {
            return;
        }
        let Some(schema) =
            gio::SettingsSchemaSource::default().and_then(|source| source.lookup(APP_SCHEMA, true))
        else {
            return;
        };
        self.apps = children
            .iter()
            .map(|child| {
                let settings = gio::Settings::new_full(
                    &schema,
                    None::<&gio::SettingsBackend>,
                    Some(&format!("{APP_PATH}/{child}/")),
                );
                let sender = self.sender.clone();
                settings.connect_changed(None, move |_, _| sender.send(Message::Refresh));
                let (name, icon) = name_and_icon(&settings, child);
                App {
                    child: child.clone(),
                    settings,
                    name,
                    icon,
                }
            })
            .collect();
        self.children = children;
    }
}

impl Page for Notifications {
    fn update(&mut self, _: &Ui, message: &Message) {
        if let Message::Refresh = message {
            self.read_apps();
        }
    }

    fn view(&self, ui: &Ui, style: &Style) -> View<Message> {
        let Some(notifications) = &self.notifications else {
            return preferences_page([]);
        };
        let quiet = notifications.boolean("show-banners");
        let mut rows: Vec<View<Message>> = self
            .own
            .iter()
            .map(|own| {
                switch(
                    style,
                    own,
                    DOTS,
                    gettext("Notification Dots"),
                    gettext("A dot on the icon of an app with notifications"),
                )
            })
            .collect();
        rows.push(
            switch_row(
                style,
                gettext("Do Not Disturb"),
                gettext("Only critical notifications show as banners, and none make a sound"),
                !quiet,
                Message::Write(notifications.clone(), "show-banners", (!quiet).to_variant()),
            )
            .key("do-not-disturb"),
        );
        if let Some(schedule) = &self.own {
            let scheduled = schedule.boolean("do-not-disturb-scheduled");
            let enable = if scheduled {
                Message::Write(
                    schedule.clone(),
                    "do-not-disturb-scheduled",
                    false.to_variant(),
                )
            } else {
                Message::Both(Rc::from([
                    Message::Write(
                        schedule.clone(),
                        "do-not-disturb-scheduled",
                        true.to_variant(),
                    ),
                    Message::Expand(SCHEDULE.to_owned(), true),
                ]))
            };
            let expanded = ui.is_expanded(SCHEDULE);
            rows.push(
                expander_row(
                    style,
                    gettext("Do Not Disturb on a Schedule"),
                    "",
                    [],
                    expanded,
                    Message::Expand(SCHEDULE.to_owned(), !expanded),
                    Some((scheduled, enable)),
                    [
                        action_row(
                            style,
                            gettext("From"),
                            "",
                            [],
                            [time(ui, schedule, "do-not-disturb-from")],
                            None,
                        ),
                        action_row(
                            style,
                            gettext("Until"),
                            "",
                            [],
                            [time(ui, schedule, "do-not-disturb-until")],
                            None,
                        ),
                    ],
                )
                .key(SCHEDULE),
            );
        }
        rows.push(switch(
            style,
            notifications,
            "show-in-lock-screen",
            gettext("On the Lock Screen"),
            "",
        ));
        let mut groups = vec![group(style, "", "", rows).key("general")];
        if !self.apps.is_empty() {
            let own = self.own.as_ref();
            let apps = self.apps.iter().map(|app| app_row(ui, style, app, own));
            groups.push(
                preferences_group(
                    gettext("Apps"),
                    gettext("Each app that has sent a notification"),
                    None,
                    [boxed_list(style, false, None, apps)],
                )
                .key("apps"),
            );
        }
        preferences_page(groups)
    }
}

fn app_row(ui: &Ui, style: &Style, app: &App, own: Option<&gio::Settings>) -> View<Message> {
    let id = format!("app:{}", app.child);
    let expanded = ui.is_expanded(&id);
    let icon = app.icon.as_ref().map_or_else(
        || meridian_toolkit::icon("application-x-executable-symbolic", 32.0),
        |icon| gio_icon(icon, 32.0),
    );
    let subtitle = if app.settings.boolean("enable") {
        String::new()
    } else {
        gettext("Off")
    };
    let mut switches: Vec<View<Message>> = APP_SWITCHES
        .iter()
        .map(|&(key, title)| switch(style, &app.settings, key, gettext(title), ""))
        .collect();
    if let Some(own) = own.filter(|_| ui.motor()) {
        let vibrate = unlisted_switch(style, own, NO_VIBRATION, gettext("Vibrate"), &app.child);
        // Beside Sound, which it goes with.
        switches.insert(3, vibrate);
    }
    switches.extend(
        own.map(|own| {
            unlisted_switch(style, own, NO_DOTS, gettext("Notification Dot"), &app.child)
        }),
    );
    expander_row(
        style,
        app.name.clone(),
        subtitle,
        [icon],
        expanded,
        Message::Expand(id.clone(), !expanded),
        None,
        switches,
    )
    .key(id)
}

fn unlisted_switch(
    style: &Style,
    own: &gio::Settings,
    key: &'static str,
    title: String,
    child: &str,
) -> View<Message> {
    let mut without: Vec<String> = own.strv(key).iter().map(ToString::to_string).collect();
    let on = !without.iter().any(|app| app == child);
    if on {
        without.push(child.to_owned());
    } else {
        without.retain(|app| app != child);
    }
    switch_row(
        style,
        title,
        "",
        on,
        Message::Write(own.clone(), key, without.to_variant()),
    )
    .key(key)
}

fn name_and_icon(settings: &gio::Settings, child: &str) -> (String, Option<gio::Icon>) {
    let id = settings.string("application-id");
    let (name, icon) = if id.ends_with(".desktop") {
        let info = gio::AppInfo::all()
            .into_iter()
            .find(|info| info.id().is_some_and(|known| known == id));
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
    (name, icon)
}
