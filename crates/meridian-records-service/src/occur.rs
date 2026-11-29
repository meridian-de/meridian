//! When events are on: an event's repeats over a stretch of time, as its
//! rule says but for the repeats left out or put on another time, and the
//! stretch an event can be on at all, to find it by.

use std::{collections::HashMap, fmt::Write as _};

use chrono::{DateTime, TimeZone};
use rrule::{RRuleSet, Tz};

const MOST_REPEATS: u16 = 400;
/// The most repeats of a rule walked for one query, from its start: a
/// daily event for 270 years, an hourly one for 11. Those before the time
/// asked for are walked too, as a rule is only read forward.
const MOST_STEPS: usize = 100_000;
const MOST_QUERY_STEPS: usize = 1_000_000;
const ONCE: &str = "RRULE:FREQ=DAILY;COUNT=1";

/// One time an event is on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Occurrence {
    pub summary: String,
    /// Seconds since the epoch.
    pub start: i64,
    pub end: i64,
    pub all_day: bool,
}

impl Occurrence {
    fn on(&self, from: i64, to: i64) -> bool {
        self.start < to && (self.end > from || self.start >= from)
    }
}

/// What is left of one query's walk through its events' repeats.
pub struct Steps {
    left: usize,
    unwalked: usize,
}

impl Default for Steps {
    fn default() -> Self {
        Self {
            left: MOST_QUERY_STEPS,
            unwalked: 0,
        }
    }
}

impl Steps {
    /// Says in the log how many events the query left unwalked, if any.
    pub fn tell(&self) {
        if self.unwalked > 0 {
            tracing::warn!(
                "{} repeating events were not walked, past {MOST_QUERY_STEPS} repeats a query",
                self.unwalked
            );
        }
    }
}

/// The events of `objects`, each an iCalendar text of one or more VEVENTs,
/// on `from` up to `to`: each recurring one once for every repeat there but
/// those left out or moved, which come as events of their own. Their
/// repeats are walked as far as `steps` lets.
pub fn occurrences(objects: &[&str], from: i64, to: i64, steps: &mut Steps) -> Vec<Occurrence> {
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
        let Some(start) = component.start() else {
            continue;
        };
        let all_day = component.all_day();
        let length = component.length(all_day, &start);
        let starts = match component.rule() {
            Some(rule) => repeats(
                component,
                rule,
                moved
                    .get(component.value("UID").unwrap_or_default())
                    .map_or(&[], Vec::as_slice),
                from,
                to,
                length,
                steps,
            )
            .unwrap_or_else(|| vec![start]),
            None => vec![start],
        };
        let summary = component.value("SUMMARY").map(unescape).unwrap_or_default();
        let summary = crate::store::one_line(summary);
        for start in starts {
            let Some(end) = length.after(start.timestamp()) else {
                continue;
            };
            let occurrence = Occurrence {
                summary: summary.clone(),
                start: start.timestamp(),
                end,
                all_day,
            };
            if occurrence.on(from, to) {
                found.push(occurrence);
            }
        }
    }
    found
}

/// The stretch the events of `object` can be on: from their first start to
/// their last end, the end none for an event repeating without end, and
/// none at all for an object without events.
pub fn bounds(object: &str) -> Option<(i64, Option<i64>)> {
    let mut first: Option<i64> = None;
    let mut last: Option<Option<i64>> = Some(None);
    for component in Component::all(object) {
        let Some(start) = component.start() else {
            continue;
        };
        let length = component.length(component.all_day(), &start);
        first = Some(first.map_or(start.timestamp(), |first| first.min(start.timestamp())));
        let end = match component.rule() {
            Some(rule) => component.last_repeat(rule, length),
            None => length.after(start.timestamp()),
        };
        last = match (last, end) {
            (Some(kept), Some(end)) => Some(Some(kept.map_or(end, |kept| kept.max(end)))),
            _ => None,
        };
    }
    Some((first?, last.flatten()))
}

/// The UID of the first event or task of `object`.
pub fn uid(object: &str) -> Option<String> {
    first_component(object).and_then(|(_, uid)| uid)
}

/// Which kind of component `object` holds: "VEVENT", "VTODO", or the like.
pub fn kind(object: &str) -> Option<String> {
    first_component(object).map(|(kind, _)| kind)
}

