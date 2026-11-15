//! The clock's card: the day, the month around it with a dot on each day
//! something is on, the events of the day chosen, and the time in other
//! cities. Opened, it starts on today.

use std::rc::Rc;

use gio::prelude::*;
use meridian_i18n::gettext;
use meridian_toolkit::{
    Align, Font, Insets, Paint, View, Weight, WidgetAccess, WidgetInput, WidgetLayout, WidgetLook,
    WidgetMaterial, column, empty, grid, icon, label, menu_card, overlay, paint, row, style::DIM,
    swatch,
};

use super::{
    Bars, Message,
    events::{Event, Events},
};
use crate::motion::{has_key, settings_if_installed};

/// Rows of days, as many as any month takes.
const WEEKS: i32 = 6;
pub(super) const WEEK_NUMBERS: &str = "show-weekdate";
const WORLD_CLOCKS: &str = "world-clocks";
/// Around what the card holds, beyond a menu's own padding.
const CARD_PADDING: Insets = Insets {
    top: 4.0,
    right: 4.0,
    bottom: 0.0,
    left: 4.0,
};
const WEEKDAY_FONT: Font = Font::HEADING;
const DATE_FONT: Font = Font::BODY.weight(Weight::EXTRA_BOLD).size(16.5);
const TITLE_FONT: Font = Font::HEADING;
/// The days' names and the weeks' numbers, small, bold and dim.
const SMALL_FONT: Font = Font::HEADING.size(8.8).tabular();
const SMALL_OPACITY: f32 = 0.55;
const DAY_FONT: Font = Font::BODY.tabular();
const TODAY_FONT: Font = Font::HEADING.tabular();
const SUMMARY_FONT: Font = Font::HEADING;
const WHEN_FONT: Font = Font::BODY.size(9.9).tabular();
const WHEN_OPACITY: f32 = 0.65;
const CITY_TIME_FONT: Font = Font::BODY.weight(Weight::LIGHT).size(16.5).tabular();
const BESIDE: f32 = 6.0;
const DATE_BELOW: f32 = 10.0;
const HEADING_BELOW: f32 = 6.0;
const CONTROL: f32 = 28.0;
const CONTROL_SIDES: f32 = 12.0;
const HEADING_SPACING: f32 = 4.0;
/// A day: as wide as tall, and the room around it.
const DAY: f32 = 36.0;
const DAY_MARGIN: f32 = 1.0;
/// Of a day of another month, how much of the color drawn on it.
const OTHER_MONTH: f32 = 0.35;
/// The dot under a day with something on, and how far up from its bottom.
const DOT: f32 = 4.0;
const DOT_ABOVE: f32 = 3.0;
const NAME_BELOW: f32 = 4.0;
const WEEK_WIDTH: f32 = 24.0;
const BLOCK_ABOVE: f32 = 12.0;
const BLOCK_INSIDE: f32 = 6.0;
const BLOCK_RADIUS: f32 = 24.0;
const ROW_PADDING: Insets = Insets {
    top: 6.0,
    right: 16.0,
    bottom: 6.0,
    left: 16.0,
};
const EVENT_SPACING: f32 = 10.0;
const CITY_SPACING: f32 = 12.0;
const MARK: f32 = 8.0;
const NO_COLOR: [f32; 4] = [0.5, 0.5, 0.5, 1.0];

pub(super) struct Calendar {
    events: Rc<Events>,
    settings: Option<gio::Settings>,
    first_weekday: i32,
    today: Option<glib::DateTime>,
    month: Option<glib::DateTime>,
    first: Option<glib::DateTime>,
    chosen: Option<glib::DateTime>,
    read: Vec<Event>,
}

impl Default for Calendar {
    fn default() -> Self {
        Self {
            events: Rc::default(),
            settings: settings_if_installed("org.gnome.desktop.calendar")
                .filter(|settings| has_key(settings, WEEK_NUMBERS)),
            first_weekday: first_weekday(),
            today: None,
            month: None,
            first: None,
            chosen: None,
            read: Vec::new(),
        }
    }
}

