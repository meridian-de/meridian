//! The records on disk: one `SQLite` database, written by this service alone.
//! A contact is kept as the vCard it was given, byte for byte, with its
//! numbers and addresses beside it to be found by; an event as its
//! iCalendar text, with when it can be on.

mod events;
mod mail;
mod remote;

use std::{
    collections::HashMap,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
};

pub use mail::{Header, MailAccount};
use meridian_records::{
    Card, LOCAL_BOOK, State, Way, WireCall, WireConversation, WirePerson, WireText, number,
};
pub use remote::{Collection, Dirty, Found, Kind};
use rusqlite::{Connection, OptionalExtension, params};

/// What a call to the store got wrong.
#[derive(Debug)]
pub enum Refused {
    /// The caller asked for something that cannot be: a card that is not a
    /// vCard, an entry or address book that is not there.
    Asked(String),
    Database(rusqlite::Error),
}

impl From<rusqlite::Error> for Refused {
    fn from(error: rusqlite::Error) -> Self {
        Self::Database(error)
    }
}

pub type Done<T> = Result<T, Refused>;

const SCHEMA: &[&str] = &[
    "
    CREATE TABLE books (id TEXT PRIMARY KEY, name TEXT NOT NULL);
    INSERT INTO books (id, name) VALUES ('local', '');
    CREATE TABLE people (id INTEGER PRIMARY KEY);
    CREATE TABLE entries (
        id TEXT PRIMARY KEY,
        book TEXT NOT NULL REFERENCES books (id) ON DELETE CASCADE,
        person INTEGER NOT NULL REFERENCES people (id),
        vcard TEXT NOT NULL,
        sorted TEXT NOT NULL
    );
    CREATE INDEX entries_by_person ON entries (person);
    CREATE TABLE numbers (
        entry TEXT NOT NULL REFERENCES entries (id) ON DELETE CASCADE,
        digits TEXT NOT NULL,
        tail TEXT
    );
    CREATE INDEX numbers_by_digits ON numbers (digits);
    CREATE INDEX numbers_by_tail ON numbers (tail);
    CREATE INDEX numbers_by_entry ON numbers (entry);
    CREATE TABLE addresses (
        entry TEXT NOT NULL REFERENCES entries (id) ON DELETE CASCADE,
        address TEXT NOT NULL
    );
    CREATE INDEX addresses_by_address ON addresses (address);
    CREATE INDEX addresses_by_entry ON addresses (entry);
    CREATE TABLE calls (
        id INTEGER PRIMARY KEY,
        number TEXT NOT NULL,
        at INTEGER NOT NULL,
        talked INTEGER NOT NULL,
        way INTEGER NOT NULL
    );
    CREATE INDEX calls_by_time ON calls (at);
    CREATE TABLE texts (
        id INTEGER PRIMARY KEY,
        number TEXT NOT NULL,
        body TEXT NOT NULL,
        at INTEGER NOT NULL,
        state INTEGER NOT NULL,
        read INTEGER NOT NULL
    );
    CREATE INDEX texts_by_number ON texts (number, at);
",
    "
    CREATE TABLE accounts (
        id TEXT PRIMARY KEY,
        name TEXT NOT NULL,
        url TEXT NOT NULL,
        user TEXT NOT NULL,
        problem TEXT NOT NULL DEFAULT '',
        synced INTEGER NOT NULL DEFAULT 0
    );
    ALTER TABLE books ADD COLUMN account TEXT REFERENCES accounts (id) ON DELETE CASCADE;
    ALTER TABLE books ADD COLUMN url TEXT;
    ALTER TABLE books ADD COLUMN token TEXT;
    ALTER TABLE books ADD COLUMN shown INTEGER NOT NULL DEFAULT 1;
    ALTER TABLE entries ADD COLUMN href TEXT;
    ALTER TABLE entries ADD COLUMN etag TEXT;
    ALTER TABLE entries ADD COLUMN dirty INTEGER NOT NULL DEFAULT 0;
    CREATE UNIQUE INDEX entries_by_href ON entries (book, href);
    CREATE TABLE calendars (
        id TEXT PRIMARY KEY,
        account TEXT REFERENCES accounts (id) ON DELETE CASCADE,
        name TEXT NOT NULL,
        color TEXT NOT NULL DEFAULT '',
        url TEXT,
        token TEXT,
        shown INTEGER NOT NULL DEFAULT 1
    );
    INSERT INTO calendars (id, name) VALUES ('local', '');
    CREATE TABLE events (
        id TEXT PRIMARY KEY,
        calendar TEXT NOT NULL REFERENCES calendars (id) ON DELETE CASCADE,
        uid TEXT NOT NULL,
        kind TEXT NOT NULL,
        ics TEXT NOT NULL,
        first INTEGER,
        last INTEGER,
        href TEXT,
        etag TEXT,
        dirty INTEGER NOT NULL DEFAULT 0
    );
    CREATE INDEX events_by_time ON events (kind, first, last);
    CREATE UNIQUE INDEX events_by_href ON events (calendar, href);
    CREATE TABLE removed (collection TEXT NOT NULL, href TEXT NOT NULL, etag TEXT);
",
    // Events synced with a time zone were kept as of the kind of the time
    // zone's first part: fetched again whole.
    "
    DELETE FROM events
        WHERE kind NOT IN ('VEVENT', 'VTODO', 'VJOURNAL') AND href IS NOT NULL AND NOT dirty;
    UPDATE calendars SET token = NULL WHERE url IS NOT NULL;
",
    "
    ALTER TABLE accounts ADD COLUMN address TEXT NOT NULL DEFAULT '';
    ALTER TABLE accounts ADD COLUMN sender TEXT NOT NULL DEFAULT '';
    ALTER TABLE accounts ADD COLUMN imap TEXT NOT NULL DEFAULT '';
    ALTER TABLE accounts ADD COLUMN smtp TEXT NOT NULL DEFAULT '';
    CREATE TABLE mailboxes (
        id TEXT PRIMARY KEY,
        account TEXT NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
        name TEXT NOT NULL,
        role TEXT NOT NULL DEFAULT '',
        validity INTEGER,
        modseq INTEGER,
        UNIQUE (account, name)
    );
    CREATE TABLE mail (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        mailbox TEXT NOT NULL REFERENCES mailboxes (id) ON DELETE CASCADE,
        uid INTEGER NOT NULL,
        message_id TEXT NOT NULL DEFAULT '',
        subject TEXT NOT NULL DEFAULT '',
        sender TEXT NOT NULL DEFAULT '',
        address TEXT NOT NULL DEFAULT '',
        people TEXT NOT NULL DEFAULT '',
        at INTEGER NOT NULL DEFAULT 0,
        size INTEGER NOT NULL DEFAULT 0,
        seen INTEGER NOT NULL DEFAULT 0,
        flagged INTEGER NOT NULL DEFAULT 0,
        answered INTEGER NOT NULL DEFAULT 0,
        attached INTEGER NOT NULL DEFAULT 0,
        snippet TEXT NOT NULL DEFAULT '',
        kept INTEGER NOT NULL DEFAULT 0,
        leaving INTEGER NOT NULL DEFAULT 0,
        UNIQUE (mailbox, uid)
    );
    CREATE INDEX mail_by_time ON mail (mailbox, at);
    CREATE VIRTUAL TABLE mail_words USING fts5 (
        subject, people, body,
        content = '', contentless_delete = 1, tokenize = 'unicode61 remove_diacritics 2'
    );
    CREATE TRIGGER mail_gone AFTER DELETE ON mail BEGIN
        DELETE FROM mail_words WHERE rowid = old.id;
    END;
    CREATE TABLE mail_changes (
        id INTEGER PRIMARY KEY,
        mail INTEGER NOT NULL REFERENCES mail (id) ON DELETE CASCADE,
        change TEXT NOT NULL
    );
",
    "
    ALTER TABLE accounts ADD COLUMN allow_insecure INTEGER NOT NULL DEFAULT 0;
",
];

