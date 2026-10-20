//! The system's clock, as timedated keeps it: set from the network or by
//! hand, and the time zone, chosen from those it lists.

use std::{rc::Rc, time::Duration};

use gio::prelude::*;
use meridian_i18n::gettext;
use meridian_toolkit::{
    Align, Axis, Keysym, Paint, Sender, Sides, Steps, Timer, View, action_row, card_button, column,
    dialog, grid, icon, label, overlay, preferences_group, preferences_page, row, scroll,
    search_entry, spin_button, style::Style, switch_row,
};

use crate::{
    rows::{group, installed_settings, row_button, write},
    window::{Message as Shown, Page, Ui},
};

const TIMEDATED: &str = "org.freedesktop.timedate1";
const TIMEDATED_PATH: &str = "/org/freedesktop/timedate1";
const WORLD_CLOCKS: &str = "world-clocks";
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
    Timedated(gio::DBusProxy),
    Changed,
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
    proxy: Option<gio::DBusProxy>,
    interface: Option<gio::Settings>,
    panel: Option<gio::Settings>,
    zones: Option<Rc<[String]>>,
    open: Option<Open>,
    _clock: Timer,
}

pub fn page(sender: &Sender<Shown>) -> Box<dyn Page> {
    let told = sender.clone();
    glib::spawn_future_local(async move {
        let Ok(proxy) = gio::DBusProxy::for_bus_future(
            gio::BusType::System,
            gio::DBusProxyFlags::NONE,
            None,
            TIMEDATED,
            TIMEDATED_PATH,
            TIMEDATED,
        )
        .await
        else {
            return;
        };
        told.send(Shown::DateTime(Message::Timedated(proxy.clone())));
        let changed = told.clone();
        crate::rows::follow(&proxy, move |_| {
            changed.send(Shown::DateTime(Message::Changed));
        });
    });
    Box::new(DateTime {
        sender: sender.clone(),
        proxy: None,
        interface: installed_settings(sender, "org.gnome.desktop.interface"),
        panel: installed_settings(sender, "org.meridian.panel"),
        zones: None,
        open: None,
        _clock: sender.every(Duration::from_secs(1), Shown::DateTime(Message::Tick)),
    })
}

impl DateTime {
    fn running(&self) -> Option<&gio::DBusProxy> {
        self.proxy
            .as_ref()
            .filter(|proxy| proxy.name_owner().is_some())
    }