fn first_component(object: &str) -> Option<(String, Option<String>)> {
    let mut within: Vec<String> = Vec::new();
    let mut found: Option<(String, Option<String>)> = None;
    for line in object.split('\n') {
        let Some((name, _, value)) = property(line.trim_end_matches('\r')) else {
            continue;
        };
        let value = value.trim();
        match name.as_str() {
            "BEGIN" => {
                let kind = value.to_ascii_uppercase();
                let top = within.iter().all(|outer| outer == "VCALENDAR");
                if found.is_none() && top && kind != "VCALENDAR" && kind != "VTIMEZONE" {
                    found = Some((kind.clone(), None));
                }
                within.push(kind);
            }
            "END" => {
                let kind = within.pop();
                if let Some((found_kind, _)) = &found
                    && kind.as_ref() == Some(found_kind)
                    && within.iter().all(|outer| outer == "VCALENDAR")
                {
                    return found;
                }
            }
            "UID" => {
                if let Some((found_kind, uid @ None)) = &mut found
                    && within.last() == Some(found_kind)
                {
                    *uid = Some(value.to_owned());
                }
            }
            _ => {}
        }
    }
    found
}

fn repeats(
    component: &Component,
    rule: &str,
    moved: &[DateTime<Tz>],
    from: i64,
    to: i64,
    length: Length,
    steps: &mut Steps,
) -> Option<Vec<DateTime<Tz>>> {
    let set = component.rule_set(rule)?;
    let set = moved.iter().fold(set, |set, moment| set.exdate(*moment));
    let reach = match length {
        Length::Days(days) => i64::from(days) * 86_400,
        Length::Seconds(seconds) => seconds,
    };
    let after = Tz::UTC.timestamp_opt(from - reach, 0).single()?;
    let before = Tz::UTC.timestamp_opt(to, 0).single()?;
    // Limited, its own walk past dates left out stays bounded too.
    let set = set.limit();
    let mut found = Vec::new();
    for (step, moment) in set.into_iter().enumerate() {
        if moment > before || found.len() == usize::from(MOST_REPEATS) {
            break;
        }
        if step == MOST_STEPS {
            tracing::warn!(
                "event {} repeats more than {MOST_STEPS} times before the time asked for",
                component.value("UID").unwrap_or_default()
            );
            break;
        }
        if steps.left == 0 {
            steps.unwalked += 1;
            break;
        }
        steps.left -= 1;
        if moment >= after {
            found.push(moment);
        }
    }
    Some(found)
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

impl Length {
    fn after(self, start: i64) -> Option<i64> {
        match self {
            Length::Days(days) => jiff::Timestamp::from_second(start)
                .ok()?
                .to_zoned_datetime(jiff::tz::TimeZone::system())
                .checked_add(jiff::Span::new().days(days))
                .ok()
                .map(|end| end.timestamp().as_second()),
            Length::Seconds(seconds) => Some(start + seconds),
        }
    }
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

    fn start(&self) -> Option<DateTime<Tz>> {
        let (params, value) = self.get("DTSTART")?;
        moment(params, value)
    }

    fn all_day(&self) -> bool {
        self.get("DTSTART").is_some_and(|(params, value)| {
            params.to_ascii_uppercase().contains("VALUE=DATE") && value.len() == 8
        })
    }

    fn rule(&self) -> Option<&str> {
        if self.get("RECURRENCE-ID").is_some() {
            return None;
        }
        self.value("RRULE")
    }

    fn rule_set(&self, rule: &str) -> Option<RRuleSet> {
        let (params, value) = self.get("DTSTART")?;
        let mut text = format!("DTSTART{}:{value}\nRRULE:{rule}", start_params(params));
        for name in ["EXDATE", "RDATE"] {
            for (params, value) in self.get_all(name) {
                let _ = write!(text, "\n{name}{}:{value}", start_params(params));
            }
        }
        text.parse()
            .inspect_err(|error| tracing::warn!("a repeating event's rule was not read: {error}"))
            .ok()
    }

    fn last_repeat(&self, rule: &str, length: Length) -> Option<i64> {
        let rule = rule.to_ascii_uppercase();
        let ends = rule.contains("UNTIL=") || rule.contains("COUNT=");
        if !ends || self.get("RDATE").is_some() {
            return None;
        }
        let set = self.rule_set(&rule)?;
        let dates = set.all(u16::MAX).dates;
        if dates.len() == usize::from(u16::MAX) {
            return None;
        }
        length.after(dates.last()?.timestamp())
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

    fn day(day: i32) -> (i64, i64) {
        let start = jiff::civil::date(2026, 10, i8::try_from(day).expect("a day"))
            .to_zoned_datetime(jiff::tz::TimeZone::system())
            .expect("a day");
        let end = start.tomorrow().expect("the next day");
        (start.timestamp().as_second(), end.timestamp().as_second())
    }

    fn summaries(objects: &[&str], day_of_month: i32) -> Vec<String> {
        let (start, end) = day(day_of_month);
        occurrences(objects, start, end, &mut Steps::default())
            .into_iter()
            .map(|occurrence| occurrence.summary)
            .collect()
    }

    const STANDUP: &str = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:standup\r\nDTSTART:20261005T090000\r\nDTEND:20261005T091500\r\nSUMMARY:Standup\r\nRRULE:FREQ=DAILY;COUNT=5\r\nEXDATE:20261007T090000\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

    #[test]
    fn a_repeating_event_is_on_each_of_its_days_but_those_left_out() {
        assert_eq!(summaries(&[STANDUP], 6), ["Standup"]);
        assert!(summaries(&[STANDUP], 7).is_empty());
        assert!(summaries(&[STANDUP], 10).is_empty());
    }

    #[test]
    fn a_rule_repeating_long_before_the_time_asked_for_is_walked_only_so_far() {
        let every_second = |start: &str| {
            format!(
                "BEGIN:VEVENT\r\nUID:tick\r\nDTSTART:{start}\r\nDURATION:PT1S\r\nSUMMARY:Tick\r\nRRULE:FREQ=SECONDLY\r\nEND:VEVENT\r\n"
            )
        };
        let (start, _) = day(5);
        let (_, end) = day(11);
        let far = every_second("19000101T000000");
        assert!(occurrences(&[&far], start, end, &mut Steps::default()).is_empty());
        let near = every_second("20261005T000000");
        let near = occurrences(&[&near], start, end, &mut Steps::default());
        assert_eq!(near.len(), usize::from(MOST_REPEATS));

        // One query walks no more than its steps, however many such
        // events it has; those past them show nothing.
        let mut objects = vec![STANDUP.to_owned()];
        objects.extend((0..20).map(|_| far.clone()));
        let objects: Vec<&str> = objects.iter().map(String::as_str).collect();
        let mut steps = Steps::default();
        let found = occurrences(&objects, start, end, &mut steps);
        assert_eq!(found.len(), 4, "the standup's days but the one left out");
        assert_eq!((steps.left, steps.unwalked), (0, 11));
    }

    #[test]
    fn a_summary_longer_than_a_line_is_cut_at_a_character() {
        let long = format!("{}é{}", "a".repeat(1023), "b".repeat(1024));
        let event = format!(
            "BEGIN:VEVENT\r\nUID:long\r\nDTSTART:20261006T090000\r\nDURATION:PT1H\r\nSUMMARY:{long}\r\nEND:VEVENT\r\n"
        );
        assert_eq!(summaries(&[&event], 6), ["a".repeat(1023)]);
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
    fn an_event_after_its_time_zone_is_told_by_its_own_kind_and_uid() {
        let zoned = "BEGIN:VCALENDAR\r\nBEGIN:VTIMEZONE\r\nTZID:Europe/Kyiv\r\nBEGIN:STANDARD\r\nDTSTART:20001029T040000\r\nEND:STANDARD\r\nEND:VTIMEZONE\r\nBEGIN:VEVENT\r\nBEGIN:VALARM\r\nUID:alarm\r\nEND:VALARM\r\nUID:review\r\nDTSTART;TZID=Europe/Kyiv:20261115T100000\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        assert_eq!(kind(zoned).as_deref(), Some("VEVENT"));
        assert_eq!(uid(zoned).as_deref(), Some("review"));
    }

    #[test]
    fn a_time_zone_of_a_service_s_own_naming_is_read() {
        let call = "BEGIN:VEVENT\r\nUID:call\r\nDTSTART;TZID=/freeassociation.sourceforge.net/Pacific/Kiritimati:20261020T010000\r\nDURATION:PT1H\r\nSUMMARY:Call\r\nEND:VEVENT\r\n";
        let (start, _) = day(1);
        let occurrence = occurrences(&[call], start, start + 60 * 86_400, &mut Steps::default())
            .pop()
            .expect("the call");
        let at = "2026-10-19T11:00:00Z"
            .parse::<jiff::Timestamp>()
            .expect("a time")
            .as_second();
        assert_eq!((occurrence.start, occurrence.end), (at, at + 3600));
    }

    #[test]
    fn an_event_is_found_within_its_first_start_and_last_end() {
        let (start, _) = day(5);
        let (_, end) = day(9);
        let quarter = 9 * 3600;
        assert_eq!(
            bounds(STANDUP),
            Some((start + quarter, Some(end - 86_400 + quarter + 900)))
        );
        let forever = "BEGIN:VEVENT\r\nUID:gym\r\nDTSTART:20261005T180000\r\nRRULE:FREQ=WEEKLY\r\nEND:VEVENT\r\n";
        assert_eq!(bounds(forever).map(|(_, last)| last), Some(None));
        assert_eq!(bounds("BEGIN:VTODO\r\nUID:milk\r\nEND:VTODO\r\n"), None);
        assert_eq!(kind(STANDUP).as_deref(), Some("VEVENT"));
        assert_eq!(uid(STANDUP).as_deref(), Some("standup"));
        assert_eq!(
            uid("BEGIN:VTODO\r\nUID:milk\r\nEND:VTODO\r\n").as_deref(),
            Some("milk")
        );
    }
}
