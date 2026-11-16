//! Something set on a schedule, as Do Not Disturb and the dark style are:
//! turned on as its hours start and off as they end, and left to be turned
//! either way by hand in between.

use std::{cell::Cell, rc::Rc, time::Duration};

/// How often the time is looked at: well within a minute.
const EVERY: Duration = Duration::from_secs(20);

/// A schedule's hours, each in minutes after midnight, as its settings
/// say; none while it is not on.
pub type Hours = Box<dyn Fn() -> Option<(u32, u32)>>;

pub struct Schedule {
    hours: Hours,
    turn: Box<dyn Fn(bool)>,
    inside: Cell<Option<bool>>,
    timer: Cell<Option<glib::SourceId>>,
}

impl Schedule {
    /// Calls `turn` as the `hours` start and end. They are read as the
    /// time is looked at, and when [`Schedule::look`] is called as they
    /// change.
    pub fn watch(hours: Hours, turn: impl Fn(bool) + 'static) -> Rc<Self> {
        let schedule = Rc::new(Self {
            hours,
            turn: Box::new(turn),
            inside: Cell::new(None),
            timer: Cell::new(None),
        });
        schedule.look();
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

    /// Turns it on or off as the hours start or end, and on at once when
    /// they are on already; outside them to start with, it is left as it
    /// was.
    pub fn look(&self) {
        let Ok(now) = glib::DateTime::now_local() else {
            return;
        };
        let minute = u32::try_from(now.hour() * 60 + now.minute()).unwrap_or_default();
        let inside = (self.hours)().is_some_and(|(from, until)| within(minute, from, until));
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