    fn list_zones(&self) {
        if self.zones.is_some() {
            return;
        }
        let sender = self.sender.clone();
        glib::spawn_future_local(async move {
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
                if let Some(proxy) = &self.proxy {
                    call(proxy, "SetTimezone", &(zone, true).to_variant());
                }
            }
            For::Clock => {
                if let Some(panel) = &self.panel {
                    let mut zones: Vec<String> = panel
                        .strv(WORLD_CLOCKS)
                        .iter()
                        .map(ToString::to_string)
                        .collect();
                    if !zones.iter().any(|kept| kept == zone) {
                        zones.push(zone.to_owned());
                        write(panel, WORLD_CLOCKS, &zones.to_variant());
                    }
                }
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
            Message::Timedated(proxy) => self.proxy = Some(proxy.clone()),
            Message::Changed | Message::Tick => {}
            &Message::Automatic(on) => {
                if let Some(proxy) = &self.proxy {
                    call(proxy, "SetNTP", &(on, true).to_variant());
                }
            }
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
                let now = glib::DateTime::now_local().ok();
                let part = |read: fn(&glib::DateTime) -> i32, otherwise| {
                    now.as_ref().map_or(otherwise, read)
                };
                self.open = Some(Open::Time(Chosen {
                    year: part(glib::DateTime::year, 2000),
                    month: part(glib::DateTime::month, 1),
                    day: part(glib::DateTime::day_of_month, 1),
                    hour: f64::from(part(glib::DateTime::hour, 0)),
                    minute: f64::from(part(glib::DateTime::minute, 0)),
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
                if let (Some(Open::Time(chosen)), Some(proxy)) = (self.open.take(), &self.proxy) {
                    #[expect(clippy::cast_possible_truncation, reason = "an hour and a minute")]
                    let set = glib::DateTime::from_local(
                        chosen.year,
                        chosen.month,
                        chosen.day,
                        chosen.hour as i32,
                        chosen.minute as i32,
                        0.0,
                    );
                    match set {
                        Ok(set) => call(
                            proxy,
                            "SetTime",
                            &(set.to_unix() * 1_000_000, false, true).to_variant(),
                        ),
                        Err(error) => tracing::warn!("no such time: {error}"),
                    }
                }
            }
            Message::Close => self.open = None,
        }
    }

    #[expect(clippy::too_many_lines, reason = "a row for each setting it shows")]
    fn view(&self, _: &Ui, style: &Style) -> View<Shown> {
        let mut groups = Vec::new();
        if let Some(proxy) = self.running() {
            let ntp = flag(proxy, "NTP");
            let mut rows = Vec::new();
            if flag(proxy, "CanNTP") {
                rows.push(
                    switch_row(
                        style,
                        gettext("Set Automatically"),
                        gettext("From time servers on the network"),
                        ntp,
                        Shown::DateTime(Message::Automatic(!ntp)),
                    )
                    .key("automatic"),
                );
            }
            let next = || icon("go-next-symbolic", 16.0);
            rows.push(
                action_row(
                    style,
                    gettext("Date & Time"),
                    now(self.interface.as_ref()),
                    [],
                    [next()],
                    (!ntp).then_some(Shown::DateTime(Message::SetTime)),
                )
                .sensitive(!ntp)
                .opacity(if ntp {
                    meridian_toolkit::style::DISABLED
                } else {
                    1.0
                })
                .key("now"),
            );
            let zone: Option<String> = proxy
                .cached_property("Timezone")
                .and_then(|zone| zone.get());
            rows.push(
                action_row(
                    style,
                    gettext("Time Zone"),
                    zone.as_deref().map(describe_zone).unwrap_or_default(),
                    [],
                    [next()],
                    Some(Shown::DateTime(Message::Zones(For::TimeZone))),
                )
                .key("zone"),
            );
            groups.push(group(style, "", "", rows).key("time"));
        }
        if let Some(panel) = &self.panel {
            let clocks: Vec<View<Shown>> = panel
                .strv(WORLD_CLOCKS)
                .iter()
                .map(|zone| {
                    let kept: Vec<String> = panel
                        .strv(WORLD_CLOCKS)
                        .iter()
                        .filter(|kept| kept.as_str() != zone.as_str())
                        .map(ToString::to_string)
                        .collect();
                    action_row(
                        style,
                        describe_zone(zone),
                        "",
                        [],
                        [row_button(
                            "list-remove-symbolic",
                            &gettext("Remove"),
                            Shown::Write(panel.clone(), WORLD_CLOCKS, kept.to_variant()),
                        )],
                        None,
                    )
                    .key(zone.to_string())
                })
                .collect();
            let running = self.running().is_some();
            let add = row_button(
                "list-add-symbolic",
                &gettext("Add City"),
                Shown::DateTime(Message::Zones(For::Clock)),
            )
            .sensitive(running);
            let content = (!clocks.is_empty())
                .then(|| meridian_toolkit::boxed_list(style, false, None, clocks));
            groups.push(
                preferences_group(
                    gettext("World Clocks"),
                    gettext("Cities whose time the calendar shows under the month"),
                    Some(add),
                    content,
                )
                .key("clocks"),
            );
        }
        groups.push(
            preferences_group(
                "",
                gettext("How the clock shows the time is on the Panel page."),
                None,
                [],
            )
            .key("note"),
        );
        preferences_page(groups)
    }

    fn dialog(&self, _: &Ui, style: &Style) -> Option<View<Shown>> {
        match self.open.as_ref()? {
            Open::Zones { purpose, search } => {
                let title = match purpose {
                    For::TimeZone => gettext("Time Zone"),
                    For::Clock => gettext("Add City"),
                };
                Some(zones_dialog(
                    style,
                    title,
                    self.zones.as_deref(),
                    search,
                    |text| Shown::DateTime(Message::Search(text)),
                    |zone| Shown::DateTime(Message::Zone(zone)),
                    Shown::DateTime(Message::Close),
                ))
            }
            Open::Time(chosen) => Some(time_dialog(style, chosen)),
        }
    }
}

/// The time zones timedated lists.
pub async fn time_zones() -> Option<Rc<[String]>> {
    let connection = gio::bus_get_future(gio::BusType::System).await.ok()?;
    match connection
        .call_future(
            Some(TIMEDATED),
            TIMEDATED_PATH,
            TIMEDATED,
            "ListTimezones",
            None,
            None,
            gio::DBusCallFlags::NONE,
            -1,
        )
        .await
    {
        Ok(zones) => zones.get::<(Vec<String>,)>().map(|(zones,)| zones.into()),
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
    style: &Style,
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
                overlay([label(zone.replace('_', " "))
                    .ellipsize()
                    .align(Align::Start, Align::Center)
                    .margin(Sides {
                        left: 12.0,
                        right: 12.0,
                        ..Sides::default()
                    })])
                .least(0.0, ZONE)
                .radius(8.0)
                .hovered_fill(Paint::Current(0.05))
                .pressed_fill(Paint::Current(0.1))
                .on_press(picked(zone.clone()))
                .key(zone)
            }))
            .arrows(),
        )
    } else {
        overlay([meridian_toolkit::spinner().align(Align::Center, Align::Center)])
    };
    let content = column([
        search_entry(search, gettext("Search for a city or region"), searched).key("search"),
        list.expand(true, true).key("list"),
    ])
    .spacing(6.0)
    .margin(Sides::all(6.0))
    .least(0.0, ZONES_HEIGHT)
    .on_key(move |keystroke| {
        let entered =
            keystroke.pressed && matches!(keystroke.keysym, Keysym::Return | Keysym::KP_Enter);
        entered.then(|| first.clone()).flatten().map(&picked)
    });
    dialog(style, title, ZONES_WIDTH, close, content)
}

