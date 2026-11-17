//! The system's clock, as timedated keeps it: set from the network or by
//! hand, and the time zone, chosen from those it lists.

use std::{rc::Rc, time::Duration};

use meridian_config::groups;
use meridian_i18n::gettext;
use meridian_toolkit::{
    Align, Axis, Insets, Keysym, Paint, Sender, Steps, Timer, View, Widget, WidgetInput,
    WidgetLayout, WidgetLook, button, column, dialog, grid, icon, label, list_row, overlay, paint,
    row, scroll, search_entry, section, sections, spin_button, switch_row,
};

use crate::{
    bus::{self, Properties, get},
    config,
    rows::{group, row_button},
    window::{Message as Shown, Page, Ui},
};

const TIMEDATED: &str = "org.freedesktop.timedate1";
const TIMEDATED_PATH: &str = "/org/freedesktop/timedate1";
const ZONES_WIDTH: f32 = 420.0;
const ZONES_HEIGHT: f32 = 400.0;
const ZONE: f32 = 40.0;
/// A day in the calendar of the dialog setting the time.
const DAY: f32 = 36.0;

/// What a zone chosen is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum For {
    TimeZone,
    Clock,
}

#[derive(Clone)]
pub enum Message {
    /// What timedated tells, none while it is not running.
    Timedated(Properties),
    Tick,
    Automatic(bool),
    Zones(For),
    Listed(Rc<[String]>),
    Search(String),
    Zone(String),
    SetTime,
    Month(i32),
    Day(i32),
    Hour(f64),
    Minute(f64),
    Set,
    Close,
}

enum Open {
    Zones { purpose: For, search: String },
    Time(Chosen),
}

struct Chosen {
    year: i32,
    month: i32,
    day: i32,
    hour: f64,
    minute: f64,
}

struct DateTime {
    sender: Sender<Shown>,
    timedated: Properties,
    zones: Option<Rc<[String]>>,
    open: Option<Open>,
    _clock: Timer,
}

pub fn page(sender: &Sender<Shown>) -> Box<dyn Page> {
    let told = sender.clone();
    bus::watch(
        (TIMEDATED, TIMEDATED_PATH, TIMEDATED),
        true,
        move |properties| {
            told.send(Shown::DateTime(Message::Timedated(properties.clone())));
        },
    );
    Box::new(DateTime {
        sender: sender.clone(),
        timedated: Properties::new(),
        zones: None,
        open: None,
        _clock: sender.every(Duration::from_secs(1), Shown::DateTime(Message::Tick)),
    })
}

impl DateTime {
    fn running(&self) -> bool {
        !self.timedated.is_empty()
    }

    fn flag(&self, name: &str) -> bool {
        get::<bool>(&self.timedated, name).unwrap_or(false)
    }

    fn list_zones(&self) {
        if self.zones.is_some() {
            return;
        }
        let sender = self.sender.clone();
        meridian_loop::spawn(async move {
            if let Some(zones) = time_zones().await {
                sender.send(Shown::DateTime(Message::Listed(zones)));
            }
        });
    }

    fn chosen(&mut self, zone: &str) {
        let Some(Open::Zones { purpose, .. }) = self.open.take() else {
            return;
        };
        match purpose {
            For::TimeZone => {
                call("SetTimezone", (zone.to_owned(), true));
            }
            For::Clock => {
                config::change::<groups::Panel>(|panel| {
                    if !panel.world_clocks.iter().any(|kept| kept == zone) {
                        panel.world_clocks.push(zone.to_owned());
                    }
                });
            }
        }
    }
}

