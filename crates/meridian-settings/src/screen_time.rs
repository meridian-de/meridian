//! Screen time, once the user keeps it: a bar for each of the last seven
//! days, and for the day chosen, each app with its time in front, as the
//! compositor writes them down in a keyfile, a group to a day.

use jiff::civil;
use meridian_i18n::tr;
use meridian_time::Written;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use meridian_config::groups::Privacy;
use meridian_toolkit::{
    Align, Answer, Insets, Paint, Sender, View, Widget, WidgetAccess, WidgetInput, WidgetLayout,
    WidgetLook, alert, card_list, column, desktop_icon, empty, icon, label, level_bar, list_row,
    overlay, paint, row, section, sections, style::DIM, switch_row,
};

use crate::{
    config,
    rows::app_name_and_icon,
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
    file: PathBuf,
    days: BTreeMap<String, Day>,
    chosen: String,
    asking: bool,
    _following: Option<meridian_toolkit::Task>,
}

pub fn page(sender: &Sender<Shown>) -> Box<dyn Page> {
    let file = glib::user_state_dir().join("meridian").join("screen-time");
    let following = follow(&file, sender);
    Box::new(ScreenTime {
        days: read(&file),
        file,
        chosen: day_name(today(), 0),
        asking: false,
        _following: following,
    })
}

fn follow(file: &Path, sender: &Sender<Shown>) -> Option<meridian_toolkit::Task> {
    let mut watch = meridian_files::Watch::new()
        .and_then(|mut watch| watch.file(file).map(|()| watch))
        .inspect_err(|error| tracing::warn!("cannot follow {}: {error}", file.display()))
        .ok()?;
    let told = sender.clone();
    Some(sender.spawn(async move {
        loop {
            match watch.next().await {
                Ok(_) => told.send(Shown::ScreenTime(Message::Read)),
                Err(error) => {
                    tracing::warn!("the screen time file is not followed: {error}");
                    return std::future::pending().await;
                }
            }
        }
    }))
}

impl Page for ScreenTime {
    fn update(&mut self, _: &Ui, message: &Shown) {
        let message = match message {
            Shown::ScreenTime(message) => message,
            Shown::Escape if self.asking => &Message::Cancel,
            _ => return,
        };
        match message {
            Message::Keep(true) => config::change::<Privacy>(|privacy| privacy.screen_time = true),
            // Turned off, what was kept is forgotten, so that is asked first.
            Message::Keep(false) => self.asking = true,
            Message::Forget => {
                self.asking = false;
                config::change::<Privacy>(|privacy| privacy.screen_time = false);
            }
            Message::Cancel => self.asking = false,
            Message::Choose(day) => self.chosen.clone_from(day),
            Message::Read => self.days = read(&self.file),
        }
    }

    fn view(&self, _: &Ui) -> View<Shown> {
        let kept = config::get::<Privacy>().screen_time;
        let locked = config::locked::<Privacy>(|privacy| privacy.screen_time = !kept);
        let mut groups: Vec<View<_>> = vec![
            section("")
                .rows([switch_row(
                    tr!("keep-screen-time"),
                    kept,
                    Shown::ScreenTime(Message::Keep(!kept)),
                )
                .subtitle(config::subtitle_of(
                    locked,
                    tr!("how-long-the-screen-is-on"),
                ))
                .enabled(!locked)])
                .key("keep")
                .into(),
        ];
        if kept {
            groups.push(
                section(tr!("last-seven-days"))
                    .content(self.week())
                    .key("week")
                    .into(),
            );
            groups.push(self.day().key("day"));
        }
        sections(groups).into()
    }

    fn dialog(&self, _: &Ui) -> Option<View<Shown>> {
        self.asking.then(|| {
            alert(tr!("turn-off-screen-time"))
                .body(tr!("the-screen-time-kept-on-this"))
                .answer(
                    tr!("cancel"),
                    Answer::Plain,
                    Shown::ScreenTime(Message::Cancel),
                )
                .answer(
                    tr!("turn-off"),
                    Answer::Destructive,
                    Shown::ScreenTime(Message::Forget),
                )
                .into()
        })
    }
}

