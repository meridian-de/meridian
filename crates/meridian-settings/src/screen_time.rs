//! Screen time, once the user keeps it: a bar for each of the last seven
//! days, and for the day chosen, each app with its time in front, as the
//! compositor writes them down in a keyfile, a group to a day.

use std::{
    cell::{OnceCell, RefCell},
    collections::BTreeMap,
    path::{Path, PathBuf},
    rc::Rc,
};

use adw::prelude::*;
use meridian_i18n::{gettext, gettext_f};

use crate::rows::{app_name_and_icon, builder, installed_settings, object};

/// The key a day's time in all is kept under, beside its apps' ids.
const TOTAL: &str = "total";
const DAYS_SHOWN: i32 = 7;
/// The height of the bar of the longest day.
const TALLEST: f64 = 120.0;

type Day = BTreeMap<String, u64>;

struct Week {
    file: PathBuf,
    bars: gtk::Box,
    day_group: adw::PreferencesGroup,
    apps: gtk::ListBox,
    chosen: RefCell<String>,
    monitor: OnceCell<gio::FileMonitor>,
}

pub fn page() -> gtk::Widget {
    let builder = builder("screen-time");
    let page = object(&builder, "page");
    let Some(behaviour) = installed_settings("org.meridian.behaviour") else {
        object::<gtk::Widget>(&builder, "keep_group").set_visible(false);
        return page;
    };
    let file = glib::user_state_dir().join("meridian").join("screen-time");
    let week = Rc::new(Week {
        file: file.clone(),
        bars: object(&builder, "week"),
        day_group: object(&builder, "day_group"),
        apps: object(&builder, "apps"),
        chosen: RefCell::new(day_name(&today(), 0)),
        monitor: OnceCell::new(),
    });
    let keep = object::<adw::SwitchRow>(&builder, "keep");
    behaviour.bind("screen-time", &keep, "active").get().build();
    // Turned off, what was kept is forgotten, so that is asked first.
    let kept = behaviour.clone();
    keep.connect_active_notify(move |keep| {
        if keep.is_active() == kept.boolean("screen-time") {
            return;
        }
        if keep.is_active() {
            let _ = kept.set_boolean("screen-time", true);
            return;
        }
        glib::spawn_future_local(ask_to_forget(kept.clone(), keep.clone()));
    });
    for group in ["week_group", "day_group"] {
        behaviour
            .bind(
                "screen-time",
                &object::<gtk::Widget>(&builder, group),
                "visible",
            )
            .get()
            .build();
    }
    match gio::File::for_path(&file)
        .monitor_file(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
    {
        Ok(monitor) => {
            let shown = Rc::clone(&week);
            monitor.connect_changed(move |_, _, _, _| shown.show());
            let _ = week.monitor.set(monitor);
        }
        Err(error) => tracing::warn!("cannot follow {}: {error}", file.display()),
    }
    week.show();
    page
}

async fn ask_to_forget(behaviour: gio::Settings, keep: adw::SwitchRow) {
    let alert = adw::AlertDialog::new(
        Some(&gettext("Turn Off Screen Time?")),
        Some(&gettext(
            "The screen time kept on this computer is forgotten, and cannot be brought back.",
        )),
    );
    alert.add_response("cancel", &gettext("_Cancel"));
    alert.add_response("forget", &gettext("_Turn Off"));
    alert.set_response_appearance("forget", adw::ResponseAppearance::Destructive);
    alert.set_close_response("cancel");
    if alert.choose_future(Some(&keep)).await == "forget" {
        let _ = behaviour.set_boolean("screen-time", false);
    } else {
        keep.set_active(behaviour.boolean("screen-time"));
    }
}

impl Week {
    fn show(self: &Rc<Self>) {
        let days = read(&self.file);
        let today = today();
        let shown: Vec<String> = (0..DAYS_SHOWN)
            .rev()
            .map(|back| day_name(&today, back))
            .collect();
        let longest = shown
            .iter()
            .filter_map(|day| days.get(day)?.get(TOTAL).copied())
            .max()
            .unwrap_or(0)
            .max(1);
        while let Some(bar) = self.bars.first_child() {
            self.bars.remove(&bar);
        }
        for (back, day) in (0..DAYS_SHOWN).rev().zip(&shown) {
            let seconds = days
                .get(day)
                .and_then(|times| times.get(TOTAL))
                .copied()
                .unwrap_or(0);
            self.bars.append(&self.bar(
                day,
                &weekday(&today, back),
                seconds,
                seconds as f64 / longest as f64,
            ));
        }
        let chosen = self.chosen.borrow().clone();
        self.show_day(&today, &chosen, days.get(&chosen));
    }

    fn bar(self: &Rc<Self>, day: &str, weekday: &str, seconds: u64, share: f64) -> gtk::Button {
        let column = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let bar = gtk::Box::builder()
            .css_classes(["screen-time-bar"])
            .halign(gtk::Align::Center)
            .valign(gtk::Align::End)
            .height_request((share * TALLEST).round().max(4.0) as i32)
            .build();
        let room = gtk::Box::builder().height_request(TALLEST as i32).build();
        room.append(&bar);
        bar.set_hexpand(true);
        column.append(&room);
        column.append(
            &gtk::Label::builder()
                .label(weekday)
                .css_classes(["dim-label", "caption"])
                .build(),
        );
        let button = gtk::Button::builder()
            .child(&column)
            .css_classes(["flat", "screen-time-day"])
            .tooltip_text(describe(seconds))
            .build();
        if *self.chosen.borrow() == day {
            button.add_css_class("chosen");
        }
        let (week, day) = (Rc::downgrade(self), day.to_owned());
        button.connect_clicked(move |_| {
            if let Some(week) = week.upgrade() {
                week.chosen.replace(day.clone());
                week.show();
            }
        });
        button
    }

    fn show_day(&self, today: &glib::DateTime, day: &str, times: Option<&Day>) {
        let date = glib::DateTime::from_iso8601(
            &format!("{day}T12:00:00"),
            Some(&glib::TimeZone::local()),
        )
        .ok();
        let title = if day == day_name(today, 0) {
            gettext("Today")
        } else if day == day_name(today, 1) {
            gettext("Yesterday")
        } else {
            date.and_then(|date| date.format("%A, %-d %B").ok())
                .map_or_else(|| day.to_owned(), Into::into)
        };
        self.day_group.set_title(&title);
        let total = times
            .and_then(|times| times.get(TOTAL))
            .copied()
            .unwrap_or(0);
        self.day_group.set_description(Some(&if total == 0 {
            gettext("Nothing kept")
        } else {
            gettext_f("{time} in all", &[("time", &describe(total))])
        }));
        self.apps.remove_all();
        let mut apps: Vec<(&String, u64)> = times
            .into_iter()
            .flatten()
            .filter(|(app, _)| *app != TOTAL)
            .map(|(app, &seconds)| (app, seconds))
            .filter(|&(_, seconds)| seconds >= 60)
            .collect();
        apps.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        self.apps.set_visible(!apps.is_empty());
        let longest = apps.first().map_or(1, |&(_, seconds)| seconds.max(1));
        for (app, seconds) in apps {
            self.apps
                .append(&app_row(app, seconds, seconds as f64 / longest as f64));
        }
    }
}

fn app_row(app: &str, seconds: u64, share: f64) -> adw::ActionRow {
    let entry = gio_unix::DesktopAppInfo::new(&format!("{app}.desktop"));
    let (name, named) = app_name_and_icon(app, entry.as_ref());
    let row = adw::ActionRow::builder()
        .title(name.unwrap_or_else(|| app.to_owned()))
        .build();
    let icon = gtk::Image::builder().pixel_size(32).build();
    match named {
        Some(named) => icon.set_from_gicon(&named),
        None => icon.set_icon_name(Some("application-x-executable")),
    }
    row.add_prefix(&icon);
    let level = gtk::LevelBar::builder()
        .value(share)
        .width_request(120)
        .valign(gtk::Align::Center)
        .build();
    // Uses one neutral color at any duration because bars compare apps, with no alarm meaning.
    for offset in [
        gtk::LEVEL_BAR_OFFSET_LOW,
        gtk::LEVEL_BAR_OFFSET_HIGH,
        gtk::LEVEL_BAR_OFFSET_FULL,
    ] {
        level.remove_offset_value(Some(offset));
    }
    row.add_suffix(&level);
    row.add_suffix(
        &gtk::Label::builder()
            .label(describe(seconds))
            .width_chars(10)
            .xalign(1.0)
            .build(),
    );
    row
}

fn read(file: &Path) -> BTreeMap<String, Day> {
    let keyfile = glib::KeyFile::new();
    if keyfile
        .load_from_file(file, glib::KeyFileFlags::NONE)
        .is_err()
    {
        return BTreeMap::new();
    }
    keyfile
        .groups()
        .iter()
        .map(|day| {
            let times = keyfile
                .keys(day)
                .map(|apps| {
                    apps.iter()
                        .filter_map(|app| Some((app.to_string(), keyfile.uint64(day, app).ok()?)))
                        .collect()
                })
                .unwrap_or_default();
            (day.to_string(), times)
        })
        .collect()
}

fn today() -> glib::DateTime {
    glib::DateTime::now_local().expect("the local time")
}

fn day_name(today: &glib::DateTime, back: i32) -> String {
    today
        .add_days(-back)
        .and_then(|day| day.format("%F"))
        .map(Into::into)
        .unwrap_or_default()
}

fn weekday(today: &glib::DateTime, back: i32) -> String {
    today
        .add_days(-back)
        .and_then(|day| day.format("%a"))
        .map(Into::into)
        .unwrap_or_default()
}

fn describe(seconds: u64) -> String {
    let minutes = seconds / 60;
    match (minutes / 60, minutes % 60) {
        (0, 0) => gettext("Under a minute"),
        (0, minutes) => gettext_f("{minutes} min", &[("minutes", &minutes.to_string())]),
        (hours, 0) => gettext_f("{hours} h", &[("hours", &hours.to_string())]),
        (hours, minutes) => gettext_f(
            "{hours} h {minutes} min",
            &[
                ("hours", &hours.to_string()),
                ("minutes", &minutes.to_string()),
            ],
        ),
    }
}
