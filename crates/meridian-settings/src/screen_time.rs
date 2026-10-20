//! Screen time, once the user keeps it: a bar for each of the last seven
//! days, and for the day chosen, each app with its time in front, as the
//! compositor writes them down in a keyfile, a group to a day.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use gio::prelude::*;
use meridian_i18n::{gettext, gettext_f};
use meridian_toolkit::{
    Align, Answer, Paint, Sender, Sides, View, action_row, alert, boxed_list, column, empty,
    gio_icon, icon, label, level, overlay, preferences_group, preferences_page, row,
    style::{DIM, Style},
    switch_row,
};

use crate::{
    rows::{app_name_and_icon, installed_settings},
    window::{Message as Shown, Page, Ui},
};

/// The key a day's time in all is kept under, beside its apps' ids.
const TOTAL: &str = "total";
const DAYS_SHOWN: i32 = 7;
/// The height of the bar of the longest day, how wide and round a bar is,
/// and how far the bars are from the card's edges.
const TALLEST: f32 = 120.0;
const BAR: f32 = 20.0;
const BAR_RADIUS: f32 = 6.0;
const WEEK_PADDING: f32 = 12.0;
const APP_BAR: f32 = 120.0;

type Day = BTreeMap<String, u64>;

#[derive(Clone)]
pub enum Message {
    Keep(bool),
    Forget,
    Cancel,
    Choose(String),
    Read,
}

struct ScreenTime {
    behaviour: Option<gio::Settings>,
    file: PathBuf,
    days: BTreeMap<String, Day>,
    chosen: String,
    asking: bool,
    _monitor: Option<gio::FileMonitor>,
}