fn time_dialog(style: &Style, chosen: &Chosen) -> View<Shown> {
    let title = glib::DateTime::from_local(chosen.year, chosen.month, 1, 0, 0, 0.0)
        .ok()
        .and_then(|first| first.format("%B %Y").ok())
        .map(|title| title.to_string())
        .unwrap_or_default();
    let turn = |name: &str, by: i32| row_button(name, "", Shown::DateTime(Message::Month(by)));
    let heading = row([
        turn("go-previous-symbolic", -1),
        label(title)
            .font(meridian_toolkit::HEADING_FONT)
            .align(Align::Center, Align::Center)
            .expand(true, false),
        turn("go-next-symbolic", 1),
    ]);
    let first = glib::DateTime::from_local(chosen.year, chosen.month, 1, 0, 0, 0.0).ok();
    // Weeks start on Monday.
    let lead = first.as_ref().map_or(0, |first| first.day_of_week() - 1);
    let mut cells = Vec::new();
    for (at, name) in ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"]
        .iter()
        .enumerate()
    {
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_possible_wrap,
            reason = "a week"
        )]
        let day = glib::DateTime::from_local(2024, 1, 1 + at as i32, 0, 0, 0.0)
            .ok()
            .and_then(|day| day.format("%a").ok())
            .map_or_else(|| (*name).to_owned(), |day| day.to_string());
        cells.push(
            label(day)
                .opacity(meridian_toolkit::style::DIM)
                .align(Align::Center, Align::Center)
                .cell(at, 0, 1, 1)
                .key(("weekday", at)),
        );
    }
    for day in 1..=days_in(chosen.year, chosen.month) {
        let at = usize::try_from(lead + day - 1).unwrap_or_default();
        let picked = day == chosen.day;
        let cell = overlay([label(day.to_string()).align(Align::Center, Align::Center)])
            .least(DAY, DAY)
            .radius(DAY / 2.0)
            .hovered_fill(Paint::Current(0.07))
            .pressed_fill(Paint::Current(0.16))
            .on_press(Shown::DateTime(Message::Day(day)))
            .cell(at % 7, at / 7 + 1, 1, 1)
            .key(("day", day));
        cells.push(if picked {
            cell.fill(style.accent.background)
                .foreground(style.accent.foreground)
        } else {
            cell
        });
    }
    let time = row([
        spin_button(
            &format!("{:02}", chosen.hour),
            chosen.hour,
            Steps::new(0.0, 23.0, 1.0).wrapping(),
            |_| Shown::Refresh,
            |hour| Shown::DateTime(Message::Hour(hour)),
        )
        .key("hour"),
        label(":").align(Align::Center, Align::Center),
        spin_button(
            &format!("{:02}", chosen.minute),
            chosen.minute,
            Steps::new(0.0, 59.0, 1.0).wrapping(),
            |_| Shown::Refresh,
            |minute| Shown::DateTime(Message::Minute(minute)),
        )
        .key("minute"),
    ])
    .spacing(6.0)
    .align(Align::Center, Align::Center);
    let content = column([
        heading.key("heading"),
        grid(cells).key("days"),
        time.key("time"),
        card_button(style, gettext("Set"), false)
            .chosen(style, false)
            .on_press(Shown::DateTime(Message::Set))
            .key("set"),
    ])
    .spacing(18.0)
    .margin(Sides::all(18.0));
    dialog(
        style,
        gettext("Date & Time"),
        0.0,
        Shown::DateTime(Message::Close),
        content,
    )
}