impl Calendar {
    fn weeks_shown(&self) -> bool {
        self.settings
            .as_ref()
            .is_some_and(|settings| settings.boolean(WEEK_NUMBERS))
    }

    /// Tells `changed` each time the events or calendars change.
    pub fn follow_events(&self, changed: impl Fn() + 'static) {
        self.events.follow(changed);
    }

    /// Whether `now` is another day than the one shown as today.
    pub fn past(&self, now: &glib::DateTime) -> bool {
        self.today.as_ref().map(glib::DateTime::ymd) != Some(now.ymd())
    }
}

impl Bars {
    pub(super) fn show_today(&mut self) {
        let Ok(now) = glib::DateTime::now_local() else {
            return;
        };
        let (year, month, day) = now.ymd();
        let calendar = &mut self.calendar;
        calendar.today = midnight(year, month, day);
        calendar.chosen = midnight(year, month, day);
        calendar.month = midnight(year, month, 1);
        self.show_month();
    }

    pub(super) fn day_turned(&mut self) {
        let open = self
            .open
            .as_ref()
            .is_some_and(|open| meridian_applets::kind(&open.instance) == "clock");
        if !open {
            self.show_today();
            return;
        }
        if let Ok(now) = glib::DateTime::now_local() {
            let (year, month, day) = now.ymd();
            self.calendar.today = midnight(year, month, day);
        }
    }

    pub(super) fn turn(&mut self, months: i32) {
        let month = self
            .calendar
            .month
            .as_ref()
            .and_then(|month| month.add_months(months).ok());
        if month.is_some() {
            self.calendar.month = month;
            self.show_month();
        }
    }

    pub(super) fn choose(&mut self, index: i32) {
        let calendar = &mut self.calendar;
        let Some(day) = calendar
            .first
            .as_ref()
            .and_then(|first| first.add_days(index).ok())
        else {
            return;
        };
        let (year, month, _) = day.ymd();
        let turned = calendar.month.as_ref().map(glib::DateTime::ymd) != Some((year, month, 1));
        calendar.chosen = Some(day);
        if turned {
            calendar.month = midnight(year, month, 1);
            self.show_month();
        }
    }

    /// Lays the month out, and reads its events. Those read last stay until
    /// these are read, so that the list under the month does not drop out
    /// and come back.
    pub(super) fn show_month(&mut self) {
        let calendar = &mut self.calendar;
        let Some(month) = calendar.month.clone() else {
            return;
        };
        let back = (month.day_of_week() - calendar.first_weekday).rem_euclid(7);
        let Ok(first) = month.add_days(-back) else {
            return;
        };
        calendar.first = Some(first.clone());
        if let Ok(last) = first.add_days(WEEKS * 7) {
            let sender = self.sender.clone();
            calendar.events.read(first, last, move |events| {
                sender.send(Message::EventsRead(events));
            });
        }
    }

    pub(super) fn events_read(&mut self, events: Vec<Event>) {
        self.calendar.read = events;
    }

    pub(super) fn twelve_hour(&self) -> bool {
        self.interface.as_ref().is_some_and(|interface| {
            interface.has_key("clock-format") && interface.enum_("clock-format") == 1
        })
    }

    pub(super) fn calendar_card(&self) -> View<Message> {
        let Some(now) = &self.now else {
            return empty();
        };
        let beside = Insets {
            top: 0.0,
            right: BESIDE,
            bottom: 0.0,
            left: BESIDE,
        };
        let weekday = label(now.format("%A").map(String::from).unwrap_or_default())
            .font(WEEKDAY_FONT)
            .opacity(DIM)
            .align(Align::Start, Align::Center)
            .margin(beside);
        // Translators: the date, as strftime writes it.
        let date = label(
            now.format(&gettext("%B %-d %Y"))
                .map(String::from)
                .unwrap_or_default(),
        )
        .font(DATE_FONT)
        .align(Align::Start, Align::Center)
        .margin(Insets {
            bottom: DATE_BELOW,
            ..beside
        });
        let mut parts = vec![
            weekday.into(),
            date.into(),
            self.heading(),
            self.month_grid(),
        ];
        parts.extend(self.agenda());
        parts.extend(self.cities(now));
        menu_card(column(parts).margin(CARD_PADDING))
    }