pub fn page(sender: &Sender<Shown>) -> Box<dyn Page> {
    let file = glib::user_state_dir().join("meridian").join("screen-time");
    let monitor = match gio::File::for_path(&file)
        .monitor_file(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
    {
        Ok(monitor) => {
            let sender = sender.clone();
            monitor.connect_changed(move |_, _, _, _| {
                sender.send(Shown::ScreenTime(Message::Read));
            });
            Some(monitor)
        }
        Err(error) => {
            tracing::warn!("cannot follow {}: {error}", file.display());
            None
        }
    };
    Box::new(ScreenTime {
        behaviour: installed_settings(sender, "org.meridian.behaviour"),
        days: read(&file),
        file,
        chosen: day_name(&today(), 0),
        asking: false,
        _monitor: monitor,
    })
}

impl Page for ScreenTime {
    fn update(&mut self, _: &Ui, message: &Shown) {
        let message = match message {
            Shown::ScreenTime(message) => message,
            Shown::Escape if self.asking => &Message::Cancel,
            _ => return,
        };
        match message {
            Message::Keep(true) => {
                if let Some(behaviour) = &self.behaviour {
                    crate::rows::write(behaviour, "screen-time", &true.to_variant());
                }
            }
            // Turned off, what was kept is forgotten, so that is asked first.
            Message::Keep(false) => self.asking = true,
            Message::Forget => {
                self.asking = false;
                if let Some(behaviour) = &self.behaviour {
                    crate::rows::write(behaviour, "screen-time", &false.to_variant());
                }
            }
            Message::Cancel => self.asking = false,
            Message::Choose(day) => self.chosen.clone_from(day),
            Message::Read => self.days = read(&self.file),
        }
    }

    fn view(&self, _: &Ui, style: &Style) -> View<Shown> {
        let Some(behaviour) = &self.behaviour else {
            return preferences_page([]);
        };
        let kept = behaviour.boolean("screen-time");
        let mut groups = vec![
            preferences_group(
                "",
                "",
                None,
                [boxed_list(
                    style,
                    false,
                    None,
                    [switch_row(
                        style,
                        gettext("Keep Screen Time"),
                        gettext(
                            "How long the screen is on each day and each app is in front, kept on this computer for four weeks, and forgotten when turned off",
                        ),
                        kept,
                        Shown::ScreenTime(Message::Keep(!kept)),
                    )],
                )],
            )
            .key("keep"),
        ];
        if kept {
            groups.push(
                preferences_group(gettext("Last Seven Days"), "", None, [self.week(style)])
                    .key("week"),
            );
            groups.push(self.day(style).key("day"));
        }
        preferences_page(groups)
    }

    fn dialog(&self, _: &Ui, style: &Style) -> Option<View<Shown>> {
        self.asking.then(|| {
            alert(
                style,
                gettext("Turn Off Screen Time?"),
                gettext(
                    "The screen time kept on this computer is forgotten, and cannot be brought back.",
                ),
                None,
                vec![
                    (
                        gettext("Cancel"),
                        Answer::Plain,
                        Shown::ScreenTime(Message::Cancel),
                    ),
                    (
                        gettext("Turn Off"),
                        Answer::Destructive,
                        Shown::ScreenTime(Message::Forget),
                    ),
                ],
            )
        })
    }
}

impl ScreenTime {
    fn week(&self, style: &Style) -> View<Shown> {
        let today = today();
        let shown: Vec<String> = (0..DAYS_SHOWN)
            .rev()
            .map(|back| day_name(&today, back))
            .collect();
        let total = |day: &str| {
            self.days
                .get(day)
                .and_then(|times| times.get(TOTAL))
                .copied()
                .unwrap_or(0)
        };
        let longest = shown.iter().map(|day| total(day)).max().unwrap_or(0).max(1);
        let bars = (0..DAYS_SHOWN).rev().zip(&shown).map(|(back, day)| {
            let seconds = total(day);
            #[expect(clippy::cast_precision_loss, reason = "a share of a bar")]
            let share = seconds as f32 / longest as f32;
            let chosen = *day == self.chosen;
            let fill = if chosen {
                style.accent.background
            } else {
                let [red, green, blue, _] = style.accent.background;
                [red, green, blue, 0.45]
            };
            let bar = empty()
                .least(BAR, (share * TALLEST).round().max(4.0))
                .radius(BAR_RADIUS)
                .fill(fill)
                .align(Align::Center, Align::End);
            overlay([column([
                overlay([bar]).least(0.0, TALLEST),
                label(weekday(&today, back))
                    .font(meridian_toolkit::SMALL_FONT)
                    .opacity(DIM)
                    .align(Align::Center, Align::Center),
            ])
            .spacing(6.0)
            .margin(Sides {
                top: 6.0,
                bottom: 4.0,
                ..Sides::default()
            })])
            .radius(9.0)
            .hovered_fill(Paint::Current(0.07))
            .pressed_fill(Paint::Current(0.16))
            .tooltip(describe(seconds))
            .on_press(Shown::ScreenTime(Message::Choose(day.clone())))
            .expand(true, false)
            .key(day.clone())
        });
        boxed_list(
            style,
            false,
            None,
            [row(bars)
                .homogeneous()
                .spacing(6.0)
                .margin(Sides::all(WEEK_PADDING))],
        )
    }

    fn day(&self, style: &Style) -> View<Shown> {
        let today = today();
        let day = &self.chosen;
        let date = glib::DateTime::from_iso8601(
            &format!("{day}T12:00:00"),
            Some(&glib::TimeZone::local()),
        )
        .ok();
        let title = if *day == day_name(&today, 0) {
            gettext("Today")
        } else if *day == day_name(&today, 1) {
            gettext("Yesterday")
        } else {
            date.and_then(|date| date.format("%A, %-d %B").ok())
                .map_or_else(|| day.clone(), Into::into)
        };
        let times = self.days.get(day);
        let total = times
            .and_then(|times| times.get(TOTAL))
            .copied()
            .unwrap_or(0);
        let description = if total == 0 {
            gettext("Nothing kept")
        } else {
            gettext_f("{time} in all", &[("time", &describe(total))])
        };
        let mut apps: Vec<(&String, u64)> = times
            .into_iter()
            .flatten()
            .filter(|(app, _)| *app != TOTAL)
            .map(|(app, &seconds)| (app, seconds))
            .filter(|&(_, seconds)| seconds >= 60)
            .collect();
        apps.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        let longest = apps.first().map_or(1, |&(_, seconds)| seconds.max(1));
        let rows: Vec<View<Shown>> = apps
            .into_iter()
            .map(|(app, seconds)| {
                #[expect(clippy::cast_precision_loss, reason = "a share of a bar")]
                let share = seconds as f32 / longest as f32;
                app_row(style, app, seconds, share)
            })
            .collect();
        let content = (!rows.is_empty()).then(|| boxed_list(style, false, None, rows));
        preferences_group(title, description, None, content)
    }
}

fn app_row(style: &Style, app: &str, seconds: u64, share: f32) -> View<Shown> {
    let entry = gio_unix::DesktopAppInfo::new(&format!("{app}.desktop"));
    let (name, named) = app_name_and_icon(app, entry.as_ref());
    let icon = named.map_or_else(
        || icon("application-x-executable", 32.0),
        |named| gio_icon(&named, 32.0),
    );
    // Uses one neutral color at any duration because bars compare apps, with no alarm meaning.
    let bar = level(style, share, 1.0).least(APP_BAR, 0.0);
    action_row(
        style,
        name.unwrap_or_else(|| app.to_owned()),
        "",
        [icon],
        [
            bar,
            label(describe(seconds))
                .align(Align::End, Align::Center)
                .least(90.0, 0.0),
        ],
        None,
    )
    .key(app.to_owned())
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