/// The folder the records are kept in.
pub fn folder() -> PathBuf {
    meridian_dirs::data_home().join("meridian-records")
}

pub struct Store {
    database: Connection,
    folder: PathBuf,
}

impl Store {
    /// The records in `folder`, made with the folder if it is not there. Only
    /// the user may read either.
    ///
    /// # Errors
    /// When the database cannot be opened or brought up to date.
    pub fn open(folder: &Path) -> Done<Self> {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(folder)
            .map_err(|error| {
                Refused::Asked(format!("cannot make {}: {error}", folder.display()))
            })?;
        let path = folder.join("records.db");
        let database = Connection::open(&path)?;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        database.execute_batch("PRAGMA journal_mode = WAL; PRAGMA foreign_keys = ON;")?;
        let made: usize = database
            .query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))?
            .try_into()
            .unwrap_or(0);
        for (version, change) in (1_i64..).zip(SCHEMA).skip(made) {
            let transaction = database.unchecked_transaction()?;
            transaction.execute_batch(change)?;
            transaction.pragma_update(None, "user_version", version)?;
            transaction.commit()?;
        }
        Ok(Self {
            database,
            folder: folder.to_owned(),
        })
    }

    /// Everyone in the address books shown, each person's entries by the
    /// names they are shown by, and people by their first entry's.
    pub fn people(&self) -> Done<Vec<WirePerson>> {
        let mut query = self.database.prepare(
            "SELECT entries.id, book, person, vcard FROM entries
                     JOIN books ON books.id = entries.book
                     WHERE books.shown ORDER BY sorted, entries.id",
        )?;
        let rows = query.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?;
        let mut people: Vec<WirePerson> = Vec::new();
        let mut placed: HashMap<i64, usize> = HashMap::new();
        for row in rows {
            let (id, book, person, vcard) = row?;
            let at = *placed.entry(person).or_insert_with(|| {
                people.push((person.to_string(), Vec::new()));
                people.len() - 1
            });
            people[at].1.push((id, book, vcard));
        }
        Ok(people)
    }

    /// Keeps `vcard` as the entry `entry` in `book`, or as a new entry, a
    /// person of its own, for an empty `entry`; gives back its id. With no
    /// `book`, an entry stays in its own and a new one goes in the local
    /// address book. An entry
    /// of an account's address book is marked to be sent to its server, and
    /// one moved out of it is taken off the server.
    pub fn save(&self, entry: &str, book: &str, vcard: &str) -> Done<String> {
        let transaction = self.database.unchecked_transaction()?;
        // No book given keeps an entry in its own, and a new one here.
        let own: Option<String> = if book.is_empty() && !entry.is_empty() {
            transaction
                .query_row(
                    "SELECT book FROM entries WHERE id = ?1",
                    params![entry],
                    |row| row.get(0),
                )
                .optional()?
        } else {
            None
        };
        let book = match own.as_deref() {
            Some(own) => own,
            None if book.is_empty() => LOCAL_BOOK,
            None => book,
        };
        let remote: Option<bool> = transaction
            .query_row(
                "SELECT url IS NOT NULL FROM books WHERE id = ?1",
                params![book],
                |row| row.get(0),
            )
            .optional()?;
        let Some(remote) = remote else {
            return Err(Refused::Asked(format!("no address book {book}")));
        };
        let entry = (!entry.is_empty()).then_some(entry);
        if let Some(entry) = entry {
            let was: Option<(String, Option<String>, Option<String>)> = transaction
                .query_row(
                    "SELECT book, href, etag FROM entries WHERE id = ?1",
                    params![entry],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()?;
            if let Some((was_in, Some(href), etag)) = was
                && was_in != book
            {
                remote::tombstone(&transaction, &was_in, &href, etag.as_deref())?;
                transaction.execute(
                    "UPDATE entries SET href = NULL, etag = NULL WHERE id = ?1",
                    params![entry],
                )?;
            }
        }
        let id = write_entry(&transaction, entry, book, vcard)?;
        transaction.execute(
            "UPDATE entries SET dirty = ?2 WHERE id = ?1",
            params![id, remote],
        )?;
        transaction.commit()?;
        Ok(id)
    }

    /// Takes `entry` out, and its person with it when it was their last; one
    /// on a server is taken off it at the next sync.
    pub fn remove(&self, entry: &str) -> Done<()> {
        let transaction = self.database.unchecked_transaction()?;
        let person = person_of(&transaction, entry)?;
        let kept: Option<(String, Option<String>, Option<String>)> = transaction
            .query_row(
                "SELECT book, href, etag FROM entries WHERE id = ?1",
                params![entry],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        if let Some((book, Some(href), etag)) = kept {
            remote::tombstone(&transaction, &book, &href, etag.as_deref())?;
        }
        transaction.execute("DELETE FROM entries WHERE id = ?1", params![entry])?;
        forget_if_empty(&transaction, person)?;
        transaction.commit()?;
        Ok(())
    }

    /// Makes one person of `entries`, the first one's, giving back who.
    pub fn join(&self, entries: &[String]) -> Done<String> {
        let Some(first) = entries.first() else {
            return Err(Refused::Asked("nothing to join".to_owned()));
        };
        let transaction = self.database.unchecked_transaction()?;
        let person = person_of(&transaction, first)?;
        for entry in &entries[1..] {
            let was = person_of(&transaction, entry)?;
            transaction.execute(
                "UPDATE entries SET person = ?2 WHERE id = ?1",
                params![entry, person],
            )?;
            forget_if_empty(&transaction, was)?;
        }
        transaction.commit()?;
        Ok(person.to_string())
    }

    /// Makes `entry` a person of its own.
    pub fn part(&self, entry: &str) -> Done<()> {
        let transaction = self.database.unchecked_transaction()?;
        let was = person_of(&transaction, entry)?;
        transaction.execute("INSERT INTO people DEFAULT VALUES", [])?;
        let person = transaction.last_insert_rowid();
        transaction.execute(
            "UPDATE entries SET person = ?2 WHERE id = ?1",
            params![entry, person],
        )?;
        forget_if_empty(&transaction, was)?;
        transaction.commit()?;
        Ok(())
    }

    /// Entries of different people sharing a number or an address, grouped
    /// by what joins them; each group spans more than one person.
    pub fn suggested(&self) -> Done<Vec<Vec<String>>> {
        let mut query = self.database.prepare(
            "SELECT one.id, other.id FROM numbers a
                 JOIN numbers b ON a.entry < b.entry
                     AND (a.digits = b.digits OR (a.tail IS NOT NULL AND a.tail = b.tail))
                 JOIN entries one ON one.id = a.entry
                 JOIN entries other ON other.id = b.entry
                 WHERE one.person != other.person
             UNION
             SELECT one.id, other.id FROM addresses a
                 JOIN addresses b ON a.entry < b.entry AND a.address = b.address
                 JOIN entries one ON one.id = a.entry
                 JOIN entries other ON other.id = b.entry
                 WHERE one.person != other.person",
        )?;
        let pairs = query
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(grouped(pairs))
    }

    /// Who `number` belongs to: their person and the name they are shown by,
    /// [`one_line`] long.
    pub fn named(&self, number: &str) -> Done<Option<(String, String)>> {
        let digits = number::digits(number);
        if digits.is_empty() {
            return Ok(None);
        }
        let person: Option<i64> = self
            .database
            .query_row(
                "SELECT entries.person FROM numbers JOIN entries ON entries.id = numbers.entry
                     WHERE numbers.digits = ?1 OR (?2 IS NOT NULL AND numbers.tail = ?2)
                     ORDER BY numbers.digits != ?1, entries.sorted LIMIT 1",
                params![digits, number::tail(number)],
                |row| row.get(0),
            )
            .optional()?;
        let Some(person) = person else {
            return Ok(None);
        };
        let mut query = self
            .database
            .prepare("SELECT vcard FROM entries WHERE person = ?1 ORDER BY sorted, id")?;
        let name = query
            .query_map(params![person], |row| row.get::<_, String>(0))?
            .filter_map(|vcard| Card::parse(&vcard.ok()?).ok())
            .map(|card| card.shown_name().to_owned())
            .find(|name| !name.trim().is_empty())
            .unwrap_or_default();
        Ok(Some((person.to_string(), one_line(name))))
    }

    pub fn add_call(&self, number: &str, way: Way, at: i64, talked: i64) -> Done<i64> {
        self.database.execute(
            "INSERT INTO calls (number, at, talked, way) VALUES (?1, ?2, ?3, ?4)",
            params![number, at, talked, way.wire()],
        )?;
        Ok(self.database.last_insert_rowid())
    }

    /// The calls kept, the newest first, up to `most`.
    pub fn recent_calls(&self, most: u32) -> Done<Vec<WireCall>> {
        let mut query = self.database.prepare(
            "SELECT id, number, at, talked, way FROM calls ORDER BY at DESC, id DESC LIMIT ?1",
        )?;
        Ok(query
            .query_map(params![most], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            })?
            .collect::<Result<_, _>>()?)
    }

    pub fn remove_calls(&self, ids: &[i64]) -> Done<()> {
        let transaction = self.database.unchecked_transaction()?;
        for id in ids {
            transaction.execute("DELETE FROM calls WHERE id = ?1", params![id])?;
        }
        transaction.commit()?;
        Ok(())
    }

    pub fn clear_calls(&self) -> Done<()> {
        self.database.execute("DELETE FROM calls", [])?;
        Ok(())
    }

    /// Keeps a message, giving back its id and whether it was kept just
    /// now: one received that is kept already, the same words from the same
    /// number at the same time, is not kept twice.
    pub fn add_text(&self, number: &str, body: &str, at: i64, state: State) -> Done<(i64, bool)> {
        if state == State::Received {
            let kept: Option<i64> = self
                .database
                .query_row(
                    "SELECT id FROM texts WHERE number = ?1 AND body = ?2 AND at = ?3 AND state = ?4",
                    params![number, body, at, state.wire()],
                    |row| row.get(0),
                )
                .optional()?;
            if let Some(id) = kept {
                return Ok((id, false));
            }
        }
        self.database.execute(
            "INSERT INTO texts (number, body, at, state, read) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![number, body, at, state.wire(), state != State::Received],
        )?;
        Ok((self.database.last_insert_rowid(), true))
    }

    /// Sets the state of the message `id`, giving back its number.
    pub fn set_text_state(&self, id: i64, state: State) -> Done<String> {
        self.database
            .query_row(
                "UPDATE texts SET state = ?2 WHERE id = ?1 RETURNING number",
                params![id, state.wire()],
                |row| row.get(0),
            )
            .optional()?
            .ok_or_else(|| Refused::Asked(format!("no message {id}")))
    }

    /// Marks the messages of `number` read: whether any was unread.
    pub fn mark_read(&self, number: &str) -> Done<bool> {
        let marked = self.database.execute(
            "UPDATE texts SET read = 1 WHERE number = ?1 AND read = 0",
            params![number],
        )?;
        Ok(marked > 0)
    }

    /// Each number's newest message with how many of its messages are
    /// unread, the newest first.
    pub fn conversations(&self) -> Done<Vec<WireConversation>> {
        let mut query = self.database.prepare(
            "SELECT id, number, body, at, state, read,
                 (SELECT COUNT(*) FROM texts unread WHERE unread.number = texts.number AND unread.read = 0)
             FROM texts
             WHERE id = (SELECT newest.id FROM texts newest WHERE newest.number = texts.number
                         ORDER BY newest.at DESC, newest.id DESC LIMIT 1)
             ORDER BY at DESC, id DESC",
        )?;
        Ok(query
            .query_map([], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                ))
            })?
            .collect::<Result<_, _>>()?)
    }

    /// The messages to and from `number`, oldest first.
    pub fn texts(&self, number: &str) -> Done<Vec<WireText>> {
        let mut query = self.database.prepare(
            "SELECT id, number, body, at, state, read FROM texts WHERE number = ?1 ORDER BY at, id",
        )?;
        Ok(query
            .query_map(params![number], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            })?
            .collect::<Result<_, _>>()?)
    }

    /// Takes out the messages `ids`, giving back the numbers they were to
    /// and from.
    pub fn remove_texts(&self, ids: &[i64]) -> Done<Vec<String>> {
        let transaction = self.database.unchecked_transaction()?;
        let mut numbers: Vec<String> = Vec::new();
        for id in ids {
            let number: Option<String> = transaction
                .query_row(
                    "DELETE FROM texts WHERE id = ?1 RETURNING number",
                    params![id],
                    |row| row.get(0),
                )
                .optional()?;
            if let Some(number) = number
                && !numbers.contains(&number)
            {
                numbers.push(number);
            }
        }
        transaction.commit()?;
        Ok(numbers)
    }
}

