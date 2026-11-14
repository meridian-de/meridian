//! vCards as the records keep them: read in versions 3 and 4, and written
//! back with every property not read here as it was, so that what syncs
//! an address book with a server loses nothing.

use std::fmt::Write as _;

/// A contact, from a vCard.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Card {
    pub uid: String,
    /// Its formatted name.
    pub name: String,
    pub phones: Vec<Phone>,
    pub emails: Vec<Email>,
    pub organization: String,
    pub note: String,
    version: String,
    structured: Option<(String, String)>,
    kept: Vec<String>,
}

/// A phone number and what kind of phone it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Phone {
    pub number: String,
    pub kind: Kind,
}

/// An email address and whose it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Email {
    pub address: String,
    pub kind: Kind,
}

/// What kind of number or address it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Kind {
    #[default]
    Other,
    Mobile,
    Home,
    Work,
}

impl Kind {
    const ALL: [Kind; 4] = [Kind::Mobile, Kind::Home, Kind::Work, Kind::Other];

    /// Every kind, in the order they are offered.
    pub fn all() -> [Kind; 4] {
        Self::ALL
    }

    fn of(types: &[String]) -> Self {
        let has = |name: &str| types.iter().any(|kind| kind.eq_ignore_ascii_case(name));
        if has("cell") {
            Kind::Mobile
        } else if has("home") {
            Kind::Home
        } else if has("work") {
            Kind::Work
        } else {
            Kind::Other
        }
    }

    fn written(self) -> Option<&'static str> {
        match self {
            Kind::Mobile => Some("cell"),
            Kind::Home => Some("home"),
            Kind::Work => Some("work"),
            Kind::Other => None,
        }
    }
}

/// Why a file holds no vCard.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    #[error("no BEGIN:VCARD")]
    NotACard,
    #[error("no END:VCARD")]
    Unended,
}

impl Card {
    /// A new contact called `name`, with an id of its own.
    pub fn new(uid: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            uid: uid.into(),
            name: name.into(),
            version: "4.0".to_owned(),
            ..Self::default()
        }
    }

    /// The first vCard in `text`.
    ///
    /// # Errors
    /// When `text` holds no vCard, or one that does not end.
    pub fn parse(text: &str) -> Result<Self, Error> {
        let mut lines = unfold(text).into_iter();
        if !lines
            .by_ref()
            .any(|line| line.eq_ignore_ascii_case("BEGIN:VCARD"))
        {
            return Err(Error::NotACard);
        }
        let mut card = Card::default();
        let mut structured = None;
        for line in lines {
            if line.eq_ignore_ascii_case("END:VCARD") {
                if card.version.is_empty() {
                    "3.0".clone_into(&mut card.version);
                }
                card.structured = structured.map(|written| (card.name.clone(), written));
                return Ok(card);
            }
            let Some(property) = Property::parse(&line) else {
                continue;
            };
            match property.name.as_str() {
                "VERSION" => card.version = property.value,
                "UID" => card.uid = unescape(&property.value),
                "FN" => card.name = unescape(&property.value),
                "N" => structured = Some(property.value),
                "TEL" => card.phones.push(Phone {
                    number: unescape(&property.value)
                        .trim_start_matches("tel:")
                        .to_owned(),
                    kind: Kind::of(&property.types),
                }),
                "EMAIL" => card.emails.push(Email {
                    address: unescape(&property.value),
                    kind: Kind::of(&property.types),
                }),
                "ORG" => {
                    card.organization = split(&property.value)
                        .into_iter()
                        .next()
                        .unwrap_or_default();
                }
                "NOTE" => card.note = unescape(&property.value),
                _ => card.kept.push(line),
            }
        }
        Err(Error::Unended)
    }

    /// The card as a vCard, in the version it was read in.
    pub fn written(&self) -> String {
        let mut lines = vec![
            "BEGIN:VCARD".to_owned(),
            format!("VERSION:{}", self.version),
            format!("UID:{}", escape(&self.uid)),
            format!("FN:{}", escape(&self.name)),
        ];
        // Version 3 asks for a structured name; one read is kept while the
        // name it went with is.
        match &self.structured {
            Some((name, structured)) if *name == self.name => lines.push(format!("N:{structured}")),
            _ if self.version.starts_with('3') => {
                let (given, family) = match self.name.rsplit_once(' ') {
                    Some((given, family)) => (given, family),
                    None => (self.name.as_str(), ""),
                };
                lines.push(format!("N:{};{};;;", escape(family), escape(given)));
            }
            _ => {}
        }
        for phone in &self.phones {
            lines.push(typed("TEL", phone.kind, &phone.number));
        }
        for email in &self.emails {
            lines.push(typed("EMAIL", email.kind, &email.address));
        }
        if !self.organization.is_empty() {
            lines.push(format!("ORG:{}", escape(&self.organization)));
        }
        if !self.note.is_empty() {
            lines.push(format!("NOTE:{}", escape(&self.note)));
        }
        lines.extend(self.kept.iter().cloned());
        lines.push("END:VCARD".to_owned());
        let mut written = String::new();
        for line in lines {
            fold(&line, &mut written);
        }
        written
    }

    /// What it is shown as: its name, else its organization, else its
    /// first number or address.
    pub fn shown_name(&self) -> &str {
        [
            self.name.as_str(),
            self.organization.as_str(),
            self.phones
                .first()
                .map_or("", |phone| phone.number.as_str()),
            self.emails
                .first()
                .map_or("", |email| email.address.as_str()),
        ]
        .into_iter()
        .find(|name| !name.trim().is_empty())
        .unwrap_or("")
    }
}

