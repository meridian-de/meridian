//! The time in the cities kept in Settings, each a row with its city, its
//! day and how far it is ahead or behind, and its time.

use std::{cell::RefCell, rc::Rc};

use adw::prelude::*;
use meridian_i18n::gettext;

use crate::motion::has_key;

const KEY: &str = "world-clocks";

struct City {
    zone: glib::TimeZone,
    when: gtk::Label,
    time: gtk::Label,
}

pub struct Clocks {
    /// Not there with no city kept.
    pub widget: gtk::Box,
    cities: RefCell<Vec<City>>,
}

impl Clocks {
    pub fn new(panel: Option<&gio::Settings>) -> Rc<Self> {
        let clocks = Rc::new(Self {
            widget: gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .css_classes(["panel-calendar-block"])
                .visible(false)
                .build(),
            cities: RefCell::default(),
        });
        if let Some(panel) = panel.filter(|panel| has_key(panel, KEY)) {
            clocks.keep(&panel.strv(KEY));
            let weak = Rc::downgrade(&clocks);
            panel.connect_changed(Some(KEY), move |panel, _| {
                if let Some(clocks) = weak.upgrade() {
                    clocks.keep(&panel.strv(KEY));
                }
            });
        }
        clocks
    }

    fn keep(&self, zones: &glib::StrV) {
        while let Some(row) = self.widget.first_child() {
            self.widget.remove(&row);
        }
        let mut cities = Vec::new();
        for name in zones.iter().map(glib::GStringPtr::as_str) {
            let Some(zone) = glib::TimeZone::from_identifier(Some(name)) else {
                tracing::warn!("no time zone {name} for a world clock");
                continue;
            };
            let city = gtk::Label::builder()
                .label(city_of(name))
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .css_classes(["panel-calendar-city"])
                .build();
            let when = gtk::Label::builder()
                .xalign(0.0)
                .css_classes(["panel-calendar-when"])
                .build();
            let time = gtk::Label::builder()
                .hexpand(true)
                .xalign(1.0)
                .css_classes(["panel-calendar-city-time"])
                .build();
            let named = gtk::Box::new(gtk::Orientation::Vertical, 0);
            named.append(&city);
            named.append(&when);
            let row = gtk::Box::builder()
                .spacing(12)
                .css_classes(["panel-calendar-row"])
                .build();
            row.append(&named);
            row.append(&time);
            self.widget.append(&row);
            cities.push(City { zone, when, time });
        }
        self.widget.set_visible(!cities.is_empty());
        self.cities.replace(cities);
    }

    pub fn show(&self, now: &glib::DateTime, twelve_hour: bool) {
        let format = if twelve_hour { "%-l:%M %p" } else { "%H:%M" };
        let local = now.ymd();
        for city in self.cities.borrow().iter() {
            let Ok(there) = now.to_timezone(&city.zone) else {
                continue;
            };
            if let Ok(time) = there.format(format) {
                city.time.set_text(&time);
            }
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
            city.when.set_text(&when);
        }
    }
}

fn city_of(zone: &str) -> String {
    zone.rsplit('/').next().unwrap_or(zone).replace('_', " ")
}

fn days_between(from: (i32, i32, i32), to: (i32, i32, i32)) -> i32 {
    let day = |(year, month, day): (i32, i32, i32)| {
        glib::DateTime::from_utc(year, month, day, 0, 0, 0.0)
            .map_or(0, |date| date.to_unix() / 86_400)
    };
    (day(to) - day(from)) as i32
}
