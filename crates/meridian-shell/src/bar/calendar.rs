//! The clock's card: the day, the month around it with a dot on each day
//! something is on, the events of the day chosen, and the time in other
//! cities. Opened, it starts on today.

use std::rc::Rc;

use jiff::{Span, Timestamp, civil, tz::TimeZone};
use meridian_config::groups;
use meridian_i18n::gettext;
use meridian_time::{Clock, Written, ZonedDateTime};
use meridian_toolkit::{
    Align, Font, Insets, Paint, View, Weight, WidgetAccess, WidgetInput, WidgetLayout, WidgetLook,
    WidgetMaterial, column, empty, grid, icon, label, menu_card, overlay, paint, row, style::DIM,
    swatch,
};

use super::{
    Bars, Message,
    events::{Event, Events},
};
use crate::config;

/// Rows of days, as many as any month takes.
const WEEKS: i64 = 6;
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
    first_weekday: civil::Weekday,
    today: Option<civil::Date>,
    month: Option<civil::Date>,
    first: Option<civil::Date>,
    chosen: Option<civil::Date>,
    read: Vec<Event>,
}

impl Default for Calendar {
    fn default() -> Self {
        Self {
            events: Rc::default(),
            first_weekday: meridian_time::first_weekday(),
            today: None,
            month: None,
            first: None,
            chosen: None,
            read: Vec::new(),
        }
    }
}

impl Calendar {
    fn weeks_shown() -> bool {
        config::get::<groups::Panel>().week_numbers
    }

    /// Tells `changed` each time the events or calendars change.
    pub fn follow_events(&self, changed: impl Fn() + 'static) {
        self.events.follow(changed);
    }

    /// Whether `now` is another day than the one shown as today.
    pub fn past(&self, now: &ZonedDateTime) -> bool {
        self.today != Some(now.date())
    }
}

impl Bars {
    pub(super) fn show_today(&mut self) {
        let today = meridian_time::now().date();
        let calendar = &mut self.calendar;
        calendar.today = Some(today);
        calendar.chosen = Some(today);
        calendar.month = Some(today.first_of_month());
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
        self.calendar.today = Some(meridian_time::now().date());
    }

    pub(super) fn turn(&mut self, months: i32) {
        let month = self
            .calendar
            .month
            .and_then(|month| month.checked_add(Span::new().months(months)).ok());
        if month.is_some() {
            self.calendar.month = month;
            self.show_month();
        }
    }

    pub(super) fn choose(&mut self, index: i32) {
        let calendar = &mut self.calendar;
        let Some(day) = calendar.first.and_then(|first| after(first, index.into())) else {
            return;
        };
        let turned = calendar.month != Some(day.first_of_month());
        calendar.chosen = Some(day);
        if turned {
            calendar.month = Some(day.first_of_month());
            self.show_month();
        }
    }

    /// Lays the month out, and reads its events. Those read last stay until
    /// these are read, so that the list under the month does not drop out
    /// and come back.
    pub(super) fn show_month(&mut self) {
        let calendar = &mut self.calendar;
        let Some(month) = calendar.month else {
            return;
        };
        let back = calendar.first_weekday.until(month.weekday());
        let Some(first) = after(month, -i64::from(back)) else {
            return;
        };
        calendar.first = Some(first);
        let from = start_of(first);
        let to = after(first, WEEKS * 7).and_then(start_of);
        if let (Some(from), Some(to)) = (from, to) {
            let sender = self.sender.clone();
            calendar.events.read(from, to, move |events| {
                sender.send(Message::EventsRead(events));
            });
        }
    }

    pub(super) fn events_read(&mut self, events: Vec<Event>) {
        self.calendar.read = events;
    }

    pub(super) fn twelve_hour() -> bool {
        Self::panel().clock_format == groups::HourFormat::TwelveHour
    }

    fn clock() -> Clock {
        if Self::twelve_hour() {
            Clock::TwelveHour
        } else {
            Clock::TwentyFourHour
        }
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
        let weekday = label(meridian_time::date(now.date(), Written::Weekday))
            .font(WEEKDAY_FONT)
            .opacity(DIM)
            .align(Align::Start, Align::Center)
            .margin(beside);
        let date = label(meridian_time::date(now.date(), Written::DayMonthYear))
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
        parts.extend(Self::cities(now));
        menu_card(column(parts).margin(CARD_PADDING))
    }