fn write_entry(
    transaction: &Connection,
    entry: Option<&str>,
    book: &str,
    vcard: &str,
) -> Done<String> {
    let mut card =
        Card::parse(vcard).map_err(|error| Refused::Asked(format!("not a vCard: {error}")))?;
    let mut vcard = vcard.to_owned();
    if card.uid.is_empty() {
        card.uid = uuid::Uuid::new_v4().to_string();
        vcard = card.written();
    }
    let sorted = card.shown_name().trim().to_lowercase();
    let id = match entry {
        None => {
            transaction.execute("INSERT INTO people DEFAULT VALUES", [])?;
            let person = transaction.last_insert_rowid();
            let id = uuid::Uuid::new_v4().to_string();
            transaction.execute(
                "INSERT INTO entries (id, book, person, vcard, sorted) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![id, book, person, vcard, sorted],
            )?;
            id
        }
        Some(entry) => {
            let changed = transaction.execute(
                "UPDATE entries SET book = ?2, vcard = ?3, sorted = ?4 WHERE id = ?1",
                params![entry, book, vcard, sorted],
            )?;
            if changed == 0 {
                return Err(Refused::Asked(format!("no entry {entry}")));
            }
            transaction.execute("DELETE FROM numbers WHERE entry = ?1", params![entry])?;
            transaction.execute("DELETE FROM addresses WHERE entry = ?1", params![entry])?;
            entry.to_owned()
        }
    };
    for phone in &card.phones {
        let digits = number::digits(&phone.number);
        if !digits.is_empty() {
            transaction.execute(
                "INSERT INTO numbers (entry, digits, tail) VALUES (?1, ?2, ?3)",
                params![id, digits, number::tail(&phone.number)],
            )?;
        }
    }
    for email in &card.emails {
        let address = email.address.trim().to_lowercase();
        if !address.is_empty() {
            transaction.execute(
                "INSERT INTO addresses (entry, address) VALUES (?1, ?2)",
                params![id, address],
            )?;
        }
    }
    Ok(id)
}

