//! The clock's menu: the day, the month around it with a dot on each day
//! something is on, the events of the day chosen, and the time in other
//! cities. Opened, it starts on today.

mod clocks;
mod events;

use std::{cell::RefCell, rc::Rc};

use adw::prelude::*;
use gtk::gdk;
use meridian_glass::{Corners, Tier};
use meridian_i18n::gettext;

use self::{
    clocks::Clocks,
    events::{Event, Events},
};
use crate::{
    Shell,
    menu::{self, Opens},
    motion::{has_key, settings_if_installed},
    swatch,
};

/// Rows of days, as many as any month takes.
const WEEKS: i32 = 6;
const BLOCK_RADIUS: i32 = 24;
const WEEK_NUMBERS: &str = "show-weekdate";
/// Of the dot in an event's calendar's color.
const MARK_SIZE: i32 = 8;

struct Day {
    button: gtk::Button,
    number: gtk::Label,
    dot: gtk::Box,
}

pub struct Calendar {
    pub popover: gtk::Popover,
    interface: Option<gio::Settings>,
    weekday: gtk::Label,
    date: gtk::Label,
    title: gtk::Label,
    names: Vec<gtk::Label>,
    weeks: Vec<gtk::Label>,
    days: Vec<Day>,
    first_weekday: i32,
    today: RefCell<Option<glib::DateTime>>,
    month: RefCell<Option<glib::DateTime>>,
    first: RefCell<Option<glib::DateTime>>,
    chosen: RefCell<Option<glib::DateTime>>,
    events: Rc<Events>,
    read: RefCell<Vec<Event>>,
    agenda: gtk::Box,
    clocks: Rc<Clocks>,
}

impl Calendar {
    pub fn new(shell: &Rc<Shell>, panel: Option<&gio::Settings>) -> Rc<Self> {
        let weekday = gtk::Label::builder()
            .xalign(0.0)
            .css_classes(["panel-calendar-weekday"])
            .build();
        let date = gtk::Label::builder()
            .xalign(0.0)
            .css_classes(["panel-calendar-date"])
            .build();
        // Asking for no width, so that a long month's name never widens the
        // card past the month.
        let title = gtk::Label::builder()
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .max_width_chars(1)
            .css_classes(["panel-calendar-title"])
            .build();
        let today_button = gtk::Button::builder()
            .label(gettext("Today"))
            .css_classes(["panel-calendar-control"])
            .build();
        let back = control("go-previous-symbolic", &gettext("Previous Month"));
        let on = control("go-next-symbolic", &gettext("Next Month"));
        let heading = gtk::Box::builder()
            .spacing(4)
            .css_classes(["panel-calendar-heading"])
            .build();
        heading.append(&title);
        heading.append(&today_button);
        heading.append(&back);
        heading.append(&on);

        let (grid, names, weeks, days) = month_grid();

        let agenda = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["panel-calendar-block"])
            .visible(false)
            .build();
        let clocks = Clocks::new(panel);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.append(&weekday);
        content.append(&date);
        content.append(&heading);
        content.append(&grid);
        content.append(&agenda);
        content.append(&clocks.widget);
        let popover = gtk::Popover::builder().child(&content).build();
        if let Some(card) = menu::dress(shell, &popover, Opens::Downward) {
            card.add_css_class("panel-calendar-card");
        }

        let glass = &shell.glass;
        for control in [&today_button, &back, &on] {
            glass.make(control, Corners::Pill, Tier::Inset);
        }
        for day in &days {
            glass.make_while(&day.button, Corners::Pill, |day| {
                meridian_glass::lit(day) || day.has_css_class("today")
            });
        }
        for block in [&agenda, &clocks.widget] {
            glass.make(block, Corners::Radius(BLOCK_RADIUS), Tier::Inset);
        }

