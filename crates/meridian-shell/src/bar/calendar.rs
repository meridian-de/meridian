//! The clock's card: the day, the month around it, and the time in other
//! cities. Opened, it starts on today.

use meridian_locale::tr;

use jiff::{Span, civil};
use meridian_config::groups;
use meridian_time::{Clock, Written, ZonedDateTime};
use meridian_toolkit::{
    Align, Font, Insets, View, Weight, WidgetAccess, WidgetInput, WidgetLayout, WidgetLook, column,
    empty, grid, icon, label, overlay, paint, row, style::DIM, surface::WidgetMaterial,
};

use super::{Bars, Message};
use crate::config;

/// Rows of days, as many as any month takes.
const WEEKS: i64 = 6;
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
const NAME_BELOW: f32 = 4.0;
const WEEK_WIDTH: f32 = 24.0;
const BLOCK_ABOVE: f32 = 12.0;
const BLOCK_INSIDE: f32 = 6.0;
const BLOCK_RADIUS: f32 = crate::bar::control_center::TILE_RADIUS;
const ROW_PADDING: Insets = Insets {
    top: 6.0,
    right: 16.0,
    bottom: 6.0,
    left: 16.0,
};
const CITY_SPACING: f32 = 12.0;

pub(super) struct Calendar {
    first_weekday: civil::Weekday,
    today: Option<civil::Date>,
    month: Option<civil::Date>,
    first: Option<civil::Date>,
    chosen: Option<civil::Date>,
}

impl Default for Calendar {
    fn default() -> Self {
        Self {
            first_weekday: meridian_time::first_weekday(),
            today: None,
            month: None,
            first: None,
            chosen: None,
        }
    }
}

impl Calendar {
    fn weeks_shown() -> bool {
        config::get::<groups::Panel>().week_numbers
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
        parts.extend(Self::cities(now));
        crate::program::applet_card(column(parts))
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
            .radius(meridian_toolkit::style::control_radius(CONTROL))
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
            control(label(tr!("today")).into(), CONTROL_SIDES, Message::Today),
            arrow("go-previous-symbolic", tr!("previous-month"), -1),
            arrow("go-next-symbolic", tr!("next-month"), 1),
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
                cells.push(
                    day(
                        date.day(),
                        DayIs {
                            today: Some(date) == calendar.today,
                            chosen: Some(date) == calendar.chosen,
                            other_month: date.month() != month,
                        },
                        i32::try_from(index).unwrap_or(0),
                    )
                    .cell(column_of(column), row, 1, 1),
                );
            }
        }
        grid(cells).align(Align::Center, Align::Start).into()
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
                    1 => tr!("tomorrow"),
                    -1 => tr!("yesterday"),
                    _ => tr!("today"),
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
}

fn day(number: i8, is: DayIs, index: i32) -> View<Message> {
    let content: Vec<View<_>> = vec![
        label(number.to_string())
            .font(if is.today { TODAY_FONT } else { DAY_FONT })
            .centered()
            .align(Align::Center, Align::Center)
            .into(),
    ];
    let day = overlay(content)
        .min_size(DAY, DAY)
        .radius(meridian_toolkit::style::control_radius(DAY))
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
        day.opacity(OTHER_MONTH).into()
    } else {
        day.into()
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
    .into()
}

fn city_of(zone: &str) -> String {
    zone.rsplit('/').next().unwrap_or(zone).replace('_', " ")
}

fn after(date: civil::Date, days: i64) -> Option<civil::Date> {
    date.checked_add(Span::new().days(days)).ok()
}
