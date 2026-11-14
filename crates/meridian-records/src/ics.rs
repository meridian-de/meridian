//! Events as the records keep them: an iCalendar object, read for what a
//! calendar shows and changes of its event, and written back with every
//! other property, alarm, time zone and repeat moved as it was, so that
//! what syncs a calendar with a server loses nothing.

use crate::vcard::{escape, fold, unescape, unfold};

/// When an event starts or ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum When {
    /// A whole day, as a year, a month and a day of it.
    Day(i32, i32, i32),
    /// A time, in seconds since the epoch.
    At(i64),
}

impl When {
    /// The time it is, a day taken at its local midnight.
    pub fn unix(self) -> Option<i64> {
        match self {
            When::Day(year, month, day) => glib::DateTime::from_local(year, month, day, 0, 0, 0.0)
                .ok()
                .map(|day| day.to_unix()),
            When::At(time) => Some(time),
        }
    }
}

/// How often an event comes again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Repeat {
    Never,
    Daily,
    Weekly,
    Monthly,
    Yearly,
    /// A rule saying more than how often, kept as written.
    Other(String),
}

impl Repeat {
    fn of(rule: &str) -> Self {
        match rule.to_ascii_uppercase().as_str() {
            "FREQ=DAILY" => Repeat::Daily,
            "FREQ=WEEKLY" => Repeat::Weekly,
            "FREQ=MONTHLY" => Repeat::Monthly,
            "FREQ=YEARLY" => Repeat::Yearly,
            _ => Repeat::Other(rule.to_owned()),
        }
    }

    fn rule(&self) -> Option<&str> {
        match self {
            Repeat::Never => None,
            Repeat::Daily => Some("FREQ=DAILY"),
            Repeat::Weekly => Some("FREQ=WEEKLY"),
            Repeat::Monthly => Some("FREQ=MONTHLY"),
            Repeat::Yearly => Some("FREQ=YEARLY"),
            Repeat::Other(rule) => Some(rule),
        }
    }
}