    fn heading(&self) -> View<Message> {
        let title = self
            .calendar
            .month
            .map(|month| meridian_time::date(month, Written::MonthYear))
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
        let Some(first) = calendar.first else {
            return empty();
        };
        let month = calendar.month.map_or(0, civil::Date::month);
        let weeks = Calendar::weeks_shown();
        let column_of = |column: i64| usize::try_from(column).unwrap_or(0) + usize::from(weeks);
        let small = |text: String| {
            label(text)
                .font(SMALL_FONT)
                .opacity(SMALL_OPACITY)
                .centered()
                .align(Align::Center, Align::Center)
        };
        let mut cells: Vec<View<_>> = Vec::new();
        for column in 0..7 {
            if let Some(day) = after(first, column) {
                cells.push(
                    small(meridian_time::date(day, Written::ShortWeekday))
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
                    .filter_map(|column| after(first, week * 7 + column))
                    .find(|day| day.weekday() == civil::Weekday::Thursday);
                if let Some(thursday) = thursday {
                    cells.push(
                        small(thursday.iso_week_date().week().to_string())
                            .min_size(WEEK_WIDTH, 0.0)
                            .cell(0, row, 1, 1)
                            .into(),
                    );
                }
            }
            for column in 0..7 {
                let index = week * 7 + column;
                let Some(date) = after(first, index) else {
                    continue;
                };
                let busy = day_bounds(date).is_some_and(|(start, end)| {
                    calendar.read.iter().any(|event| event.on(start, end))
                });
                cells.push(
                    day(
                        date.day(),
                        DayIs {
                            today: Some(date) == calendar.today,
                            chosen: Some(date) == calendar.chosen,
                            other_month: date.month() != month,
                            busy,
                        },
                        i32::try_from(index).unwrap_or(0),
                    )
                    .cell(column_of(column), row, 1, 1),
                );
            }
        }
        grid(cells).align(Align::Center, Align::Start).into()
    }

    fn agenda(&self) -> Option<View<Message>> {
        let calendar = &self.calendar;
        let (start, end) = day_bounds(calendar.chosen?)?;
        let clock = Self::clock();
        let zone = TimeZone::system();
        let rows: Vec<View<Message>> = calendar
            .read
            .iter()
            .filter(|event| event.on(start, end))
            .map(|event| {
                let whole_day = event.all_day || (event.start <= start && event.end >= end);
                let when = if whole_day {
                    gettext("All Day")
                } else {
                    let time = |at: Timestamp| {
                        meridian_time::time(at.to_zoned_datetime(zone.clone()).time(), clock, false)
                    };
                    format!("{} \u{2013} {}", time(event.start), time(event.end))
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

    fn cities(now: &ZonedDateTime) -> Option<View<Message>> {
        let zones = Self::panel().world_clocks;
        let clock = Self::clock();
        let local = now.date();
        let rows: Vec<View<Message>> = zones
            .iter()
            .filter_map(|name| {
                let name = name.as_str();
                let there = now.with_time_zone(meridian_time::zone(name)?);
                let day = match (there.date() - local).get_days() {
                    1 => gettext("Tomorrow"),
                    -1 => gettext("Yesterday"),
                    _ => gettext("Today"),
                };
                let ahead = there.offset().duration_since(now.offset()).as_mins();
                let when = if ahead == 0 {
                    day
                } else {
                    let sign = if ahead > 0 { '+' } else { '\u{2212}' };
                    let ahead = ahead.abs();
                    format!("{day}, {sign}{}:{:02}", ahead / 60, ahead % 60)
                };
                let time = meridian_time::time(there.time(), clock, false);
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

fn day(number: i8, is: DayIs, index: i32) -> View<Message> {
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

fn after(date: civil::Date, days: i64) -> Option<civil::Date> {
    date.checked_add(Span::new().days(days)).ok()
}

fn start_of(date: civil::Date) -> Option<Timestamp> {
    date.to_zoned_datetime(TimeZone::system())
        .ok()
        .map(|start| start.timestamp())
}

fn day_bounds(date: civil::Date) -> Option<(Timestamp, Timestamp)> {
    Some((start_of(date)?, start_of(date.tomorrow().ok()?)?))
}