        let calendar = Rc::new(Self {
            popover,
            interface: settings_if_installed("org.gnome.desktop.interface"),
            weekday,
            date,
            title,
            names,
            weeks,
            days,
            first_weekday: first_weekday(),
            today: RefCell::default(),
            month: RefCell::default(),
            first: RefCell::default(),
            chosen: RefCell::default(),
            events: Rc::default(),
            read: RefCell::default(),
            agenda,
            clocks,
        });
        calendar.follow(&today_button, &back, &on);
        calendar
    }

    fn follow(self: &Rc<Self>, today: &gtk::Button, back: &gtk::Button, on: &gtk::Button) {
        let weak = Rc::downgrade(self);
        self.popover.connect_show(move |_| {
            if let Some(calendar) = weak.upgrade() {
                calendar.show_today();
            }
        });
        let weak = Rc::downgrade(self);
        today.connect_clicked(move |_| {
            if let Some(calendar) = weak.upgrade() {
                calendar.show_today();
            }
        });
        for (button, months) in [(back, -1), (on, 1)] {
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(calendar) = weak.upgrade() {
                    calendar.turn(months);
                }
            });
        }
        for (index, day) in (0..).zip(&self.days) {
            let weak = Rc::downgrade(self);
            day.button.connect_clicked(move |_| {
                if let Some(calendar) = weak.upgrade() {
                    calendar.choose(index);
                }
            });
        }
        if let Some(settings) = settings_if_installed("org.gnome.desktop.calendar")
            .filter(|settings| has_key(settings, WEEK_NUMBERS))
        {
            let show = |weeks: &[gtk::Label], settings: &gio::Settings| {
                let shown = settings.boolean(WEEK_NUMBERS);
                for week in weeks {
                    week.set_visible(shown);
                }
            };
            show(&self.weeks, &settings);
            let weak = Rc::downgrade(self);
            settings.connect_changed(Some(WEEK_NUMBERS), move |settings, _| {
                if let Some(calendar) = weak.upgrade() {
                    show(&calendar.weeks, settings);
                }
            });
        } else {
            for week in &self.weeks {
                week.set_visible(false);
            }
        }
    }

    /// Today again past midnight, and on the first tick, open or not, so
    /// that its events are read before it opens; while open, the cities'
    /// times.
    pub fn tick(self: &Rc<Self>, now: &glib::DateTime) {
        let today = self.today.borrow().as_ref().map(glib::DateTime::ymd);
        if today != Some(now.ymd()) {
            self.show_today();
        } else if self.popover.is_visible() {
            self.clocks.show(now, self.twelve_hour());
        }
    }

    fn show_today(self: &Rc<Self>) {
        let Ok(now) = glib::DateTime::now_local() else {
            return;
        };
        if let Ok(text) = now.format("%A") {
            self.weekday.set_text(&text);
        }
        // Translators: the date, as strftime writes it.
        if let Ok(text) = now.format(&gettext("%B %-d %Y")) {
            self.date.set_text(&text);
        }
        self.clocks.show(&now, self.twelve_hour());
        let (year, month, day) = now.ymd();
        self.today.replace(midnight(year, month, day));
        self.chosen.replace(midnight(year, month, day));
        self.month.replace(midnight(year, month, 1));
        self.show_month();
    }

    fn turn(self: &Rc<Self>, months: i32) {
        let month = self
            .month
            .borrow()
            .as_ref()
            .and_then(|month| month.add_months(months).ok());
        if month.is_some() {
            self.month.replace(month);
            self.show_month();
        }
    }

    fn choose(self: &Rc<Self>, index: i32) {
        let Some(day) = self
            .first
            .borrow()
            .as_ref()
            .and_then(|first| first.add_days(index).ok())
        else {
            return;
        };
        let (year, month, _) = day.ymd();
        let turned =
            self.month.borrow().as_ref().map(glib::DateTime::ymd) != Some((year, month, 1));
        self.chosen.replace(Some(day));
        if turned {
            self.month.replace(midnight(year, month, 1));
            self.show_month();
        } else {
            self.mark_days();
            self.show_agenda();
        }
    }

    fn show_month(self: &Rc<Self>) {
        let Some(month) = self.month.borrow().clone() else {
            return;
        };
        // Translators: a month and its year, as strftime writes them.
        if let Ok(text) = month.format(&gettext("%B %Y")) {
            self.title.set_text(&text);
        }
        let back = (month.day_of_week() - self.first_weekday).rem_euclid(7);
        let Ok(first) = month.add_days(-back) else {
            return;
        };
        for (column, name) in (0..).zip(&self.names) {
            if let Some(text) = first
                .add_days(column)
                .ok()
                .and_then(|day| day.format("%a").ok())
            {
                name.set_text(&text);
            }
        }
        for (row, week) in (0..).zip(&self.weeks) {
            // A week is the year's as its Thursday is.
            let thursday = (0..7)
                .filter_map(|column| first.add_days(row * 7 + column).ok())
                .find(|day| day.day_of_week() == 4);
            if let Some(thursday) = thursday {
                week.set_text(&thursday.week_of_year().to_string());
            }
        }
        let last = first.add_days(WEEKS * 7).ok();
        self.first.replace(Some(first.clone()));
        // The events read last stay until these are read, so that the list
        // under the month does not drop out and come back.
        self.mark_days();
        self.show_agenda();
        if let Some(last) = last {
            let calendar = Rc::downgrade(self);
            self.events.read(first, last, move |events| {
                if let Some(calendar) = calendar.upgrade() {
                    calendar.read.replace(events);
                    calendar.mark_days();
                    calendar.show_agenda();
                }
            });
        }
    }

    fn mark_days(&self) {
        let (Some(first), Some(month)) = (self.first.borrow().clone(), self.month.borrow().clone())
        else {
            return;
        };
        let today = self.today.borrow().as_ref().map(glib::DateTime::ymd);
        let chosen = self.chosen.borrow().as_ref().map(glib::DateTime::ymd);
        let read = self.read.borrow();
        for (index, day) in (0..).zip(&self.days) {
            let Ok(date) = first.add_days(index) else {
                continue;
            };
            let ymd = Some(date.ymd());
            day.number.set_text(&date.day_of_month().to_string());
            set_class(&day.button, "other-month", date.month() != month.month());
            set_class(&day.button, "today", ymd == today);
            if ymd == chosen {
                day.button.set_state_flags(gtk::StateFlags::CHECKED, false);
            } else {
                day.button.unset_state_flags(gtk::StateFlags::CHECKED);
            }
            let next = date.add_days(1).ok();
            day.dot.set_opacity(
                if next.is_some_and(|next| read.iter().any(|event| event.on(&date, &next))) {
                    1.0
                } else {
                    0.0
                },
            );
        }
    }

    fn show_agenda(&self) {
        while let Some(row) = self.agenda.first_child() {
            self.agenda.remove(&row);
        }
        let Some(chosen) = self.chosen.borrow().clone() else {
            self.agenda.set_visible(false);
            return;
        };
        let Ok(next) = chosen.add_days(1) else {
            self.agenda.set_visible(false);
            return;
        };
        let format = if self.twelve_hour() {
            "%-l:%M %p"
        } else {
            "%H:%M"
        };
        let mut any = false;
        for event in self
            .read
            .borrow()
            .iter()
            .filter(|event| event.on(&chosen, &next))
        {
            any = true;
            let whole_day = event.all_day || (event.start <= chosen && event.end >= next);
            let when = if whole_day {
                gettext("All Day")
            } else {
                let time = |time: &glib::DateTime| {
                    time.format(format).map(String::from).unwrap_or_default()
                };
                format!("{} \u{2013} {}", time(&event.start), time(&event.end))
            };
            self.agenda.append(&event_row(event, &when));
        }
        self.agenda.set_visible(any);
    }

    fn twelve_hour(&self) -> bool {
        self.interface.as_ref().is_some_and(|interface| {
            has_key(interface, "clock-format") && interface.enum_("clock-format") == 1
        })
    }
}