/// Why an iCalendar text holds no event to change.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    #[error("no VEVENT")]
    NoEvent,
    #[error("no END:VEVENT")]
    Unended,
    #[error("the event has no start that can be read")]
    NoStart,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Piece {
    Line(String),
    Event,
    Moved(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Zone {
    Day,
    Utc,
    Named(String),
    Floating,
}

/// An event, from the first VEVENT of an object that is not a repeat
/// moved. `end` is when it is over: the day after the last, for one of
/// whole days.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub uid: String,
    pub summary: String,
    pub location: String,
    pub description: String,
    pub start: When,
    pub end: When,
    pub repeat: Repeat,
    read_start: Option<(When, String, Zone)>,
    read_end: Option<(When, Option<String>)>,
    read_repeat: Repeat,
    sequence: Option<u32>,
    skipped: Vec<String>,
    kept: Vec<String>,
    pieces: Vec<Piece>,
}

impl Event {
    /// A new event from `start` to `end`, alone in an object of its own.
    pub fn new(uid: impl Into<String>, start: When, end: When) -> Self {
        Self {
            uid: uid.into(),
            summary: String::new(),
            location: String::new(),
            description: String::new(),
            start,
            end,
            repeat: Repeat::Never,
            read_start: None,
            read_end: None,
            read_repeat: Repeat::Never,
            sequence: None,
            skipped: Vec::new(),
            kept: Vec::new(),
            pieces: [
                "BEGIN:VCALENDAR",
                "VERSION:2.0",
                "PRODID:-//Meridian//Calendar//EN",
            ]
            .into_iter()
            .map(|line| Piece::Line(line.to_owned()))
            .chain([Piece::Event, Piece::Line("END:VCALENDAR".to_owned())])
            .collect(),
        }
    }

    /// The event of `text`.
    ///
    /// # Errors
    /// When `text` holds no event but repeats moved, one that does not end,
    /// or one whose start cannot be read.
    pub fn parse(text: &str) -> Result<Self, Error> {
        let lines = unfold(text);
        let mut pieces = Vec::new();
        let mut main: Option<Vec<String>> = None;
        let mut lines = lines.into_iter();
        while let Some(line) = lines.next() {
            if !line.eq_ignore_ascii_case("BEGIN:VEVENT") {
                pieces.push(Piece::Line(line));
                continue;
            }
            let block = event_block(line, &mut lines)?;
            let moved = block
                .iter()
                .any(|line| property(line).is_some_and(|(name, _, _)| name == "RECURRENCE-ID"));
            if moved {
                pieces.push(Piece::Moved(block));
            } else if main.is_none() {
                main = Some(block);
                pieces.push(Piece::Event);
            } else {
                pieces.extend(block.into_iter().map(Piece::Line));
            }
        }
        let block = main.ok_or(Error::NoEvent)?;
        let mut event = Self::read(&block)?;
        event.pieces = pieces;
        Ok(event)
    }

    fn read(block: &[String]) -> Result<Self, Error> {
        let inner = &block[1..block.len() - 1];
        let mut event = Self::new("", When::At(0), When::At(0));
        let mut start = None;
        let mut end_line = None;
        let mut duration = None;
        let mut depth = 0;
        for line in inner {
            let parsed = property(line);
            match parsed
                .as_ref()
                .map(|(name, _, value)| (name.as_str(), value))
            {
                Some(("BEGIN", _)) => depth += 1,
                Some(("END", _)) => depth -= 1,
                _ => {}
            }
            let Some((name, params, value)) = parsed.filter(|_| depth == 0) else {
                event.kept.push(line.clone());
                continue;
            };
            match name.as_str() {
                "UID" => value.trim().clone_into(&mut event.uid),
                "SUMMARY" => event.summary = unescape(&value),
                "LOCATION" => event.location = unescape(&value),
                "DESCRIPTION" => event.description = unescape(&value),
                "DTSTAMP" => {}
                "SEQUENCE" => event.sequence = value.trim().parse().ok(),
                "DTSTART" => start = Some((moment(&params, &value), line.clone())),
                "DTEND" => end_line = Some((moment(&params, &value), line.clone())),
                "DURATION" => duration = Some((seconds(&value), line.clone())),
                "RRULE" => event.read_repeat = Repeat::of(&value),
                "EXDATE" => event.skipped.push(line.clone()),
                _ => event.kept.push(line.clone()),
            }
        }
        let Some((Some((when, zone)), line)) = start else {
            return Err(Error::NoStart);
        };
        event.start = when;
        event.read_start = Some((when, line, zone));
        let (end, line) = match (end_line, duration) {
            (Some((Some((end, _)), line)), _) => (end, Some(line)),
            (_, Some((Some(seconds), line))) => (after(when, seconds), Some(line)),
            _ => (after(when, 0), None),
        };
        event.end = end;
        event.read_end = Some((end, line));
        event.repeat = event.read_repeat.clone();
        Ok(event)
    }

    /// Whether repeats of it were left out or moved, which a change of its
    /// start or of how it repeats puts back.
    pub fn has_exceptions(&self) -> bool {
        !self.skipped.is_empty()
            || self
                .pieces
                .iter()
                .any(|piece| matches!(piece, Piece::Moved(_)))
    }

    /// Leaves out the repeat starting at `start`, in seconds since the
    /// epoch.
    pub fn skip(&mut self, start: i64) {
        let Ok(time) = glib::DateTime::from_unix_utc(start) else {
            return;
        };
        let zone = self
            .read_start
            .as_ref()
            .map_or(Zone::Floating, |read| read.2.clone());
        let line = match &zone {
            Zone::Day => time
                .to_local()
                .ok()
                .and_then(|time| time.format("EXDATE;VALUE=DATE:%Y%m%d").ok())
                .map(String::from),
            Zone::Utc => time.format("EXDATE:%Y%m%dT%H%M%SZ").ok().map(String::from),
            Zone::Named(name) => known_zone(name)
                .and_then(|zone| time.to_timezone(&zone).ok())
                .and_then(|time| time.format("%Y%m%dT%H%M%S").ok())
                .map(|wall| format!("EXDATE;TZID={name}:{wall}")),
            Zone::Floating => time
                .to_local()
                .ok()
                .and_then(|time| time.format("EXDATE:%Y%m%dT%H%M%S").ok())
                .map(String::from),
        };
        self.skipped.extend(line);
    }

    /// The object, its event as changed.
    pub fn written(&self) -> String {
        let start = match &self.read_start {
            Some((read, line, _)) if *read == self.start => line.clone(),
            _ => written_moment("DTSTART", self.start),
        };
        let end = match &self.read_end {
            Some((read, line)) if *read == self.end && self.start_kept() => line.clone(),
            _ => Some(written_moment("DTEND", self.end)),
        };
        let reshaped = !self.start_kept() || self.repeat != self.read_repeat;
        let changed_times = reshaped
            || self
                .read_end
                .as_ref()
                .is_none_or(|(end, _)| *end != self.end);
        let mut event = vec!["BEGIN:VEVENT".to_owned(), format!("UID:{}", self.uid)];
        if let Ok(now) = glib::DateTime::now_utc()
            && let Ok(stamp) = now.format("DTSTAMP:%Y%m%dT%H%M%SZ")
        {
            event.push(stamp.into());
        }
        event.push(start);
        event.extend(end);
        if let Some(rule) = self.repeat.rule() {
            event.push(format!("RRULE:{rule}"));
        }
        if !reshaped {
            event.extend(self.skipped.iter().cloned());
        }
        for (name, text) in [
            ("SUMMARY", &self.summary),
            ("LOCATION", &self.location),
            ("DESCRIPTION", &self.description),
        ] {
            if !text.is_empty() {
                event.push(format!("{name}:{}", escape(text)));
            }
        }
        if let Some(sequence) = self.sequence {
            let sequence = if changed_times {
                sequence + 1
            } else {
                sequence
            };
            event.push(format!("SEQUENCE:{sequence}"));
        }
        event.extend(self.kept.iter().cloned());
        event.push("END:VEVENT".to_owned());
        let mut written = String::new();
        for piece in &self.pieces {
            match piece {
                Piece::Line(line) => fold(line, &mut written),
                Piece::Event => {
                    for line in &event {
                        fold(line, &mut written);
                    }
                }
                Piece::Moved(lines) if !reshaped => {
                    for line in lines {
                        fold(line, &mut written);
                    }
                }
                Piece::Moved(_) => {}
            }
        }
        written
    }

    fn start_kept(&self) -> bool {
        self.read_start
            .as_ref()
            .is_some_and(|(read, _, _)| *read == self.start)
    }
}

fn event_block(
    begin: String,
    lines: &mut impl Iterator<Item = String>,
) -> Result<Vec<String>, Error> {
    let mut block = vec![begin];
    let mut depth = 0;
    for line in lines {
        let ends = match property(&line) {
            Some((name, _, _)) if name == "BEGIN" => {
                depth += 1;
                false
            }
            Some((name, _, value)) if name == "END" => {
                let ends = depth == 0 && value.eq_ignore_ascii_case("VEVENT");
                depth -= 1;
                ends
            }
            _ => false,
        };
        block.push(line);
        if ends {
            return Ok(block);
        }
    }
    Err(Error::Unended)
}

fn written_moment(name: &str, when: When) -> String {
    match when {
        When::Day(year, month, day) => format!("{name};VALUE=DATE:{year:04}{month:02}{day:02}"),
        When::At(time) => {
            let local = local_zone().and_then(|zone| {
                let wall = glib::DateTime::from_unix_local(time)
                    .ok()?
                    .format("%Y%m%dT%H%M%S")
                    .ok()?;
                Some(format!("{name};TZID={zone}:{wall}"))
            });
            local.unwrap_or_else(|| {
                let wall = glib::DateTime::from_unix_utc(time)
                    .ok()
                    .and_then(|time| time.format("%Y%m%dT%H%M%SZ").ok())
                    .map(String::from)
                    .unwrap_or_default();
                format!("{name}:{wall}")
            })
        }
    }
}

fn local_zone() -> Option<String> {
    let name = glib::TimeZone::local().identifier();
    let name = name.as_str();
    let named = !name.is_empty() && !name.starts_with([':', '/']) && name != "UTC";
    (named && glib::TimeZone::from_identifier(Some(name)).is_some()).then(|| name.to_owned())
}

fn known_zone(name: &str) -> Option<glib::TimeZone> {
    std::iter::once(name)
        .chain(name.match_indices('/').map(|(at, _)| &name[at + 1..]))
        .filter(|candidate| !candidate.is_empty() && !candidate.starts_with('/'))
        .find_map(|candidate| glib::TimeZone::from_identifier(Some(candidate)))
}

fn moment(params: &str, value: &str) -> Option<(When, Zone)> {
    let value = value.trim();
    let number = |range: std::ops::Range<usize>| value.get(range)?.parse::<i32>().ok();
    let (year, month, day) = (number(0..4)?, number(4..6)?, number(6..8)?);
    if value.len() == 8 {
        return Some((When::Day(year, month, day), Zone::Day));
    }
    if value.get(8..9) != Some("T") {
        return None;
    }
    let (hour, minute, second) = (number(9..11)?, number(11..13)?, number(13..15)?);
    let tzid = params.split(';').find_map(|param| {
        let (key, value) = param.split_once('=')?;
        key.eq_ignore_ascii_case("TZID")
            .then(|| value.trim_matches('"').to_owned())
    });
    let (zone, kept) = if value.ends_with(['Z', 'z']) {
        (glib::TimeZone::utc(), Zone::Utc)
    } else if let Some(tzid) = tzid {
        (
            known_zone(&tzid).unwrap_or_else(glib::TimeZone::local),
            Zone::Named(tzid),
        )
    } else {
        (glib::TimeZone::local(), Zone::Floating)
    };
    let time =
        glib::DateTime::new(&zone, year, month, day, hour, minute, f64::from(second)).ok()?;
    Some((When::At(time.to_unix()), kept))
}

fn after(start: When, seconds: i64) -> When {
    match start {
        When::At(time) => When::At(time + seconds),
        When::Day(year, month, day) => {
            let days = i32::try_from(((seconds + 43_200) / 86_400).max(1)).unwrap_or(1);
            glib::DateTime::from_utc(year, month, day, 0, 0, 0.0)
                .and_then(|date| date.add_days(days))
                .map_or(start, |date| {
                    let (year, month, day) = date.ymd();
                    When::Day(year, month, day)
                })
        }
    }
}

fn property(line: &str) -> Option<(String, String, String)> {
    let mut quoted = false;
    let colon = line.char_indices().find_map(|(at, letter)| match letter {
        '"' => {
            quoted = !quoted;
            None
        }
        ':' if !quoted => Some(at),
        _ => None,
    })?;
    let (head, value) = (&line[..colon], &line[colon + 1..]);
    let (name, params) = head.split_at(head.find(';').unwrap_or(head.len()));
    Some((
        name.to_ascii_uppercase(),
        params.to_owned(),
        value.to_owned(),
    ))
}

fn seconds(text: &str) -> Option<i64> {
    let text = text.trim();
    let (sign, text) = match text.strip_prefix('-') {
        Some(text) => (-1, text),
        None => (1, text.strip_prefix('+').unwrap_or(text)),
    };
    let text = text.strip_prefix('P')?;
    let mut total = 0;
    let mut number = String::new();
    let mut in_time = false;
    for letter in text.chars() {
        let unit = match letter {
            '0'..='9' => {
                number.push(letter);
                continue;
            }
            'T' => {
                in_time = true;
                continue;
            }
            'W' => 604_800,
            'D' => 86_400,
            'H' if in_time => 3_600,
            'M' if in_time => 60,
            'S' if in_time => 1,
            _ => return None,
        };
        total += number.parse::<i64>().ok()? * unit;
        number.clear();
    }
    Some(sign * total)
}

#[cfg(test)]
mod tests {
    use super::{Error, Event, Repeat, When};

    const STANDUP: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Example//EN\r\nBEGIN:VTIMEZONE\r\nTZID:Europe/Berlin\r\nEND:VTIMEZONE\r\nBEGIN:VEVENT\r\nUID:standup\r\nDTSTAMP:20261001T080000Z\r\nDTSTART;TZID=Europe/Berlin:20261005T090000\r\nDURATION:PT15M\r\nRRULE:FREQ=DAILY;COUNT=5\r\nEXDATE;TZID=Europe/Berlin:20261007T090000\r\nSUMMARY:Standup\\, daily\r\nX-ODD;FOO=bar:kept\r\nSEQUENCE:2\r\nBEGIN:VALARM\r\nACTION:DISPLAY\r\nTRIGGER:-PT5M\r\nEND:VALARM\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:standup\r\nRECURRENCE-ID;TZID=Europe/Berlin:20261008T090000\r\nDTSTART;TZID=Europe/Berlin:20261008T100000\r\nDURATION:PT15M\r\nSUMMARY:Standup\\, later\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

    fn at(iso: &str) -> When {
        When::At(
            glib::DateTime::from_iso8601(iso, None)
                .expect("a time")
                .to_unix(),
        )
    }

    #[test]
    fn an_event_is_read_in_its_time_zone_with_its_repeat_and_text() {
        let event = Event::parse(STANDUP).unwrap();
        assert_eq!(event.uid, "standup");
        assert_eq!(event.summary, "Standup, daily");
        assert_eq!(event.start, at("2026-10-05T07:00:00Z"));
        assert_eq!(event.end, at("2026-10-05T07:15:00Z"));
        assert_eq!(event.repeat, Repeat::Other("FREQ=DAILY;COUNT=5".to_owned()));
        assert!(event.has_exceptions());
    }

    #[test]
    fn what_is_not_changed_is_written_back_as_it_was() {
        let mut event = Event::parse(STANDUP).unwrap();
        "Standup\nin the hall".clone_into(&mut event.summary);
        let written = event.written();
        for kept in [
            "DTSTART;TZID=Europe/Berlin:20261005T090000\r\n",
            "DURATION:PT15M\r\n",
            "EXDATE;TZID=Europe/Berlin:20261007T090000\r\n",
            "X-ODD;FOO=bar:kept\r\n",
            "SEQUENCE:2\r\n",
            "BEGIN:VALARM\r\nACTION:DISPLAY\r\nTRIGGER:-PT5M\r\nEND:VALARM\r\nEND:VEVENT\r\n",
            "RECURRENCE-ID;TZID=Europe/Berlin:20261008T090000\r\n",
            "BEGIN:VTIMEZONE\r\nTZID:Europe/Berlin\r\nEND:VTIMEZONE\r\n",
        ] {
            assert!(written.contains(kept), "{kept:?} not in {written}");
        }
        assert!(written.contains("SUMMARY:Standup\\nin the hall\r\n"));
        assert!(
            !written.contains("20261001T080000Z"),
            "the stamp is renewed"
        );
        let again = Event::parse(&written).unwrap();
        assert_eq!(again.summary, event.summary);
        assert_eq!((again.start, again.end), (event.start, event.end));
    }

    #[test]
    fn moving_a_repeating_event_puts_back_its_repeats_left_out_or_moved() {
        let mut event = Event::parse(STANDUP).unwrap();
        event.start = at("2026-10-05T08:00:00Z");
        event.end = at("2026-10-05T08:30:00Z");
        let written = event.written();
        assert!(!written.contains("EXDATE"));
        assert!(!written.contains("RECURRENCE-ID"));
        assert!(written.contains("SEQUENCE:3\r\n"));
        let again = Event::parse(&written).unwrap();
        assert_eq!((again.start, again.end), (event.start, event.end));
        assert!(!again.has_exceptions());
    }

    #[test]
    fn a_repeat_left_out_is_written_in_the_start_s_time_zone() {
        let mut event = Event::parse(STANDUP).unwrap();
        event.skip(at("2026-10-09T07:00:00Z").unix().unwrap());
        assert!(
            event
                .written()
                .contains("EXDATE;TZID=Europe/Berlin:20261009T090000\r\n")
        );
    }

    #[test]
    fn a_new_event_of_whole_days_reads_back_as_written() {
        let mut event = Event::new("trip", When::Day(2026, 11, 14), When::Day(2026, 11, 16));
        "Trip".clone_into(&mut event.summary);
        event.repeat = Repeat::Yearly;
        let written = event.written();
        assert!(written.starts_with("BEGIN:VCALENDAR\r\n"));
        assert!(written.contains("DTSTART;VALUE=DATE:20261114\r\n"));
        assert!(written.contains("DTEND;VALUE=DATE:20261116\r\n"));
        assert!(written.contains("RRULE:FREQ=YEARLY\r\n"));
        let again = Event::parse(&written).unwrap();
        assert_eq!(again.summary, "Trip");
        assert_eq!(again.start, When::Day(2026, 11, 14));
        assert_eq!(again.end, When::Day(2026, 11, 16));
        assert_eq!(again.repeat, Repeat::Yearly);
    }

    #[test]
    fn a_timed_new_event_reads_back_at_its_times() {
        let start = at("2026-11-15T09:30:00Z");
        let end = at("2026-11-15T10:00:00Z");
        let event = Event::new("call", start, end);
        let again = Event::parse(&event.written()).unwrap();
        assert_eq!((again.start, again.end), (start, end));
    }

    #[test]
    fn an_end_left_out_is_the_start_or_the_next_day() {
        let day = "BEGIN:VEVENT\r\nUID:d\r\nDTSTART;VALUE=DATE:20261231\r\nEND:VEVENT\r\n";
        assert_eq!(Event::parse(day).unwrap().end, When::Day(2027, 1, 1));
        let moment = "BEGIN:VEVENT\r\nUID:m\r\nDTSTART:20261231T120000Z\r\nEND:VEVENT\r\n";
        let event = Event::parse(moment).unwrap();
        assert_eq!(event.end, event.start);
        assert_eq!(
            Event::parse("BEGIN:VTODO\r\nUID:t\r\nEND:VTODO\r\n"),
            Err(Error::NoEvent)
        );
        assert_eq!(
            Event::parse("BEGIN:VEVENT\r\nUID:x\r\nSUMMARY:no start\r\nEND:VEVENT\r\n"),
            Err(Error::NoStart)
        );
    }
}