fn typed(name: &str, kind: Kind, value: &str) -> String {
    match kind.written() {
        Some(kind) => format!("{name};TYPE={kind}:{}", escape(value)),
        None => format!("{name}:{}", escape(value)),
    }
}

struct Property {
    name: String,
    types: Vec<String>,
    value: String,
}

impl Property {
    fn parse(line: &str) -> Option<Self> {
        let mut quoted = false;
        let colon = line.char_indices().find_map(|(at, character)| {
            match character {
                '"' => quoted = !quoted,
                ':' if !quoted => return Some(at),
                _ => {}
            }
            None
        })?;
        let (head, value) = (&line[..colon], &line[colon + 1..]);
        let mut parts = head.split(';');
        let name = parts.next()?;
        // A group, as `item1.TEL`, says nothing read here.
        let name = name.rsplit('.').next().unwrap_or(name).to_ascii_uppercase();
        let mut types = Vec::new();
        for parameter in parts {
            let (key, values) = parameter.split_once('=').unwrap_or(("TYPE", parameter));
            if key.eq_ignore_ascii_case("TYPE") {
                types.extend(
                    values
                        .trim_matches('"')
                        .split(',')
                        .map(|kind| kind.trim().to_owned()),
                );
            }
        }
        Some(Self {
            name,
            types,
            value: value.to_owned(),
        })
    }
}

pub(crate) fn unfold(text: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for line in text.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        match (line.strip_prefix([' ', '\t']), lines.last_mut()) {
            (Some(rest), Some(last)) => last.push_str(rest),
            _ if line.is_empty() => {}
            _ => lines.push(line.to_owned()),
        }
    }
    lines
}

pub(crate) fn fold(line: &str, written: &mut String) {
    let mut start = 0;
    let mut first = true;
    while start < line.len() {
        let room = if first { 75 } else { 74 };
        let mut end = (start + room).min(line.len());
        while !line.is_char_boundary(end) {
            end -= 1;
        }
        if !first {
            written.push(' ');
        }
        let _ = write!(written, "{}\r\n", &line[start..end]);
        start = end;
        first = false;
    }
}

pub(crate) fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '\\' => escaped.push_str("\\\\"),
            '\n' => escaped.push_str("\\n"),
            ',' => escaped.push_str("\\,"),
            ';' => escaped.push_str("\\;"),
            '\r' => {}
            other => escaped.push(other),
        }
    }
    escaped
}