fn days_in(year: i32, month: i32) -> i32 {
    let (next_year, next) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    glib::DateTime::from_local(next_year, next, 1, 0, 0, 0.0)
        .ok()
        .and_then(|next| next.add_days(-1).ok())
        .map_or(31, |last| last.day_of_month())
}

fn flag(proxy: &gio::DBusProxy, name: &str) -> bool {
    proxy
        .cached_property(name)
        .and_then(|value| value.get())
        .unwrap_or(false)
}

fn call(proxy: &gio::DBusProxy, method: &'static str, parameters: &glib::Variant) {
    let (proxy, parameters) = (proxy.clone(), parameters.clone());
    glib::spawn_future_local(async move {
        if let Err(error) = proxy
            .call_future(method, Some(&parameters), gio::DBusCallFlags::NONE, -1)
            .await
        {
            tracing::warn!("timedated did not {method}: {error}");
        }
    });
}

fn now(interface: Option<&gio::Settings>) -> String {
    let twelve = interface.is_some_and(|interface| interface.string("clock-format") == "12h");
    let format = if twelve {
        "%A, %-d %B %Y, %-I:%M %p"
    } else {
        "%A, %-d %B %Y, %H:%M"
    };
    glib::DateTime::now_local()
        .and_then(|now| now.format(format))
        .map(|now| now.to_string())
        .unwrap_or_default()
}

/// Europe/Kyiv as "Kyiv, Europe (EEST, UTC+03:00)".
pub fn describe_zone(zone: &str) -> String {
    let (region, city) = zone.rsplit_once('/').unwrap_or(("", zone));
    let place = if region.is_empty() {
        city.replace('_', " ")
    } else {
        format!("{}, {}", city.replace('_', " "), region.replace('_', " "))
    };
    let offset = glib::TimeZone::from_identifier(Some(zone))
        .and_then(|zone| glib::DateTime::now(&zone).ok())
        .and_then(|now| now.format("%Z, UTC%:z").ok());
    match offset {
        Some(offset) => format!("{place} ({offset})"),
        None => place,
    }
}