fn month_grid() -> (gtk::Grid, Vec<gtk::Label>, Vec<gtk::Label>, Vec<Day>) {
    let grid = gtk::Grid::builder()
        .css_classes(["panel-calendar-grid"])
        .build();
    let names: Vec<gtk::Label> = (0..7)
        .map(|column| {
            let name = gtk::Label::builder()
                .css_classes(["panel-calendar-name"])
                .build();
            grid.attach(&name, column + 1, 0, 1, 1);
            name
        })
        .collect();
    let weeks: Vec<gtk::Label> = (0..WEEKS)
        .map(|row| {
            let week = gtk::Label::builder()
                .css_classes(["panel-calendar-week"])
                .build();
            grid.attach(&week, 0, row + 1, 1, 1);
            week
        })
        .collect();
    let days: Vec<Day> = (0..WEEKS * 7)
        .map(|index| {
            let number = gtk::Label::new(None);
            let dot = gtk::Box::builder()
                .halign(gtk::Align::Center)
                .valign(gtk::Align::End)
                .css_classes(["panel-calendar-dot"])
                .build();
            let content = gtk::Overlay::builder().child(&number).build();
            content.add_overlay(&dot);
            let button = gtk::Button::builder()
                .child(&content)
                .css_classes(["panel-calendar-day"])
                .build();
            grid.attach(&button, index % 7 + 1, index / 7 + 1, 1, 1);
            Day {
                button,
                number,
                dot,
            }
        })
        .collect();
    (grid, names, weeks, days)
}

fn control(icon: &str, tooltip: &str) -> gtk::Button {
    gtk::Button::builder()
        .icon_name(icon)
        .tooltip_text(tooltip)
        .css_classes(["panel-calendar-control", "circular"])
        .build()
}

fn event_row(event: &Event, when: &str) -> gtk::Box {
    let color = event.color.unwrap_or(gdk::RGBA::new(0.5, 0.5, 0.5, 1.0));
    let mark = swatch::new(MARK_SIZE as f32 / 2.0, move || color);
    mark.set_size_request(MARK_SIZE, MARK_SIZE);
    mark.set_valign(gtk::Align::Center);
    let summary = gtk::Label::builder()
        .label(&event.summary)
        .xalign(0.0)
        .hexpand(true)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .css_classes(["panel-calendar-summary"])
        .build();
    let time = gtk::Label::builder()
        .label(when)
        .css_classes(["panel-calendar-when"])
        .build();
    let row = gtk::Box::builder()
        .spacing(10)
        .css_classes(["panel-calendar-row"])
        .build();
    row.append(&mark);
    row.append(&summary);
    row.append(&time);
    row
}

fn midnight(year: i32, month: i32, day: i32) -> Option<glib::DateTime> {
    glib::DateTime::from_local(year, month, day, 0, 0, 0.0).ok()
}

fn set_class(widget: &impl IsA<gtk::Widget>, name: &str, set: bool) {
    if set {
        widget.add_css_class(name);
    } else {
        widget.remove_css_class(name);
    }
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
    // SAFETY: GTK has set the locale; the first item is a date in the
    // pointer's place, the second a string whose first byte is a day.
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