impl ScreenTime {
    fn week(&self) -> View<Shown> {
        let today = today();
        let shown: Vec<String> = (0..DAYS_SHOWN)
            .rev()
            .map(|back| day_name(today, back))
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
                paint::ACCENT
            } else {
                paint::ACCENT.opacity(0.45)
            };
            let bar = empty()
                .min_size(BAR, (share * TALLEST).round().max(4.0))
                .radius(BAR_RADIUS)
                .background(fill)
                .align(Align::Center, Align::End);
            overlay![
                column![
                    overlay![bar].min_size(0.0, TALLEST),
                    label(weekday(today, back))
                        .font(meridian_toolkit::Font::SMALL)
                        .opacity(DIM)
                        .align(Align::Center, Align::Center),
                ]
                .spacing(6.0)
                .margin(Insets {
                    top: 6.0,
                    bottom: 4.0,
                    ..Insets::default()
                })
            ]
            .radius(9.0)
            .hover_background(Paint::Foreground(0.07))
            .pressed_background(Paint::Foreground(0.16))
            .tooltip(describe(seconds))
            .on_press(Shown::ScreenTime(Message::Choose(day.clone())))
            .expand_width()
            .key(day.clone())
        });
        card_list([row(bars)
            .homogeneous()
            .spacing(6.0)
            .margin(Insets::all(WEEK_PADDING))])
        .into()
    }

    fn day(&self) -> View<Shown> {
        let today = today();
        let day = &self.chosen;
        let title = if *day == day_name(today, 0) {
            tr!("today")
        } else if *day == day_name(today, 1) {
            tr!("yesterday")
        } else {
            day.parse::<civil::Date>().map_or_else(
                |_| day.clone(),
                |date| meridian_time::date(date, Written::WeekdayDayMonth),
            )
        };
        let times = self.days.get(day);
        let total = times
            .and_then(|times| times.get(TOTAL))
            .copied()
            .unwrap_or(0);
        let description = if total == 0 {
            tr!("nothing-kept")
        } else {
            tr!("time-in-all", time = &describe(total))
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
                app_row(app, seconds, share)
            })
            .collect();
        let content = (!rows.is_empty()).then(|| card_list(rows));
        section(title)
            .description(description)
            .contents(content)
            .into()
    }
}

fn app_row(app: &str, seconds: u64, share: f32) -> View<Shown> {
    let entry = meridian_desktop::apps::find(app);
    let (name, named) = app_name_and_icon(app, entry.as_ref());
    let icon = named.map_or_else(
        || icon("application-x-executable", 32.0).into(),
        |named| desktop_icon(&named, 32.0),
    );
    // Uses one neutral color at any duration because bars compare apps, with no alarm meaning.
    let bar = level_bar(share, 1.0).min_size(APP_BAR, 0.0);
    list_row(name.unwrap_or_else(|| app.to_owned()))
        .prefix(icon)
        .suffix(bar)
        .suffix(
            label(describe(seconds))
                .align(Align::End, Align::Center)
                .min_size(90.0, 0.0),
        )
        .key(app.to_owned())
        .into()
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

fn today() -> civil::Date {
    meridian_time::now().date()
}

fn before(today: civil::Date, back: i32) -> Option<civil::Date> {
    today.checked_sub(jiff::Span::new().days(back)).ok()
}

fn day_name(today: civil::Date, back: i32) -> String {
    before(today, back)
        .map(|day| day.to_string())
        .unwrap_or_default()
}

fn weekday(today: civil::Date, back: i32) -> String {
    before(today, back)
        .map(|day| meridian_time::date(day, Written::ShortWeekday))
        .unwrap_or_default()
}

fn describe(seconds: u64) -> String {
    let minutes = seconds / 60;
    match (minutes / 60, minutes % 60) {
        (0, 0) => tr!("under-a-minute"),
        (0, minutes) => tr!("minutes-min", minutes = &minutes.to_string()),
        (hours, 0) => tr!("hours-h", hours = &hours.to_string()),
        (hours, minutes) => tr!(
            "hours-h-minutes-min",
            hours = &hours.to_string(),
            minutes = &minutes.to_string()
        ),
    }
}