impl Page for DateTime {
    fn update(&mut self, _: &Ui, message: &Shown) {
        let message = match message {
            Shown::DateTime(message) => message,
            Shown::Escape => &Message::Close,
            _ => return,
        };
        match message {
            Message::Timedated(properties) => self.timedated.clone_from(properties),
            Message::Tick => {}
            &Message::Automatic(on) => call("SetNTP", (on, true)),
            &Message::Zones(purpose) => {
                self.open = Some(Open::Zones {
                    purpose,
                    search: String::new(),
                });
                self.list_zones();
            }
            Message::Listed(zones) => self.zones = Some(Rc::clone(zones)),
            Message::Search(text) => {
                if let Some(Open::Zones { search, .. }) = &mut self.open {
                    search.clone_from(text);
                }
            }
            Message::Zone(zone) => self.chosen(zone),
            Message::SetTime => {
                let now = meridian_time::now();
                self.open = Some(Open::Time(Chosen {
                    year: now.year().into(),
                    month: now.month().into(),
                    day: now.day().into(),
                    hour: f64::from(now.hour()),
                    minute: f64::from(now.minute()),
                }));
            }
            &Message::Month(by) => {
                if let Some(Open::Time(chosen)) = &mut self.open {
                    let months = chosen.year * 12 + chosen.month - 1 + by;
                    chosen.year = months.div_euclid(12);
                    chosen.month = months.rem_euclid(12) + 1;
                    chosen.day = chosen.day.min(days_in(chosen.year, chosen.month));
                }
            }
            &Message::Day(day) => {
                if let Some(Open::Time(chosen)) = &mut self.open {
                    chosen.day = day;
                }
            }
            &Message::Hour(hour) => {
                if let Some(Open::Time(chosen)) = &mut self.open {
                    chosen.hour = hour;
                }
            }
            &Message::Minute(minute) => {
                if let Some(Open::Time(chosen)) = &mut self.open {
                    chosen.minute = minute;
                }
            }
            Message::Set => {
                if let Some(Open::Time(chosen)) = self.open.take() {
                    if let Some(set) = local_time(&chosen) {
                        call("SetTime", (set.as_microsecond(), false, true));
                    } else {
                        tracing::warn!(
                            "no such time: {}-{}-{} {}:{}",
                            chosen.year,
                            chosen.month,
                            chosen.day,
                            chosen.hour,
                            chosen.minute
                        );
                    }
                }
            }
            Message::Close => self.open = None,
        }
    }

    fn view(&self, _: &Ui) -> View<Shown> {
        let mut groups = Vec::new();
        if self.running() {
            let ntp = self.flag("NTP");
            let mut rows: Vec<View<Shown>> = Vec::new();
            if self.flag("CanNTP") {
                rows.push(
                    switch_row(
                        gettext("Set Automatically"),
                        ntp,
                        Shown::DateTime(Message::Automatic(!ntp)),
                    )
                    .subtitle(gettext("From time servers on the network"))
                    .key("automatic")
                    .into(),
                );
            }
            let next = || icon("go-next-symbolic", 16.0);
            rows.push(
                list_row(gettext("Date & Time"))
                    .subtitle(now())
                    .suffix(next())
                    .on_press_maybe((!ntp).then_some(Shown::DateTime(Message::SetTime)))
                    .enabled(!ntp)
                    .opacity(if ntp {
                        meridian_toolkit::style::DISABLED
                    } else {
                        1.0
                    })
                    .key("now")
                    .into(),
            );
            let zone: Option<String> = get(&self.timedated, "Timezone");
            rows.push(
                list_row(gettext("Time Zone"))
                    .subtitle(zone.as_deref().map(describe_zone).unwrap_or_default())
                    .suffix(next())
                    .on_press(Shown::DateTime(Message::Zones(For::TimeZone)))
                    .key("zone")
                    .into(),
            );
            groups.push(group("", "", rows).key("time"));
        }
        {
            let clocks: Vec<View<Shown>> = config::get::<groups::Panel>()
                .world_clocks
                .into_iter()
                .map(|zone| {
                    let removed = zone.clone();
                    list_row(describe_zone(&zone))
                        .suffix(row_button(
                            "list-remove-symbolic",
                            &gettext("Remove"),
                            config::changing::<groups::Panel>(move |panel| {
                                panel.world_clocks.retain(|kept| *kept != removed);
                            }),
                        ))
                        .key(zone)
                })
                .map(Into::into)
                .collect();
            let running = self.running();
            let add = row_button(
                "list-add-symbolic",
                &gettext("Add City"),
                Shown::DateTime(Message::Zones(For::Clock)),
            )
            .enabled(running);
            let content = (!clocks.is_empty()).then(|| meridian_toolkit::card_list(clocks));
            groups.push(
                section(gettext("World Clocks"))
                    .description(gettext(
                        "Cities whose time the calendar shows under the month",
                    ))
                    .suffix(add)
                    .contents(content)
                    .key("clocks")
                    .into(),
            );
        }
        groups.push(
            section("")
                .description(gettext(
                    "How the clock shows the time is on the Panel page.",
                ))
                .key("note")
                .into(),
        );
        sections(groups).into()
    }

