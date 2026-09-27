//! Do Not Disturb on a schedule, from org.meridian.notifications: turned
//! on as the quiet hours start and off as they end, and left to be turned
//! either way by hand in between.

use std::{cell::Cell, rc::Rc, time::Duration};

use adw::prelude::*;

use crate::motion::settings_if_installed;

const SCHEDULE: &str = "org.meridian.notifications";
/// How often the time is looked at: well within a minute.
const EVERY: Duration = Duration::from_secs(20);

pub struct QuietHours {
    schedule: gio::Settings,
    notifications: gio::Settings,
    inside: Cell<Option<bool>>,
    timer: Cell<Option<glib::SourceId>>,
}

impl QuietHours {
    /// Follows the schedule, when both settings are installed.
    pub fn watch(notifications: Option<&gio::Settings>) -> Option<Rc<Self>> {
        let quiet = Rc::new(Self {
            schedule: settings_if_installed(SCHEDULE)?,
            notifications: notifications?.clone(),
            inside: Cell::new(None),
            timer: Cell::new(None),
        });
        quiet.look();
        let weak = Rc::downgrade(&quiet);
        quiet.schedule.connect_changed(None, move |_, _| {
            if let Some(quiet) = weak.upgrade() {
                quiet.look();
            }
        });
        let weak = Rc::downgrade(&quiet);
        quiet
            .timer
            .set(Some(glib::timeout_add_local(EVERY, move || {
                match weak.upgrade() {
                    Some(quiet) => {
                        quiet.look();
                        glib::ControlFlow::Continue
                    }
                    None => glib::ControlFlow::Break,
                }
            })));
        Some(quiet)
    }

    fn look(&self) {
        let Ok(now) = glib::DateTime::now_local() else {
            return;
        };
        let minute = u32::try_from(now.hour() * 60 + now.minute()).unwrap_or_default();
        let inside = self.schedule.boolean("do-not-disturb-scheduled")
            && within(
                minute,
                self.schedule.uint("do-not-disturb-from"),
                self.schedule.uint("do-not-disturb-until"),
            );
        let was = self.inside.replace(Some(inside));
        if was == Some(inside) || (was.is_none() && !inside) {
            return;
        }
        let _ = self.notifications.set_boolean("show-banners", !inside);
    }
}

impl Drop for QuietHours {
    fn drop(&mut self) {
        if let Some(timer) = self.timer.take() {
            timer.remove();
        }
    }
}

fn within(minute: u32, from: u32, until: u32) -> bool {
    if from <= until {
        (from..until).contains(&minute)
    } else {
        minute >= from || minute < until
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quiet_hours_can_run_past_midnight() {
        let (ten_pm, seven_am) = (22 * 60, 7 * 60);
        assert!(within(23 * 60, ten_pm, seven_am));
        assert!(within(3 * 60, ten_pm, seven_am));
        assert!(!within(seven_am, ten_pm, seven_am));
        assert!(!within(12 * 60, ten_pm, seven_am));
        assert!(within(13 * 60, 12 * 60, 14 * 60));
        assert!(!within(15 * 60, 12 * 60, 14 * 60));
        assert!(!within(12 * 60, 12 * 60, 12 * 60));
    }
}
