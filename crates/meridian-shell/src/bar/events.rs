//! Events from the calendar data service, which online accounts and the
//! like feed: read for a stretch of days, each recurring one repeated over
//! it. Without the service there are none.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    fmt::Write as _,
    rc::Rc,
};

use chrono::{DateTime, TimeZone};
use gio::prelude::*;
use meridian_toolkit::canvas::Color;
use rrule::{RRuleSet, Tz};

const SOURCES: &str = "org.gnome.evolution.dataserver.Sources5";
const SOURCES_PATH: &str = "/org/gnome/evolution/dataserver/SourceManager";
const SOURCE: &str = "org.gnome.evolution.dataserver.Source";
const FACTORY: &str = "org.gnome.evolution.dataserver.Calendar8";
const FACTORY_PATH: &str = "/org/gnome/evolution/dataserver/CalendarFactory";
const FACTORY_INTERFACE: &str = "org.gnome.evolution.dataserver.CalendarFactory";
const CALENDAR: &str = "org.gnome.evolution.dataserver.Calendar";
/// Of one event's repeats in the days read, more than six weeks of any.
const MOST_REPEATS: u16 = 400;
const ONCE: &str = "RRULE:FREQ=DAILY;COUNT=1";
const MOST_PARENTS: usize = 8;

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
}

#[derive(Clone)]
struct Opened {
    bus: String,
    path: String,
    color: Option<Color>,
}

#[derive(Default)]
pub struct Events {
    opened: RefCell<HashMap<String, Opened>>,
    asked: Cell<u64>,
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
            let found = events.find(&from, &to).await;
            if events.asked.get() == asked {
                then(found);
            }
        });
    }

    async fn find(&self, from: &glib::DateTime, to: &glib::DateTime) -> Vec<Event> {
        let Ok(connection) = gio::bus_get_future(gio::BusType::Session).await else {
            return Vec::new();
        };
        let (Some(start), Some(end)) = (utc(from), utc(to)) else {
            return Vec::new();
        };
        let query = format!("(occur-in-time-range? (make-time \"{start}\") (make-time \"{end}\"))");
        let mut found = Vec::new();
        for (uid, calendar) in self.calendars(&connection).await {
            let reply = connection
                .call_future(
                    Some(&calendar.bus),
                    &calendar.path,
                    CALENDAR,
                    "GetObjectList",
                    Some(&(query.as_str(),).to_variant()),
                    Some(glib::VariantTy::new("(as)").expect("a reply type")),
                    gio::DBusCallFlags::NONE,
                    -1,
                )
                .await;
            match reply.map(|reply| reply.get::<(Vec<String>,)>()) {
                Ok(Some((objects,))) => {
                    found.extend(occurrences(&objects, calendar.color, from, to));
                }
                Ok(None) => {}
                Err(error) => {
                    tracing::warn!("calendar {uid} gave no events: {error}");
                    self.opened.borrow_mut().remove(&uid);
                }
            }
        }
        found.sort_by(|a, b| (!a.all_day, &a.start).cmp(&(!b.all_day, &b.start)));
        found
    }

    async fn calendars(&self, connection: &gio::DBusConnection) -> Vec<(String, Opened)> {
        let reply = connection
            .call_future(
                Some(SOURCES),
                SOURCES_PATH,
                "org.freedesktop.DBus.ObjectManager",
                "GetManagedObjects",
                None,
                None,
                gio::DBusCallFlags::NONE,
                -1,
            )
            .await;
        let objects = match reply {
            Ok(reply) => reply.child_value(0),
            Err(error) => {
                tracing::debug!("no calendar sources: {error}");
                return Vec::new();
            }
        };
        let sources: HashMap<String, Source> = objects
            .iter()
            .filter_map(|object| {
                let source = entry(&object.child_value(1), SOURCE)?;
                let uid: String = entry(&source, "UID")?.get()?;
                let data: String = entry(&source, "Data")?.get()?;
                Some((uid, Source::read(&data)?))
            })
            .collect();
        let mut shown = Vec::new();
        for (uid, source) in &sources {
            if !source.shown || !enabled(&sources, uid) {
                continue;
            }
            let opened = self.opened.borrow().get(uid).cloned();
            let opened = match opened {
                Some(opened) => opened,
                None => match open(connection, uid).await {
                    Ok((bus, path)) => {
                        let opened = Opened {
                            bus,
                            path,
                            color: source.color,
                        };
                        self.opened.borrow_mut().insert(uid.clone(), opened.clone());
                        opened
                    }
                    Err(error) => {
                        tracing::warn!("calendar {uid} did not open: {error}");
                        continue;
                    }
                },
            };
            shown.push((uid.clone(), opened));
        }
        shown
    }
}