    fn heading(&self) -> View<Message> {
        // Translators: a month and its year, as strftime writes them.
        let title = self
            .calendar
            .month
            .as_ref()
            .and_then(|month| month.format(&gettext("%B %Y")).ok())
            .map(String::from)
            .unwrap_or_default();
        let control = |content: View<Message>, sides: f32, pressed: Message| {
            overlay![
                content
                    .margin(Insets {
                        top: 0.0,
                        right: sides,
                        bottom: 0.0,
                        left: sides,
                    })
                    .align(Align::Center, Align::Center)
            ]
            .min_size(CONTROL, CONTROL)
            .radius(CONTROL / 2.0)
            .control(true)
            .focusable(false)
            .on_press(pressed)
            .align(Align::Start, Align::Center)
        };
        let arrow = |name: &str, tooltip: String, months: i32| {
            control(icon(name, 16.0).into(), 0.0, Message::Turn(months)).tooltip(tooltip)
        };
        row![
            // Taking no width, so that a long month's name never widens the
            // card past the month.
            label(title)
                .font(TITLE_FONT)
                .ellipsize()
                .max_text_width(0.0)
                .expand_width()
                .align(Align::Fill, Align::Center),
            control(
                label(gettext("Today")).into(),
                CONTROL_SIDES,
                Message::Today
            ),
            arrow("go-previous-symbolic", gettext("Previous Month"), -1),
            arrow("go-next-symbolic", gettext("Next Month"), 1),
        ]
        .spacing(HEADING_SPACING)
        .margin(Insets {
            top: 0.0,
            right: 0.0,
            bottom: HEADING_BELOW,
            left: BESIDE,
        })
        .into()
    }

    fn month_grid(&self) -> View<Message> {
        let calendar = &self.calendar;
        let Some(first) = calendar.first.clone() else {
            return empty();
        };
        let month = calendar.month.as_ref().map_or(0, glib::DateTime::month);
        let today = calendar.today.as_ref().map(glib::DateTime::ymd);
        let chosen = calendar.chosen.as_ref().map(glib::DateTime::ymd);
        let weeks = calendar.weeks_shown();
        let column_of = |column: i32| usize::try_from(column).unwrap_or(0) + usize::from(weeks);
        let small = |text: String| {
            label(text)
                .font(SMALL_FONT)
                .opacity(SMALL_OPACITY)
                .centered()
                .align(Align::Center, Align::Center)
        };
        let mut cells: Vec<View<_>> = Vec::new();
        for column in 0..7 {
            if let Some(name) = first
                .add_days(column)
                .ok()
                .and_then(|day| day.format("%a").ok())
            {
                cells.push(
                    small(name.into())
                        .margin(Insets {
                            bottom: NAME_BELOW,
                            ..Insets::default()
                        })
                        .cell(column_of(column), 0, 1, 1)
                        .into(),
                );
            }
        }
        for week in 0..WEEKS {
            let row = usize::try_from(week).unwrap_or(0) + 1;
            if weeks {
                // A week is the year's as its Thursday is.
                let thursday = (0..7)
                    .filter_map(|column| first.add_days(week * 7 + column).ok())
                    .find(|day| day.day_of_week() == 4);
                if let Some(thursday) = thursday {
                    cells.push(
                        small(thursday.week_of_year().to_string())
                            .min_size(WEEK_WIDTH, 0.0)
                            .cell(0, row, 1, 1)
                            .into(),
                    );
                }
            }
            for column in 0..7 {
                let index = week * 7 + column;
                let Ok(date) = first.add_days(index) else {
                    continue;
                };
                let ymd = Some(date.ymd());
                let next = date.add_days(1).ok();
                let busy = next
                    .is_some_and(|next| calendar.read.iter().any(|event| event.on(&date, &next)));
                cells.push(
                    day(
                        date.day_of_month(),
                        DayIs {
                            today: ymd == today,
                            chosen: ymd == chosen,
                            other_month: date.month() != month,
                            busy,
                        },
                        index,
                    )
                    .cell(column_of(column), row, 1, 1),
                );
            }
        }
        grid(cells).align(Align::Center, Align::Start).into()
    }