    fn dialog(&self, _: &Ui) -> Option<View<Shown>> {
        match self.open.as_ref()? {
            Open::Zones { purpose, search } => {
                let title = match purpose {
                    For::TimeZone => gettext("Time Zone"),
                    For::Clock => gettext("Add City"),
                };
                Some(zones_dialog(
                    title,
                    self.zones.as_deref(),
                    search,
                    |text| Shown::DateTime(Message::Search(text)),
                    |zone| Shown::DateTime(Message::Zone(zone)),
                    Shown::DateTime(Message::Close),
                ))
            }
            Open::Time(chosen) => Some(time_dialog(chosen)),
        }
    }
}

/// The time zones timedated lists.
pub async fn time_zones() -> Option<Rc<[String]>> {
    let connection = meridian_loop::bus::system().await.ok()?;
    let listed = connection
        .call_method(
            Some(TIMEDATED),
            TIMEDATED_PATH,
            Some(TIMEDATED),
            "ListTimezones",
            &(),
        )
        .await
        .and_then(|zones| zones.body().deserialize::<(Vec<String>,)>());
    match listed {
        Ok((zones,)) => Some(zones.into()),
        Err(error) => {
            tracing::warn!("timedated did not list the time zones: {error}");
            None
        }
    }
}

/// A dialog titled `title` listing `zones` with what is `search`ed for in
/// them, spaces as their underscores, a spinner while they are not read;
/// a zone pressed, or the first found as Enter is pressed, tells `picked`.
pub fn zones_dialog(
    title: String,
    zones: Option<&[String]>,
    search: &str,
    searched: impl Fn(String) -> Shown + 'static,
    picked: impl Fn(String) -> Shown + 'static,
    close: Shown,
) -> View<Shown> {
    let wanted = search.trim().replace(' ', "_").to_lowercase();
    let found: Vec<String> = zones
        .into_iter()
        .flatten()
        .filter(|zone| zone.to_lowercase().contains(&wanted))
        .cloned()
        .collect();
    let first = found.first().cloned();
    let list = if zones.is_some() {
        scroll(
            Axis::Down,
            column(found.into_iter().map(|zone| {
                overlay![
                    label(zone.replace('_', " "))
                        .ellipsize()
                        .align(Align::Start, Align::Center)
                        .margin(Insets {
                            left: 12.0,
                            right: 12.0,
                            ..Insets::default()
                        })
                ]
                .min_size(0.0, ZONE)
                .radius(8.0)
                .hover_background(Paint::Foreground(0.05))
                .pressed_background(Paint::Foreground(0.1))
                .on_press(picked(zone.clone()))
                .key(zone)
            }))
            .arrow_navigation(),
        )
        .into()
    } else {
        overlay![meridian_toolkit::spinner().align(Align::Center, Align::Center)]
    };
    let content = column![
        search_entry(search, gettext("Search for a city or region"), searched).key("search"),
        list.expand().key("list"),
    ]
    .spacing(6.0)
    .margin(Insets::all(6.0))
    .min_size(0.0, ZONES_HEIGHT)
    .on_key(move |keystroke| {
        let entered =
            keystroke.pressed && matches!(keystroke.keysym, Keysym::Return | Keysym::KP_Enter);
        entered.then(|| first.clone()).flatten().map(&picked)
    });
    dialog(title, ZONES_WIDTH, close, content)
}