fn person_of(database: &Connection, entry: &str) -> Done<i64> {
    database
        .query_row(
            "SELECT person FROM entries WHERE id = ?1",
            params![entry],
            |row| row.get(0),
        )
        .optional()?
        .ok_or_else(|| Refused::Asked(format!("no entry {entry}")))
}

fn forget_if_empty(database: &Connection, person: i64) -> Done<()> {
    database.execute(
        "DELETE FROM people WHERE id = ?1 AND NOT EXISTS (SELECT 1 FROM entries WHERE person = ?1)",
        params![person],
    )?;
    Ok(())
}

fn grouped(pairs: Vec<(String, String)>) -> Vec<Vec<String>> {
    let mut groups: Vec<Vec<String>> = Vec::new();
    for (one, other) in pairs {
        let with_one = groups.iter().position(|group| group.contains(&one));
        let with_other = groups.iter().position(|group| group.contains(&other));
        match (with_one, with_other) {
            (Some(a), Some(b)) if a == b => {}
            (Some(a), Some(b)) => {
                let merged = groups.remove(a.max(b));
                groups[a.min(b)].extend(merged);
            }
            (Some(a), None) => groups[a].push(other),
            (None, Some(b)) => groups[b].push(one),
            (None, None) => groups.push(vec![one, other]),
        }
    }
    groups
}

