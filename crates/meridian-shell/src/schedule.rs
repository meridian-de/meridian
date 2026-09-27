//! Something set on a schedule, as Do Not Disturb and the dark style are:
//! turned on as its hours start and off as they end, and left to be turned
//! either way by hand in between.

use std::{cell::Cell, rc::Rc, time::Duration};

use adw::prelude::*;

/// How often the time is looked at: well within a minute.
const EVERY: Duration = Duration::from_secs(20);

/// The keys of a schedule: whether it is on, and its hours, each in
/// minutes after midnight.
pub struct Keys {
    pub scheduled: &'static str,
    pub from: &'static str,
    pub until: &'static str,
}

pub struct Schedule {
    settings: gio::Settings,
    keys: Keys,
    turn: Box<dyn Fn(bool)>,
    inside: Cell<Option<bool>>,
    timer: Cell<Option<glib::SourceId>>,
}

impl Schedule {
    /// Calls `turn` as the hours `keys` in `settings` start and end.
    pub fn watch(settings: gio::Settings, keys: Keys, turn: impl Fn(bool) + 'static) -> Rc<Self> {
        let schedule = Rc::new(Self {
            settings,
            keys,
            turn: Box::new(turn),
            inside: Cell::new(None),
            timer: Cell::new(None),
        });
        schedule.look();
        let weak = Rc::downgrade(&schedule);
        schedule.settings.connect_changed(None, move |_, _| {
            if let Some(schedule) = weak.upgrade() {
                schedule.look();
            }
        });
        let weak = Rc::downgrade(&schedule);
        schedule
            .timer
            .set(Some(glib::timeout_add_local(EVERY, move || {
                match weak.upgrade() {
                    Some(schedule) => {
                        schedule.look();
                        glib::ControlFlow::Continue
                    }
                    None => glib::ControlFlow::Break,
                }
            })));
        schedule
    }

    fn look(&self) {
        let Ok(now) = glib::DateTime::now_local() else {
            return;
        };
        let minute = u32::try_from(now.hour() * 60 + now.minute()).unwrap_or_default();
        let inside = self.settings.boolean(self.keys.scheduled)
            && within(
                minute,
                self.settings.uint(self.keys.from),
                self.settings.uint(self.keys.until),
            );
        let was = self.inside.replace(Some(inside));
        if was == Some(inside) || (was.is_none() && !inside) {
            return;
        }
        (self.turn)(inside);
    }
}

impl Drop for Schedule {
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
    fn the_hours_can_run_past_midnight() {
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