    fn agenda(&self) -> Option<View<Message>> {
        let calendar = &self.calendar;
        let chosen = calendar.chosen.as_ref()?;
        let next = chosen.add_days(1).ok()?;
        let format = if self.twelve_hour() {
            "%-l:%M %p"
        } else {
            "%H:%M"
        };
        let rows: Vec<View<Message>> = calendar
            .read
            .iter()
            .filter(|event| event.on(chosen, &next))
            .map(|event| {
                let whole_day = event.all_day || (event.start <= *chosen && event.end >= next);
                let when = if whole_day {
                    gettext("All Day")
                } else {
                    let time = |time: &glib::DateTime| {
                        time.format(format).map(String::from).unwrap_or_default()
                    };
                    format!("{} \u{2013} {}", time(&event.start), time(&event.end))
                };
                row![
                    swatch(event.color.unwrap_or(NO_COLOR))
                        .min_size(MARK, MARK)
                        .radius(MARK / 2.0)
                        .align(Align::Start, Align::Center),
                    label(event.summary.clone())
                        .font(SUMMARY_FONT)
                        .ellipsize()
                        .expand_width()
                        .align(Align::Fill, Align::Center),
                    label(when)
                        .font(WHEN_FONT)
                        .opacity(WHEN_OPACITY)
                        .align(Align::End, Align::Center),
                ]
                .spacing(EVENT_SPACING)
                .margin(ROW_PADDING)
            })
            .map(Into::into)
            .collect();
        (!rows.is_empty()).then(|| block(rows))
    }

    fn cities(&self, now: &glib::DateTime) -> Option<View<Message>> {
        let zones = self
            .settings
            .as_ref()
            .filter(|settings| has_key(settings, WORLD_CLOCKS))?
            .strv(WORLD_CLOCKS);
        let format = if self.twelve_hour() {
            "%-l:%M %p"
        } else {
            "%H:%M"
        };
        let local = now.ymd();
        let rows: Vec<View<Message>> = zones
            .iter()
            .filter_map(|name| {
                let name = name.as_str();
                let zone = glib::TimeZone::from_identifier(Some(name))?;
                let there = now.to_timezone(&zone).ok()?;
                let day = match days_between(local, there.ymd()) {
                    1 => gettext("Tomorrow"),
                    -1 => gettext("Yesterday"),
                    _ => gettext("Today"),
                };
                let ahead = (there.utc_offset().as_seconds() - now.utc_offset().as_seconds()) / 60;
                let when = if ahead == 0 {
                    day
                } else {
                    let sign = if ahead > 0 { '+' } else { '\u{2212}' };
                    let ahead = ahead.abs();
                    format!("{day}, {sign}{}:{:02}", ahead / 60, ahead % 60)
                };
                let time = there.format(format).map(String::from).unwrap_or_default();
                Some(
                    row![
                        column![
                            label(city_of(name))
                                .font(SUMMARY_FONT)
                                .ellipsize()
                                .align(Align::Start, Align::Center),
                            label(when)
                                .font(WHEN_FONT)
                                .opacity(WHEN_OPACITY)
                                .align(Align::Start, Align::Center),
                        ],
                        label(time)
                            .font(CITY_TIME_FONT)
                            .expand_width()
                            .align(Align::End, Align::Center),
                    ]
                    .spacing(CITY_SPACING)
                    .margin(ROW_PADDING),
                )
            })
            .map(Into::into)
            .collect();
        (!rows.is_empty()).then(|| block(rows))
    }
}