/// The most of a text meant for one line of the shell or the lock screen
/// given whole, which lay it all out before they cut it.
const MOST_LINE_BYTES: usize = 1024;

/// `text`, cut to [`MOST_LINE_BYTES`] at a character's start. What others
/// write may be any length, and the item it comes from stays whole.
pub fn one_line(mut text: String) -> String {
    text.truncate(text.floor_char_boundary(MOST_LINE_BYTES));
    text
}

#[cfg(test)]
mod tests {
    use meridian_records::{Card, State, Way, vcard::Phone};

    use super::Store;

    fn too_long() -> String {
        format!("{}é{}", "a".repeat(1023), "b".repeat(1024))
    }

    fn card(name: &str, number: &str) -> String {
        let mut card = Card::new("", name);
        card.phones.push(Phone {
            number: number.to_owned(),
            kind: meridian_records::vcard::Kind::Mobile,
        });
        card.written()
    }

    #[test]
    fn an_entry_saved_with_no_book_stays_in_its_account_s_book() {
        use super::{Found, Kind};
        let folder = tempfile::tempdir().unwrap();
        let store = Store::open(folder.path()).unwrap();
        store
            .add_account("a", "Home", "https://example.org/", "ada", false)
            .unwrap();
        let found = Found {
            kind: Kind::Book,
            url: "https://example.org/ada/people/".to_owned(),
            name: "People".to_owned(),
            color: String::new(),
        };
        store.keep_collections("a", &[found]).unwrap();
        let book = store.collections("a").unwrap().remove(0);
        let href = "https://example.org/ada/people/grace.vcf";
        store
            .keep_remote(&book, href, Some("1"), &card("Grace Hopper", "+1 555 010"))
            .unwrap();
        let entry = store.people().unwrap()[0].1[0].0.clone();
        store
            .save(&entry, "", &card("Grace B. Hopper", "+1 555 010"))
            .unwrap();
        assert_eq!(store.people().unwrap()[0].1[0].1, book.id);
        assert!(store.tombstones(&book).unwrap().is_empty());
        let dirty = store.dirty(&book).unwrap();
        assert_eq!(dirty[0].href.as_deref(), Some(href));
        let alan = store.save("", "", &card("Alan", "1")).unwrap();
        let alan_book = store
            .people()
            .unwrap()
            .into_iter()
            .flat_map(|(_, entries)| entries)
            .find(|(id, ..)| *id == alan)
            .map(|(_, book, _)| book);
        assert_eq!(alan_book.as_deref(), Some("local"));
    }