async fn open(
    connection: &gio::DBusConnection,
    uid: &str,
) -> Result<(String, String), glib::Error> {
    let reply = connection
        .call_future(
            Some(FACTORY),
            FACTORY_PATH,
            FACTORY_INTERFACE,
            "OpenCalendar",
            Some(&(uid,).to_variant()),
            Some(glib::VariantTy::new("(ss)").expect("a reply type")),
            gio::DBusCallFlags::NONE,
            -1,
        )
        .await?;
    let (path, bus): (String, String) = reply.get().unwrap_or_default();
    connection
        .call_future(
            Some(&bus),
            &path,
            CALENDAR,
            "Open",
            None,
            None,
            gio::DBusCallFlags::NONE,
            -1,
        )
        .await?;
    Ok((bus, path))
}

fn entry(dictionary: &glib::Variant, key: &str) -> Option<glib::Variant> {
    dictionary
        .iter()
        .find(|entry| entry.child_value(0).str() == Some(key))
        .map(|entry| {
            let value = entry.child_value(1);
            value.as_variant().unwrap_or(value)
        })
}

struct Source {
    enabled: bool,
    parent: String,
    shown: bool,
    color: Option<Color>,
}

impl Source {
    fn read(data: &str) -> Option<Self> {
        let file = glib::KeyFile::new();
        file.load_from_data(data, glib::KeyFileFlags::NONE).ok()?;
        Some(Self {
            enabled: file.boolean("Data Source", "Enabled").unwrap_or(true),
            parent: file
                .string("Data Source", "Parent")
                .map(String::from)
                .unwrap_or_default(),
            shown: file.has_group("Calendar")
                && file.boolean("Calendar", "Selected").unwrap_or(true),
            color: file
                .string("Calendar", "Color")
                .ok()
                .and_then(|color| meridian_accent::parse(color.as_str()))
                .map(meridian_accent::rgba),
        })
    }
}

fn enabled(sources: &HashMap<String, Source>, uid: &str) -> bool {
    let mut uid = uid;
    for _ in 0..MOST_PARENTS {
        let Some(source) = sources.get(uid) else {
            return true;
        };
        if !source.enabled {
            return false;
        }
        if source.parent.is_empty() {
            return true;
        }
        uid = &source.parent;
    }
    true
}

fn utc(time: &glib::DateTime) -> Option<String> {
    time.to_utc()
        .ok()?
        .format("%Y%m%dT%H%M%SZ")
        .ok()
        .map(String::from)
}

fn occurrences(
    objects: &[String],
    color: Option<Color>,
    from: &glib::DateTime,
    to: &glib::DateTime,
) -> Vec<Event> {
    let components: Vec<Component> = objects
        .iter()
        .flat_map(|object| Component::all(object))
        .collect();
    let mut moved: HashMap<&str, Vec<DateTime<Tz>>> = HashMap::new();
    for component in &components {
        if let (Some(uid), Some((params, value))) =
            (component.value("UID"), component.get("RECURRENCE-ID"))
            && let Some(moment) = moment(params, value)
        {
            moved.entry(uid).or_default().push(moment);
        }
    }
    let mut found = Vec::new();
    for component in &components {
        if component.value("STATUS") == Some("CANCELLED") {
            continue;
        }
        let Some((params, value)) = component.get("DTSTART") else {
            continue;
        };
        let Some(start) = moment(params, value) else {
            continue;
        };
        let all_day = params.to_ascii_uppercase().contains("VALUE=DATE") && value.len() == 8;
        let length = component.length(all_day, &start);
        let starts = match component.get("RRULE") {
            Some((_, rule)) if component.get("RECURRENCE-ID").is_none() => repeats(
                component,
                (params, value),
                rule,
                moved
                    .get(component.value("UID").unwrap_or_default())
                    .map_or(&[], Vec::as_slice),
                from,
                to,
                length,
            )
            .unwrap_or_else(|| vec![start]),
            _ => vec![start],
        };
        let summary = component.value("SUMMARY").map(unescape).unwrap_or_default();
        for start in starts {
            let Ok(start) = glib::DateTime::from_unix_local(start.timestamp()) else {
                continue;
            };
            let end = match length {
                Length::Days(days) => start.add_days(days),
                Length::Seconds(seconds) => start.add_seconds(seconds as f64),
            };
            let Ok(end) = end else {
                continue;
            };
            let event = Event {
                summary: summary.clone(),
                start,
                end,
                all_day,
                color,
            };
            if event.on(from, to) {
                found.push(event);
            }
        }
    }
    found
}