pub(crate) fn unescape(text: &str) -> String {
    let mut unescaped = String::with_capacity(text.len());
    let mut characters = text.chars();
    while let Some(character) = characters.next() {
        if character != '\\' {
            unescaped.push(character);
            continue;
        }
        match characters.next() {
            Some('n' | 'N') => unescaped.push('\n'),
            Some(other) => unescaped.push(other),
            None => {}
        }
    }
    unescaped
}

fn split(value: &str) -> Vec<String> {
    let mut parts = vec![String::new()];
    let mut characters = value.chars();
    while let Some(character) = characters.next() {
        match character {
            '\\' => {
                if let Some(next) = characters.next() {
                    parts.last_mut().expect("a part").push('\\');
                    parts.last_mut().expect("a part").push(next);
                }
            }
            ';' => parts.push(String::new()),
            other => parts.last_mut().expect("a part").push(other),
        }
    }
    parts.into_iter().map(|part| unescape(&part)).collect()
}

#[cfg(test)]
mod tests {
    use super::{Card, Email, Kind, Phone};

    const THREE: &str = "BEGIN:VCARD\r\nVERSION:3.0\r\nUID:ada\r\nFN:Ada Lovelace\r\nN:Lovelace;Ada;;;\r\nTEL;TYPE=CELL:+44 20 7946 0001\r\nitem1.TEL;type=WORK;type=VOICE:020 7946 0002\r\nEMAIL;TYPE=INTERNET,HOME:ada@example.org\r\nORG:Analytical Engines;Notes\r\nNOTE:First line\\nsecond\\, with a comma\r\nX-SOCIAL;TYPE=mastodon:@ada@example.org\r\nPHOTO;ENCODING=b;TYPE=JPEG:/9j/4AAQSkZJRgABAQ\r\n  AAAQABAAD\r\nEND:VCARD\r\n";

    #[test]
    fn a_version_three_card_is_read_with_its_numbers_kinds_and_note() {
        let card = Card::parse(THREE).unwrap();
        assert_eq!(card.uid, "ada");
        assert_eq!(card.name, "Ada Lovelace");
        assert_eq!(
            card.phones,
            [
                Phone {
                    number: "+44 20 7946 0001".to_owned(),
                    kind: Kind::Mobile
                },
                Phone {
                    number: "020 7946 0002".to_owned(),
                    kind: Kind::Work
                },
            ]
        );
        assert_eq!(
            card.emails,
            [Email {
                address: "ada@example.org".to_owned(),
                kind: Kind::Home
            }]
        );
        assert_eq!(card.organization, "Analytical Engines");
        assert_eq!(card.note, "First line\nsecond, with a comma");
    }

    #[test]
    fn what_is_not_read_is_written_back_as_it_was() {
        let card = Card::parse(THREE).unwrap();
        let written = card.written();
        assert!(written.contains("X-SOCIAL;TYPE=mastodon:@ada@example.org\r\n"));
        assert!(written.contains("N:Lovelace;Ada;;;\r\n"));
        assert!(written.contains("VERSION:3.0\r\n"));
        let again = Card::parse(&written).unwrap();
        assert_eq!(again, card);
    }

    #[test]
    fn a_long_line_is_folded_and_read_back_whole() {
        let mut card = Card::new("long", "Grace");
        card.note = "é".repeat(100);
        let written = card.written();
        assert!(written.lines().all(|line| line.len() <= 76));
        assert_eq!(Card::parse(&written).unwrap().note, card.note);
    }

    #[test]
    fn a_renamed_version_three_card_gets_a_structured_name_of_its_new_one() {
        let mut card = Card::parse(THREE).unwrap();
        card.name = "Augusta King".to_owned();
        assert!(card.written().contains("N:King;Augusta;;;\r\n"));
    }

    #[test]
    fn a_card_with_no_name_is_shown_by_its_number() {
        let mut card = Card::new("n", "");
        card.phones.push(Phone {
            number: "112".to_owned(),
            kind: Kind::Other,
        });
        assert_eq!(card.shown_name(), "112");
    }
}