fn time_dialog(chosen: &Chosen) -> View<Shown> {
    let first = first_of(chosen.year, chosen.month);
    let title = first
        .map(|first| meridian_time::date(first, meridian_time::Written::MonthYear))
        .unwrap_or_default();
    let turn = |name: &str, by: i32| row_button(name, "", Shown::DateTime(Message::Month(by)));
    let heading = row![
        turn("go-previous-symbolic", -1),
        label(title)
            .font(meridian_toolkit::Font::HEADING)
            .align(Align::Center, Align::Center)
            .expand_width(),
        turn("go-next-symbolic", 1),
    ];
    // Weeks start on Monday.
    let lead = first.map_or(0, |first| {
        i32::from(first.weekday().to_monday_zero_offset())
    });
    let mut cells: Vec<View<_>> = Vec::new();
    for at in 0..7 {
        // 2024-01-01 is a Monday.
        let day = meridian_time::date(
            jiff::civil::date(2024, 1, 1 + i8::try_from(at).unwrap_or(0)),
            meridian_time::Written::ShortWeekday,
        );
        cells.push(
            label(day)
                .opacity(meridian_toolkit::style::DIM)
                .align(Align::Center, Align::Center)
                .cell(at, 0, 1, 1)
                .key(("weekday", at))
                .into(),
        );
    }
    for day in 1..=days_in(chosen.year, chosen.month) {
        let at = usize::try_from(lead + day - 1).unwrap_or_default();
        let picked = day == chosen.day;
        let cell = overlay![label(day.to_string()).align(Align::Center, Align::Center)]
            .min_size(DAY, DAY)
            .radius(DAY / 2.0)
            .hover_background(Paint::Foreground(0.07))
            .pressed_background(Paint::Foreground(0.16))
            .on_press(Shown::DateTime(Message::Day(day)))
            .cell(at % 7, at / 7 + 1, 1, 1)
            .key(("day", day));
        cells.push(if picked {
            cell.background(paint::ACCENT).foreground(paint::ON_ACCENT)
        } else {
            cell
        });
    }
    let time = row![
        spin_button(chosen.hour, Steps::new(0.0, 23.0, 1.0).wrapping(), |hour| {
            Shown::DateTime(Message::Hour(hour))
        })
        .shown_as(format!("{:02}", chosen.hour))
        .key("hour"),
        label(":").align(Align::Center, Align::Center),
        spin_button(
            chosen.minute,
            Steps::new(0.0, 59.0, 1.0).wrapping(),
            |minute| { Shown::DateTime(Message::Minute(minute)) }
        )
        .shown_as(format!("{:02}", chosen.minute))
        .key("minute"),
    ]
    .spacing(6.0)
    .align(Align::Center, Align::Center);
    let content = column![
        heading.key("heading"),
        grid(cells).key("days"),
        time.key("time"),
        button(gettext("Set"))
            .large()
            .suggested()
            .on_press(Shown::DateTime(Message::Set))
            .key("set"),
    ]
    .spacing(18.0)
    .margin(Insets::all(18.0));
    dialog(
        gettext("Date & Time"),
        0.0,
        Shown::DateTime(Message::Close),
        content,
    )
}

fn first_of(year: i32, month: i32) -> Option<jiff::civil::Date> {
    jiff::civil::Date::new(i16::try_from(year).ok()?, i8::try_from(month).ok()?, 1).ok()
}

fn days_in(year: i32, month: i32) -> i32 {
    first_of(year, month).map_or(31, |first| first.days_in_month().into())
}

fn local_time(chosen: &Chosen) -> Option<jiff::Timestamp> {
    #[expect(clippy::cast_possible_truncation, reason = "an hour and a minute")]
    let at = jiff::civil::DateTime::new(
        chosen.year.try_into().ok()?,
        chosen.month.try_into().ok()?,
        chosen.day.try_into().ok()?,
        chosen.hour as i8,
        chosen.minute as i8,
        0,
        0,
    )
    .ok()?;
    at.to_zoned_datetime(jiff::tz::TimeZone::system())
        .ok()
        .map(|at| at.timestamp())
}

fn call(method: &'static str, body: impl serde::Serialize + zbus::zvariant::DynamicType + 'static) {
    meridian_loop::spawn(async move {
        let asked = async {
            let connection = meridian_loop::bus::system().await?;
            let names = (TIMEDATED, TIMEDATED_PATH, TIMEDATED);
            meridian_loop::bus::ask_authorized::<()>(&connection, names, method, &body).await
        };
        if let Err(error) = asked.await {
            tracing::warn!("timedated did not {method}: {error}");
        }
    });
}

fn now() -> String {
    let clock = match config::get::<groups::Panel>().clock_format {
        groups::HourFormat::TwelveHour => meridian_time::Clock::TwelveHour,
        groups::HourFormat::TwentyFourHour => meridian_time::Clock::TwentyFourHour,
    };
    meridian_time::date_time(
        meridian_time::now().datetime(),
        meridian_time::Written::WeekdayDayMonthYear,
        clock,
    )
}

/// Europe/Kyiv as "Kyiv, Europe (EEST, UTC+03:00)".
pub fn describe_zone(zone: &str) -> String {
    let (region, city) = zone.rsplit_once('/').unwrap_or(("", zone));
    let place = if region.is_empty() {
        city.replace('_', " ")
    } else {
        format!("{}, {}", city.replace('_', " "), region.replace('_', " "))
    };
    let offset = meridian_time::zone(zone).map(|zone| {
        meridian_time::now()
            .with_time_zone(zone)
            .strftime("%Z, UTC%:z")
            .to_string()
    });
    match offset {
        Some(offset) => format!("{place} ({offset})"),
        None => place,
    }
}