fn repeats(
    component: &Component,
    (params, value): (&str, &str),
    rule: &str,
    moved: &[DateTime<Tz>],
    from: &glib::DateTime,
    to: &glib::DateTime,
    length: Length,
) -> Option<Vec<DateTime<Tz>>> {
    let mut text = format!("DTSTART{}:{value}\nRRULE:{rule}", start_params(params));
    for name in ["EXDATE", "RDATE"] {
        for (params, value) in component.get_all(name) {
            let _ = write!(text, "\n{name}{}:{value}", start_params(params));
        }
    }
    let set: RRuleSet = match text.parse() {
        Ok(set) => set,
        Err(error) => {
            tracing::warn!("a repeating event's rule was not read: {error}");
            return None;
        }
    };
    let set = moved.iter().fold(set, |set, moment| set.exdate(*moment));
    let reach = match length {
        Length::Days(days) => i64::from(days) * 86_400,
        Length::Seconds(seconds) => seconds,
    };
    let after = Tz::UTC.timestamp_opt(from.to_unix() - reach, 0).single()?;
    let before = Tz::UTC.timestamp_opt(to.to_unix(), 0).single()?;
    Some(set.after(after).before(before).all(MOST_REPEATS).dates)
}

fn start_params(params: &str) -> String {
    let mut kept = String::new();
    for param in params.split(';').filter(|param| !param.is_empty()) {
        let (name, value) = param.split_once('=').unwrap_or((param, ""));
        match name.to_ascii_uppercase().as_str() {
            "VALUE" => {
                let _ = write!(kept, ";VALUE={value}");
            }
            "TZID" => {
                if let Some(zone) = known_zone(value.trim_matches('"')) {
                    let _ = write!(kept, ";TZID={zone}");
                }
            }
            _ => {}
        }
    }
    kept
}

fn known_zone(zone: &str) -> Option<&str> {
    std::iter::once(zone)
        .chain(zone.match_indices('/').map(|(at, _)| &zone[at + 1..]))
        .find(|candidate| {
            !candidate.is_empty()
                && format!("DTSTART;TZID={candidate}:20000101T000000\n{ONCE}")
                    .parse::<RRuleSet>()
                    .is_ok()
        })
}

