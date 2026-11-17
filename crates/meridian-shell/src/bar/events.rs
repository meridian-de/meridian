//! Events from the records service, which online accounts and the like
//! feed: the times the events of the calendars shown are on over a stretch
//! of days, each recurring one repeated over it. Without the service there
//! are none.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use meridian_records::{Changed, Occurrence, Records};
use meridian_toolkit::canvas::Color;

#[derive(Debug, Clone)]
pub struct Event {
    pub summary: String,
    pub start: glib::DateTime,
    pub end: glib::DateTime,
    pub all_day: bool,
    pub color: Option<Color>,
}

impl Event {
    /// Whether it is on any part of the time from `start` up to `end`.
    pub fn on(&self, start: &glib::DateTime, end: &glib::DateTime) -> bool {
        self.start < *end && (self.end > *start || self.start >= *start)
    }

    fn of(occurrence: Occurrence) -> Option<Self> {
        Some(Self {
            start: glib::DateTime::from_unix_local(occurrence.start).ok()?,
            end: glib::DateTime::from_unix_local(occurrence.end).ok()?,
            summary: occurrence.summary,
            all_day: occurrence.all_day,
            color: color(&occurrence.color),
        })
    }
}

fn color(text: &str) -> Option<Color> {
    let text = match text.len() {
        9 => text.get(..7)?,
        _ => text,
    };
    meridian_accent::parse(text).map(meridian_accent::rgba)
}

#[derive(Default)]
pub struct Events {
    asked: Cell<u64>,
    following: RefCell<Option<glib::JoinHandle<()>>>,
}

impl Drop for Events {
    fn drop(&mut self) {
        if let Some(following) = self.following.take() {
            following.abort();
        }
    }
}

impl Events {
    /// Reads the events on `from` up to `to`, all-day ones first, then by
    /// when they start, and hands them to `then` unless another read was
    /// asked for meanwhile.
    pub fn read(
        self: &Rc<Self>,
        from: glib::DateTime,
        to: glib::DateTime,
        then: impl FnOnce(Vec<Event>) + 'static,
    ) {
        let asked = self.asked.get() + 1;
        self.asked.set(asked);
        let events = Rc::clone(self);
        glib::spawn_future_local(async move {
            let found = match Records::session().await {
                Ok(records) => records.occurrences(from.to_unix(), to.to_unix()).await,
                Err(error) => Err(error),
            };
            let found = found
                .inspect_err(|error| tracing::debug!("no events: {error}"))
                .unwrap_or_default();
            if events.asked.get() == asked {
                then(found.into_iter().filter_map(Event::of).collect());
            }
        });
    }

    /// Tells `changed` each time the events or the calendars change.
    pub fn follow(&self, changed: impl Fn() + 'static) {
        let following = glib::spawn_future_local(async move {
            let followed = async { Records::session().await?.follow().await };
            let mut heard = match followed.await {
                Ok(heard) => heard,
                Err(error) => {
                    tracing::debug!("no calendars to follow: {error}");
                    return;
                }
            };
            while let Some(told) = heard.next().await {
                if told == Changed::Calendars {
                    changed();
                }
            }
        });
        if let Some(before) = self.following.replace(Some(following)) {
            before.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::color;

    #[test]
    fn a_calendar_s_colour_is_read_with_or_without_its_alpha() {
        assert_eq!(color("#ff0000"), Some([1.0, 0.0, 0.0, 1.0]));
        assert_eq!(color("#ff0000cc"), Some([1.0, 0.0, 0.0, 1.0]));
        assert_eq!(color(""), None);
    }
}
