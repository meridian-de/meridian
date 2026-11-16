//! Notifications: dots on the icons of apps with notifications, Do Not
//! Disturb, by hand and on a schedule, whether they show on the lock
//! screen, and what each app that sent one may do.

use meridian_toolkit::Widget;
use std::rc::Rc;

use gio::prelude::*;
use meridian_config::groups::{self, NotifyingApp, NotifyingApps, Toggles};
use meridian_i18n::gettext;
use meridian_toolkit::{
    Sender, View, expander_row, gio_icon, list_row, section, sections, switch_row,
};

use crate::{
    config,
    rows::{app_name_and_icon, clock, group},
    window::{Message, Page, Ui},
};

const SCHEDULE: &str = "schedule";

type List = fn(&mut groups::Notifications) -> &mut Vec<String>;

struct App {
    child: String,
    name: String,
    icon: Option<gio::Icon>,
}

struct Notifications {
    listed: Vec<NotifyingApp>,
    apps: Vec<App>,
}

pub fn page(_: &Sender<Message>) -> Box<dyn Page> {
    let mut page = Notifications {
        listed: Vec::new(),
        apps: Vec::new(),
    };
    page.read_apps();
    Box::new(page)
}

impl Notifications {
    fn read_apps(&mut self) {
        let listed = config::get::<NotifyingApps>().apps;
        if listed == self.listed {
            return;
        }
        self.apps = (listed.iter())
            .map(|app| {
                let (name, icon) = name_and_icon(&app.id, &app.name);
                App {
                    child: app.name.clone(),
                    name,
                    icon,
                }
            })
            .collect();
        self.listed = listed;
    }
}

impl Page for Notifications {
    fn update(&mut self, _: &Ui, message: &Message) {
        if let Message::Refresh = message {
            self.read_apps();
        }
    }

    fn view(&self, ui: &Ui) -> View<Message> {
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
        rows.push(config::switch::<Toggles>(
            |toggles| &mut toggles.do_not_disturb,
            "do-not-disturb",
            gettext("Do Not Disturb"),
            gettext("Only critical notifications show as banners, and none make a sound"),
        ));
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
        rows.push(config::switch::<groups::Notifications>(
            |own| &mut own.on_lock_screen,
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
    let subtitle = if own.apps_off.contains(&app.child) {
        gettext("Off")
    } else {
        String::new()
    };
    let switch = |without: &[String], list: List, title: String, key: &'static str| {
        unlisted_switch(without, list, title, &app.child).key(key)
    };
    let mut switches = vec![
        switch(
            &own.apps_off,
            |own| &mut own.apps_off,
            gettext("Notifications"),
            "enable",
        ),
        switch(
            &own.apps_without_banners,
            |own| &mut own.apps_without_banners,
            gettext("Banners"),
            "show-banners",
        ),
        switch(
            &own.apps_without_sound,
            |own| &mut own.apps_without_sound,
            gettext("Sound"),
            "enable-sound-alerts",
        ),
        switch(
            &own.apps_hidden_when_locked,
            |own| &mut own.apps_hidden_when_locked,
            gettext("On the Lock Screen"),
            "show-in-lock-screen",
        ),
    ];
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

fn unlisted_switch(without: &[String], list: List, title: String, child: &str) -> View<Message> {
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

fn name_and_icon(id: &str, child: &str) -> (String, Option<gio::Icon>) {
    let (name, icon) = if id.ends_with(".desktop") {
        let info = gio::AppInfo::all()
            .into_iter()
            .find(|info| info.id().is_some_and(|known| known == id));
        app_name_and_icon(id, info.as_ref())
    } else {
        (None, None)
    };
    let name = name.unwrap_or_else(|| {
        if id.is_empty() {
            child.to_owned()
        } else {
            id.to_owned()
        }
    });
    (name, icon)
}
