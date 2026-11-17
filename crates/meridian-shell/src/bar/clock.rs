//! The time, as the session's clock settings have it, in a city of its own
//! where a clock is set to one.

use meridian_config::groups;
use meridian_time::{Clock, Written, ZonedDateTime};

use super::Bars;
use crate::config;

impl Bars {
    fn clock_time(at: &ZonedDateTime, dated: bool, twelve_hour: bool) -> String {
        let panel = Self::panel();
        let clock = if twelve_hour {
            Clock::TwelveHour
        } else {
            Clock::TwentyFourHour
        };
        let time = meridian_time::time(at.time(), clock, panel.clock_seconds);
        let date = match (dated && panel.clock_weekday, dated && panel.clock_date) {
            (true, true) => Some(Written::ShortWeekdayDayMonth),
            (true, false) => Some(Written::ShortWeekday),
            (false, true) => Some(Written::ShortDayMonth),
            (false, false) => None,
        };
        match date {
            Some(written) => format!("{} {time}", meridian_time::date(at.date(), written)),
            None => time,
        }
    }

    pub(super) fn clock_text(&self, instance: &str) -> String {
        self.clock_written(instance, true)
    }

    pub(super) fn clock_written(&self, instance: &str, dated: bool) -> String {
        let Some(now) = &self.now else {
            return String::new();
        };
        let twelve_hour = Self::twelve_hour();
        let zone = meridian_applets::settings::values(
            &Self::panel(),
            instance,
            &meridian_applets::settings::built_in("clock"),
        )
        .into_iter()
        .next()
        .and_then(|(_, zone)| zone.str().map(str::to_owned))
        .filter(|zone| !zone.is_empty());
        let here = || Self::clock_time(now, dated, twelve_hour);
        let Some(zone) = zone else {
            return here();
        };
        let city = zone.rsplit('/').next().unwrap_or(&zone).replace('_', " ");
        meridian_time::zone(&zone)
            .map(|there| Self::clock_time(&now.with_time_zone(there), dated, twelve_hour))
            .map_or_else(here, |time| format!("{city} {time}"))
    }

    pub(super) fn mobile_time(&self) -> String {
        let Some(now) = &self.now else {
            return String::new();
        };
        let twelve_hour = match config::get::<groups::Mobile>().clock_format {
            groups::ClockFormat::TwelveHour => true,
            groups::ClockFormat::TwentyFourHour => false,
            groups::ClockFormat::System => Self::twelve_hour(),
        };
        Self::clock_time(now, false, twelve_hour)
    }
}
