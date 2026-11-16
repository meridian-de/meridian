//! Notifications: dots on the icons of apps with notifications, Do Not
//! Disturb, by hand and on a schedule, whether they show on the lock
//! screen, and what each app that sent one may do, in its own
//! org.gnome.desktop.notifications.application settings and, for its dot
//! and vibration, in Meridian's notification settings.

use meridian_toolkit::Widget;
use std::rc::Rc;

use gio::prelude::*;
use meridian_config::groups;
use meridian_i18n::{gettext, gettext_noop};
use meridian_toolkit::{
    Sender, View, expander_row, gio_icon, list_row, section, sections, switch_row,
};

use crate::{
    config,
    rows::{app_name_and_icon, clock, group, installed_settings, switch},
    window::{Message, Page, Ui},
};

const APP_SCHEMA: &str = "org.gnome.desktop.notifications.application";
const APP_PATH: &str = "/org/gnome/desktop/notifications/application";
const CHILDREN: &str = "application-children";
const SCHEDULE: &str = "schedule";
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
    children: Vec<String>,
    apps: Vec<App>,
}

pub fn page(sender: &Sender<Message>) -> Box<dyn Page> {
    let mut page = Notifications {
        sender: sender.clone(),
        notifications: installed_settings(sender, "org.gnome.desktop.notifications"),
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

    fn view(&self, ui: &Ui) -> View<Message> {
        let Some(notifications) = &self.notifications else {
            return sections(Vec::<View<_>>::new()).into();
        };
        let quiet = notifications.boolean("show-banners");
        let own = config::get::<groups::Notifications>();
        let dots = own.dots;
        let mut rows: Vec<View<Message>> = vec![
            switch_row(
                gettext("Notification Dots"),
                dots,
                config::changing::<groups::Notifications>(move |own| own.dots = !dots),
            )
            .subtitle(gettext("A dot on the icon of an app with notifications"))
            .key("dots")
            .into(),
        ];
        rows.push(
            switch_row(
                gettext("Do Not Disturb"),
                !quiet,
                Message::Write(notifications.clone(), "show-banners", (!quiet).to_variant()),
            )
            .subtitle(gettext(
                "Only critical notifications show as banners, and none make a sound",
            ))
            .key("do-not-disturb")
            .into(),
        );
        let scheduled = own.do_not_disturb_scheduled;
        let schedule = config::changing::<groups::Notifications>(move |own| {
            own.do_not_disturb_scheduled = !scheduled;
        });
        let enable = if scheduled {
            schedule
        } else {
            Message::Both(Rc::from([
                schedule,
                Message::Expand(SCHEDULE.to_owned(), true),
            ]))
        };
        let expanded = ui.is_expanded(SCHEDULE);
        let from = clock(own.do_not_disturb_from, |minutes| {
            config::changing::<groups::Notifications>(move |own| {
                own.do_not_disturb_from = minutes.min(groups::Notifications::LAST_MINUTE);
            })
        });
        let until = clock(own.do_not_disturb_until, |minutes| {
            config::changing::<groups::Notifications>(move |own| {
                own.do_not_disturb_until = minutes.min(groups::Notifications::LAST_MINUTE);
            })
        });
        rows.push(
            expander_row(
                gettext("Do Not Disturb on a Schedule"),
                expanded,
                Message::Expand(SCHEDULE.to_owned(), !expanded),
                [
                    list_row(gettext("From")).suffix(from.key("do-not-disturb-from")),
                    list_row(gettext("Until")).suffix(until.key("do-not-disturb-until")),
                ],
            )
            .enable_switch(scheduled, enable)
            .key(SCHEDULE)
            .into(),
        );
        rows.push(switch(
            notifications,
            "show-in-lock-screen",
            gettext("On the Lock Screen"),
            "",
        ));
        let mut groups = vec![group("", "", rows).key("general")];
        if !self.apps.is_empty() {
            let apps = self.apps.iter().map(|app| app_row(ui, app, &own));
            groups.push(
                section(gettext("Apps"))
                    .description(gettext("Each app that has sent a notification"))
                    .rows(apps)
                    .key("apps")
                    .into(),
            );
        }
        sections(groups).into()
    }
}

fn app_row(ui: &Ui, app: &App, own: &groups::Notifications) -> View<Message> {
    let id = format!("app:{}", app.child);
    let expanded = ui.is_expanded(&id);
    let icon = app.icon.as_ref().map_or_else(
        || meridian_toolkit::icon("application-x-executable-symbolic", 32.0).into(),
        |icon| gio_icon(icon, 32.0),
    );
    let subtitle = if app.settings.boolean("enable") {
        String::new()
    } else {
        gettext("Off")
    };
    let mut switches: Vec<View<Message>> = APP_SWITCHES
        .iter()
        .map(|&(key, title)| switch(&app.settings, key, gettext(title), ""))
        .collect();
    if ui.motor() {
        let vibrate = unlisted_switch(
            &own.apps_without_vibration,
            |own| &mut own.apps_without_vibration,
            gettext("Vibrate"),
            &app.child,
        );
        // Beside Sound, which it goes with.
        switches.insert(3, vibrate.key("apps-without-vibration"));
    }
    switches.push(
        unlisted_switch(
            &own.apps_without_dots,
            |own| &mut own.apps_without_dots,
            gettext("Notification Dot"),
            &app.child,
        )
        .key("apps-without-dots"),
    );
    expander_row(
        app.name.clone(),
        expanded,
        Message::Expand(id.clone(), !expanded),
        switches,
    )
    .subtitle(subtitle)
    .prefix(icon)
    .key(id)
    .into()
}

fn unlisted_switch(
    without: &[String],
    list: fn(&mut groups::Notifications) -> &mut Vec<String>,
    title: String,
    child: &str,
) -> View<Message> {
    let on = !without.iter().any(|app| app == child);
    let child = child.to_owned();
    switch_row(
        title,
        on,
        config::changing::<groups::Notifications>(move |own| {
            let without = list(own);
            without.retain(|app| *app != child);
            if on {
                without.push(child.clone());
            }
        }),
    )
    .into()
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