#[derive(Clone, Copy)]
struct DayIs {
    today: bool,
    chosen: bool,
    other_month: bool,
    busy: bool,
}

fn day(number: i32, is: DayIs, index: i32) -> View<Message> {
    let mut content: Vec<View<_>> = vec![
        label(number.to_string())
            .font(if is.today { TODAY_FONT } else { DAY_FONT })
            .centered()
            .align(Align::Center, Align::Center)
            .into(),
    ];
    content.push(
        empty()
            .min_size(DOT, DOT)
            .radius(DOT / 2.0)
            .background(Paint::Foreground(1.0))
            .opacity(if is.busy { 1.0 } else { 0.0 })
            .align(Align::Center, Align::End)
            .margin(Insets {
                bottom: DOT_ABOVE,
                ..Insets::default()
            }),
    );
    let day = overlay(content)
        .min_size(DAY, DAY)
        .radius(DAY / 2.0)
        .focusable(false)
        .on_press(Message::Choose(index))
        .margin(Insets::all(DAY_MARGIN));
    let day = if is.today {
        day.chosen(true).inset()
    } else if is.chosen {
        day.background(paint::CONTROL_HOVER)
            .hover_background(paint::CONTROL_HOVER)
            .pressed_background(paint::CONTROL_PRESSED)
            .inset()
    } else {
        day.item_control(true)
    };
    if is.other_month && !is.today {
        day.opacity(OTHER_MONTH)
    } else {
        day
    }
}

fn block(rows: Vec<View<Message>>) -> View<Message> {
    overlay![column(rows).margin(Insets {
        top: BLOCK_INSIDE,
        right: 0.0,
        bottom: BLOCK_INSIDE,
        left: 0.0,
    })]
    .radius(BLOCK_RADIUS)
    .background(paint::GLASS_CONTROL)
    .inset()
    .margin(Insets {
        top: BLOCK_ABOVE,
        ..Insets::default()
    })
}

fn city_of(zone: &str) -> String {
    zone.rsplit('/').next().unwrap_or(zone).replace('_', " ")
}

fn days_between(from: (i32, i32, i32), to: (i32, i32, i32)) -> i64 {
    let day = |(year, month, day): (i32, i32, i32)| {
        glib::DateTime::from_utc(year, month, day, 0, 0, 0.0)
            .map_or(0, |date| date.to_unix() / 86_400)
    };
    day(to) - day(from)
}

fn midnight(year: i32, month: i32, day: i32) -> Option<glib::DateTime> {
    glib::DateTime::from_local(year, month, day, 0, 0, 0.0).ok()
}

#[expect(
    unsafe_code,
    reason = "glibc tells the first weekday only through nl_langinfo"
)]
fn first_weekday() -> i32 {
    // glibc's _NL_TIME_WEEK_1STDAY and _NL_TIME_FIRST_WEEKDAY, which the
    // libc crate does not name.
    const WEEK_ORIGIN: libc::nl_item = 0x20066;
    const FIRST_WEEKDAY: libc::nl_item = 0x20068;
    // SAFETY: the locale is set as the shell starts; the first item is a
    // date in the pointer's place, the second a string whose first byte is
    // a day.
    let (origin, first) = unsafe {
        (
            libc::nl_langinfo(WEEK_ORIGIN) as usize,
            *libc::nl_langinfo(FIRST_WEEKDAY),
        )
    };
    // Days are counted from that date: 1997-11-30 a Sunday, 1997-12-01 a
    // Monday. Sunday is 0 here.
    let origin_day = i32::from(origin == 19_971_201);
    match (origin_day + i32::from(first) - 1).rem_euclid(7) {
        0 => 7,
        day => day,
    }
}