fn moment(params: &str, value: &str) -> Option<DateTime<Tz>> {
    format!("DTSTART{}:{value}\n{ONCE}", start_params(params))
        .parse::<RRuleSet>()
        .ok()
        .map(|set| *set.get_dt_start())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Length {
    Days(i32),
    Seconds(i64),
}

struct Component {
    properties: Vec<(String, String, String)>,
}

impl Component {
    fn all(text: &str) -> Vec<Self> {
        let mut lines: Vec<String> = Vec::new();
        for line in text.split('\n') {
            let line = line.strip_suffix('\r').unwrap_or(line);
            match (line.strip_prefix([' ', '\t']), lines.last_mut()) {
                (Some(more), Some(last)) => last.push_str(more),
                _ => lines.push(line.to_owned()),
            }
        }
        let mut found = Vec::new();
        let mut within: Option<Self> = None;
        let mut depth = 0;
        for line in &lines {
            let Some((name, params, value)) = property(line) else {
                continue;
            };
            match (name.as_str(), value.to_ascii_uppercase().as_str()) {
                ("BEGIN", "VEVENT") if within.is_none() => {
                    within = Some(Self {
                        properties: Vec::new(),
                    });
                    depth = 0;
                }
                ("BEGIN", _) => depth += 1,
                ("END", "VEVENT") if depth == 0 => found.extend(within.take()),
                ("END", _) => depth -= 1,
                _ => {
                    if let Some(component) = within.as_mut()
                        && depth == 0
                    {
                        component.properties.push((name, params, value));
                    }
                }
            }
        }
        found
    }

    fn get(&self, name: &str) -> Option<(&str, &str)> {
        self.properties
            .iter()
            .find(|(found, _, _)| found == name)
            .map(|(_, params, value)| (params.as_str(), value.as_str()))
    }

    fn get_all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = (&'a str, &'a str)> {
        self.properties
            .iter()
            .filter(move |(found, _, _)| found == name)
            .map(|(_, params, value)| (params.as_str(), value.as_str()))
    }

    fn value(&self, name: &str) -> Option<&str> {
        self.get(name).map(|(_, value)| value)
    }

    fn length(&self, all_day: bool, start: &DateTime<Tz>) -> Length {
        let end = self
            .get("DTEND")
            .and_then(|(params, value)| moment(params, value));
        let seconds = end
            .map(|end| end.timestamp() - start.timestamp())
            .or_else(|| self.value("DURATION").and_then(duration));
        match (all_day, seconds) {
            (true, Some(seconds)) => Length::Days(((seconds + 43_200) / 86_400).max(1) as i32),
            (true, None) => Length::Days(1),
            (false, seconds) => Length::Seconds(seconds.unwrap_or(0).max(0)),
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

fn duration(text: &str) -> Option<i64> {
    let (sign, text) = match text.strip_prefix('-') {
        Some(text) => (-1, text),
        None => (1, text.strip_prefix('+').unwrap_or(text)),
    };
    let text = text.strip_prefix('P')?;
    let mut seconds = 0;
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
        seconds += number.parse::<i64>().ok()? * unit;
        number.clear();
    }
    Some(sign * seconds)
}

fn unescape(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut letters = text.chars();
    while let Some(letter) = letters.next() {
        if letter != '\\' {
            plain.push(letter);
            continue;
        }
        match letters.next() {
            Some('n' | 'N') => plain.push(' '),
            Some(escaped) => plain.push(escaped),
            None => {}
        }
    }
    plain
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(day: i32) -> (glib::DateTime, glib::DateTime) {
        let start = glib::DateTime::from_local(2026, 10, day, 0, 0, 0.0).expect("a day");
        let end = start.add_days(1).expect("the next day");
        (start, end)
    }

    fn summaries(objects: &[&str], day_of_month: i32) -> Vec<String> {
        let objects: Vec<String> = objects.iter().map(|object| (*object).to_owned()).collect();
        let (start, end) = day(day_of_month);
        occurrences(&objects, None, &start, &end)
            .into_iter()
            .map(|event| event.summary)
            .collect()
    }

    const STANDUP: &str = "BEGIN:VEVENT\r\nUID:standup\r\nDTSTART:20261005T090000\r\nDTEND:20261005T091500\r\nSUMMARY:Standup\r\nRRULE;X-EVOLUTION-ENDDATE=20261009T090000Z:FREQ=DAILY;COUNT=5\r\nEXDATE:20261007T090000\r\nEND:VEVENT\r\n";

    #[test]
    fn a_repeating_event_is_on_each_of_its_days_but_those_left_out() {
        assert_eq!(summaries(&[STANDUP], 6), ["Standup"]);
        assert!(summaries(&[STANDUP], 7).is_empty());
        assert!(summaries(&[STANDUP], 10).is_empty());
    }

    #[test]
    fn a_repeat_moved_is_on_its_new_day_only() {
        let moved = "BEGIN:VEVENT\r\nUID:standup\r\nRECURRENCE-ID:20261008T090000\r\nDTSTART:20261012T090000\r\nDTEND:20261012T091500\r\nSUMMARY:Standup\\, moved\r\nEND:VEVENT\r\n";
        assert!(summaries(&[STANDUP, moved], 8).is_empty());
        assert_eq!(summaries(&[STANDUP, moved], 12), ["Standup, moved"]);
    }

    #[test]
    fn an_all_day_event_takes_its_days_and_not_the_next() {
        let trip = "BEGIN:VEVENT\r\nUID:trip\r\nDTSTART;VALUE=DATE:20261014\r\nDTEND;VALUE=DATE:20261016\r\nSUMMARY:Trip\r\nBEGIN:VALARM\r\nSUMMARY:Alarm\r\nEND:VALARM\r\nEND:VEVENT\r\n";
        assert_eq!(summaries(&[trip], 15), ["Trip"]);
        assert!(summaries(&[trip], 16).is_empty());
    }

    #[test]
    fn a_time_zone_of_a_service_s_own_naming_is_read() {
        let call = "BEGIN:VEVENT\r\nUID:call\r\nDTSTART;TZID=/freeassociation.sourceforge.net/Pacific/Kiritimati:20261020T010000\r\nDURATION:PT1H\r\nSUMMARY:Call\r\nEND:VEVENT\r\n";
        let objects = [call.to_owned()];
        let (start, _) = day(1);
        let end = start.add_days(60).expect("two months on");
        let event = occurrences(&objects, None, &start, &end)
            .pop()
            .expect("the call");
        assert_eq!(
            event.start.to_unix(),
            glib::DateTime::from_iso8601("2026-10-19T11:00:00Z", None)
                .expect("a time")
                .to_unix()
        );
        assert_eq!(event.end.to_unix() - event.start.to_unix(), 3600);
    }
}
