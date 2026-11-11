//! The time, as the session's clock settings have it, in a city of its own
//! where a clock is set to one.

use super::Bars;

impl Bars {
    fn clock_format(&self, dated: bool, twelve_hour: bool) -> String {
        let mut format = String::new();
        if dated && self.clock_flag("clock-show-weekday", false) {
            format.push_str("%a ");
        }
        if dated && self.clock_flag("clock-show-date", true) {
            format.push_str("%b %-d ");
        }
        format.push_str(if twelve_hour { "%-l:%M" } else { "%H:%M" });
        if self.clock_flag("clock-show-seconds", false) {
            format.push_str(":%S");
        }
        if twelve_hour {
            format.push_str(" %p");
        }
        format
    }

    pub(super) fn clock_text(&self, instance: &str) -> String {
        self.clock_written(instance, true)
    }

    pub(super) fn clock_written(&self, instance: &str, dated: bool) -> String {
        let Some(now) = &self.now else {
            return String::new();
        };
        let format = self.clock_format(dated, self.twelve_hour());
        let zone = self
            .settings
            .as_ref()
            .and_then(|settings| {
                meridian_applets::settings::values(
                    settings,
                    instance,
                    &meridian_applets::settings::built_in("clock"),
                )
                .into_iter()
                .next()
            })
            .and_then(|(_, zone)| zone.str().map(str::to_owned))
            .filter(|zone| !zone.is_empty());
        let here = || now.format(&format).map(String::from).unwrap_or_default();
        let Some(zone) = zone else {
            return here();
        };
        let city = zone.rsplit('/').next().unwrap_or(&zone).replace('_', " ");
        glib::TimeZone::from_identifier(Some(&zone))
            .and_then(|there| now.to_timezone(&there).ok())
            .and_then(|there| there.format(&format).ok())
            .map_or_else(here, |time| format!("{city} {time}"))
    }

    pub(super) fn mobile_time(&self) -> String {
        let Some(now) = &self.now else {
            return String::new();
        };
        let set = self
            .mobile
            .as_ref()
            .filter(|mobile| mobile.has_key("clock-format"))
            .map(|mobile| mobile.string("clock-format"));
        let twelve_hour = match set.as_deref() {
            Some("12h") => true,
            Some("24h") => false,
            _ => self.twelve_hour(),
        };
        now.format(&self.clock_format(false, twelve_hour))
            .map(String::from)
            .unwrap_or_default()
    }
}