    #[test]
    fn a_card_is_kept_as_given_and_found_by_its_number() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::open(folder.path()).unwrap();
        let given = "BEGIN:VCARD\r\nVERSION:3.0\r\nUID:ada\r\nFN:Ada Lovelace\r\nTEL:+44 20 7946 0001\r\nX-ODD;FOO=bar:kept\r\nEND:VCARD\r\n";
        let id = store.save("", "", given).unwrap();
        let people = store.people().unwrap();
        assert_eq!(people.len(), 1);
        assert_eq!(people[0].1, [(id, "local".to_owned(), given.to_owned())]);
        let (_, name) = store.named("020 7946 0001").unwrap().unwrap();
        assert_eq!(name, "Ada Lovelace");
        assert!(store.named("112").unwrap().is_none());
        store
            .save("", "", &card(&too_long(), "+1 555 011"))
            .unwrap();
        let (_, name) = store.named("+1 555 011").unwrap().unwrap();
        assert_eq!(name, "a".repeat(1023));
        assert!(store.save("", "", "not a card").is_err());
        assert!(store.save("", "work", given).is_err());
    }

    #[test]
    fn entries_joined_are_one_person_and_part_again() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::open(folder.path()).unwrap();
        let home = store
            .save("", "", &card("Grace", "+1 555 010 2030"))
            .unwrap();
        let work = store
            .save("", "", &card("Grace Hopper", "555 010 2030"))
            .unwrap();
        let alone = store
            .save("", "", &card("Alan", "+44 1234 567 890"))
            .unwrap();
        let mut suggested = store.suggested().unwrap();
        assert_eq!(suggested.len(), 1);
        suggested[0].sort();
        let mut expected = vec![home.clone(), work.clone()];
        expected.sort();
        assert_eq!(suggested[0], expected);
        store.join(&[home.clone(), work.clone()]).unwrap();
        assert!(store.suggested().unwrap().is_empty());
        let people = store.people().unwrap();
        assert_eq!(people.len(), 2);
        let grace = people.iter().find(|person| person.1.len() == 2).unwrap();
        assert!(grace.1.iter().any(|entry| entry.0 == work));
        store.part(&work).unwrap();
        assert_eq!(store.people().unwrap().len(), 3);
        store.remove(&alone).unwrap();
        store.remove(&home).unwrap();
        assert_eq!(store.people().unwrap().len(), 1);
    }

    #[test]
    fn a_message_given_again_is_kept_once_and_conversations_count_unread() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::open(folder.path()).unwrap();
        let (first, added) = store.add_text("+1555", "hi", 10, State::Received).unwrap();
        assert!(added);
        assert_eq!(
            store.add_text("+1555", "hi", 10, State::Received).unwrap(),
            (first, false)
        );
        store
            .add_text("+1555", "there", 20, State::Received)
            .unwrap();
        let (sent, _) = store
            .add_text("+1666", "lunch?", 15, State::Sending)
            .unwrap();
        assert_eq!(store.set_text_state(sent, State::Sent).unwrap(), "+1666");
        let shown: Vec<(String, u32)> = store
            .conversations()
            .unwrap()
            .into_iter()
            .map(|conversation| (conversation.2, conversation.6))
            .collect();
        assert_eq!(shown, [("there".to_owned(), 2), ("lunch?".to_owned(), 0)]);
        assert!(store.mark_read("+1555").unwrap());
        assert_eq!(store.conversations().unwrap()[0].6, 0);
        assert!(!store.mark_read("+1555").unwrap(), "nothing left unread");
        assert_eq!(
            store.remove_texts(&[first, sent]).unwrap(),
            ["+1555", "+1666"]
        );
        assert_eq!(store.texts("+1555").unwrap().len(), 1);
    }

    #[test]
    fn calls_come_back_newest_first_until_cleared() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::open(folder.path()).unwrap();
        for (at, way) in [(10, Way::Missed), (30, Way::Outgoing), (20, Way::Incoming)] {
            store.add_call(&format!("+1{at}"), way, at, 0).unwrap();
        }
        let ways: Vec<u32> = store
            .recent_calls(2)
            .unwrap()
            .into_iter()
            .map(|call| call.4)
            .collect();
        assert_eq!(ways, [Way::Outgoing.wire(), Way::Incoming.wire()]);
        store.clear_calls().unwrap();
        assert!(store.recent_calls(10).unwrap().is_empty());
    }

    #[test]
    fn this_device_s_book_and_calendar_are_hidden_apart() {
        use super::Kind;
        let folder = tempfile::tempdir().unwrap();
        let store = Store::open(folder.path()).unwrap();
        store.set_shown(Kind::Calendar, "local", false).unwrap();
        assert!(!store.calendars().unwrap()[0].4);
        assert!(store.books().unwrap()[0].3);
        store.set_shown(Kind::Book, "local", false).unwrap();
        assert!(!store.books().unwrap()[0].3);
        assert!(store.set_shown(Kind::Book, "nowhere", true).is_err());
    }
}
