//! Events and tasks: each kept as the iCalendar text it was given, one
//! object of a calendar, with when it can be on to be found by.

use meridian_records::{LOCAL_CALENDAR, WireOccurrence};
use rusqlite::{Connection, OptionalExtension, params};

use super::{Done, Refused, Store, remote};
use crate::occur;

pub(super) fn write_event(
    transaction: &Connection,
    event: Option<&str>,
    calendar: &str,
    ics: &str,
) -> Done<String> {
    let kind = occur::kind(ics)
        .ok_or_else(|| Refused::Asked("not an iCalendar event or task".to_owned()))?;
    let uid = occur::uid(ics).unwrap_or_default();
    let (first, last) = occur::bounds(ics).unzip();
    let last = last.flatten();
    match event {
        None => {
            let id = glib::uuid_string_random().to_string();
            transaction.execute(
                "INSERT INTO events (id, calendar, uid, kind, ics, first, last)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![id, calendar, uid, kind, ics, first, last],
            )?;
            Ok(id)
        }
        Some(event) => {
            let changed = transaction.execute(
                "UPDATE events SET calendar = ?2, uid = ?3, kind = ?4, ics = ?5, first = ?6, last = ?7
                     WHERE id = ?1",
                params![event, calendar, uid, kind, ics, first, last],
            )?;
            if changed == 0 {
                return Err(Refused::Asked(format!("no event {event}")));
            }
            Ok(event.to_owned())
        }
    }
}

impl Store {
    /// The times events of the calendars shown are on, from `from` up to
    /// `to`, all-day ones first, then by when they start.
    pub fn occurrences(&self, from: i64, to: i64) -> Done<Vec<WireOccurrence>> {
        let mut query = self.database.prepare(
            "SELECT events.id, calendar, ics, color FROM events
                 JOIN calendars ON calendars.id = events.calendar
                 WHERE calendars.shown AND kind = 'VEVENT'
                     AND (first IS NULL OR first < ?2) AND (last IS NULL OR last > ?1)",
        )?;
        let rows = query.query_map(params![from, to], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?;
        let mut found: Vec<WireOccurrence> = Vec::new();
        let mut steps = occur::Steps::default();
        for row in rows {
            let (id, calendar, ics, color) = row?;
            for occurrence in occur::occurrences(&[&ics], from, to, &mut steps) {
                found.push((
                    id.clone(),
                    calendar.clone(),
                    occurrence.summary,
                    occurrence.start,
                    occurrence.end,
                    occurrence.all_day,
                    color.clone(),
                ));
            }
        }
        steps.tell();
        found.sort_by(|a, b| (!a.5, a.3, &a.2).cmp(&(!b.5, b.3, &b.2)));
        Ok(found)
    }

    /// The calendar and iCalendar text of `event`.
    pub fn event(&self, event: &str) -> Done<(String, String)> {
        self.database
            .query_row(
                "SELECT calendar, ics FROM events WHERE id = ?1",
                params![event],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .ok_or_else(|| Refused::Asked(format!("no event {event}")))
    }

    /// Keeps `ics` as the event `event` in `calendar`, or as a new event for
    /// an empty `event`; gives back its id. One of an account's calendar is
    /// marked to be sent to its server, and one moved out of it is taken
    /// off the server.
    pub fn save_event(&self, event: &str, calendar: &str, ics: &str) -> Done<String> {
        let calendar = if calendar.is_empty() {
            LOCAL_CALENDAR
        } else {
            calendar
        };
        let transaction = self.database.unchecked_transaction()?;
        let remote: Option<bool> = transaction
            .query_row(
                "SELECT url IS NOT NULL FROM calendars WHERE id = ?1",
                params![calendar],
                |row| row.get(0),
            )
            .optional()?;
        let Some(remote) = remote else {
            return Err(Refused::Asked(format!("no calendar {calendar}")));
        };
        let event = (!event.is_empty()).then_some(event);
        if let Some(event) = event {
            let was: Option<(String, Option<String>, Option<String>)> = transaction
                .query_row(
                    "SELECT calendar, href, etag FROM events WHERE id = ?1",
                    params![event],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()?;
            if let Some((was_in, Some(href), etag)) = was
                && was_in != calendar
            {
                remote::tombstone(&transaction, &was_in, &href, etag.as_deref())?;
                transaction.execute(
                    "UPDATE events SET href = NULL, etag = NULL WHERE id = ?1",
                    params![event],
                )?;
            }
        }
        let id = write_event(&transaction, event, calendar, ics)?;
        transaction.execute(
            "UPDATE events SET dirty = ?2 WHERE id = ?1",
            params![id, remote],
        )?;
        transaction.commit()?;
        Ok(id)
    }

    /// Takes `event` out; one on a server is taken off it at the next sync.
    pub fn remove_event(&self, event: &str) -> Done<()> {
        let transaction = self.database.unchecked_transaction()?;
        let kept: Option<(String, Option<String>, Option<String>)> = transaction
            .query_row(
                "SELECT calendar, href, etag FROM events WHERE id = ?1",
                params![event],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        let Some((calendar, href, etag)) = kept else {
            return Err(Refused::Asked(format!("no event {event}")));
        };
        if let Some(href) = href {
            remote::tombstone(&transaction, &calendar, &href, etag.as_deref())?;
        }
        transaction.execute("DELETE FROM events WHERE id = ?1", params![event])?;
        transaction.commit()?;
        Ok(())
    }
}
