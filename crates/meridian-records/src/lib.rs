//! The Meridian session's records: the contacts, the calls made and taken,
//! the messages sent and received, the calendars and the online accounts
//! that feed contacts and calendars, which the records service keeps and
//! every app and part reads over the session bus.

pub mod access;
pub mod ics;
mod mail;
pub mod number;
pub mod vcard;

use glib::{Variant, variant::ToVariant};

pub use crate::{
    mail::{
        Attachment, Flag, Letter, Mail, Mailbox, Outgoing, WireLetter, WireMail, WireMailbox,
        WireOutgoing,
    },
    number::same_number,
    vcard::Card,
};

/// The records service's name on the session bus.
pub const NAME: &str = "org.meridian.Records";
/// The path of its one object.
pub const PATH: &str = "/org/meridian/Records";
pub const CONTACTS: &str = "org.meridian.Records.Contacts";
pub const CALLS: &str = "org.meridian.Records.Calls";
pub const MESSAGES: &str = "org.meridian.Records.Messages";
pub const CALENDARS: &str = "org.meridian.Records.Calendars";
pub const ACCOUNTS: &str = "org.meridian.Records.Accounts";
pub const MAIL: &str = "org.meridian.Records.Mail";
/// Where a caller asks to be told what changes. Changes are told to each
/// caller let see them, not broadcast, so that a sandboxed app hears only
/// of the kinds it may use.
pub const FOLLOWING: &str = "org.meridian.Records.Following";
const SERVER_WAIT_MS: i32 = 180_000;
/// The address book kept on this device alone.
pub const LOCAL_BOOK: &str = "local";
/// The calendar kept on this device alone.
pub const LOCAL_CALENDAR: &str = "local";

/// What the service's object answers to.
pub const INTROSPECTION: &str = r#"<node>
  <interface name="org.meridian.Records.Following">
    <method name="Follow"/>
  </interface>
  <interface name="org.meridian.Records.Contacts">
    <method name="People">
      <arg name="people" type="a(sa(sss))" direction="out"/>
    </method>
    <method name="Save">
      <arg name="entry" type="s" direction="in"/>
      <arg name="book" type="s" direction="in"/>
      <arg name="vcard" type="s" direction="in"/>
      <arg name="saved" type="s" direction="out"/>
    </method>
    <method name="Remove">
      <arg name="entry" type="s" direction="in"/>
    </method>
    <method name="Join">
      <arg name="entries" type="as" direction="in"/>
      <arg name="person" type="s" direction="out"/>
    </method>
    <method name="Part">
      <arg name="entry" type="s" direction="in"/>
    </method>
    <method name="Suggested">
      <arg name="groups" type="aas" direction="out"/>
    </method>
    <method name="Named">
      <arg name="number" type="s" direction="in"/>
      <arg name="found" type="b" direction="out"/>
      <arg name="person" type="s" direction="out"/>
      <arg name="name" type="s" direction="out"/>
    </method>
    <method name="Books">
      <arg name="books" type="a(sssb)" direction="out"/>
    </method>
    <method name="Show">
      <arg name="book" type="s" direction="in"/>
      <arg name="shown" type="b" direction="in"/>
    </method>
    <signal name="Changed"/>
  </interface>
  <interface name="org.meridian.Records.Calls">
    <method name="Add">
      <arg name="number" type="s" direction="in"/>
      <arg name="way" type="u" direction="in"/>
      <arg name="at" type="x" direction="in"/>
      <arg name="talked" type="x" direction="in"/>
      <arg name="id" type="x" direction="out"/>
    </method>
    <method name="Recent">
      <arg name="most" type="u" direction="in"/>
      <arg name="calls" type="a(xsxxu)" direction="out"/>
    </method>
    <method name="Remove">
      <arg name="ids" type="ax" direction="in"/>
    </method>
    <method name="Clear"/>
    <signal name="Changed"/>
  </interface>
  <interface name="org.meridian.Records.Messages">
    <method name="Add">
      <arg name="number" type="s" direction="in"/>
      <arg name="body" type="s" direction="in"/>
      <arg name="at" type="x" direction="in"/>
      <arg name="state" type="u" direction="in"/>
      <arg name="id" type="x" direction="out"/>
      <arg name="added" type="b" direction="out"/>
    </method>
    <method name="SetState">
      <arg name="id" type="x" direction="in"/>
      <arg name="state" type="u" direction="in"/>
    </method>
    <method name="MarkRead">
      <arg name="number" type="s" direction="in"/>
    </method>
    <method name="Conversations">
      <arg name="conversations" type="a(xssxubu)" direction="out"/>
    </method>
    <method name="Texts">
      <arg name="number" type="s" direction="in"/>
      <arg name="texts" type="a(xssxub)" direction="out"/>
    </method>
    <method name="Remove">
      <arg name="ids" type="ax" direction="in"/>
    </method>
    <signal name="Changed">
      <arg name="number" type="s"/>
    </signal>
  </interface>
  <interface name="org.meridian.Records.Calendars">
    <method name="Calendars">
      <arg name="calendars" type="a(ssssb)" direction="out"/>
    </method>
    <method name="Occurrences">
      <arg name="from" type="x" direction="in"/>
      <arg name="to" type="x" direction="in"/>
      <arg name="occurrences" type="a(sssxxbs)" direction="out"/>
    </method>
    <method name="Event">
      <arg name="event" type="s" direction="in"/>
      <arg name="calendar" type="s" direction="out"/>
      <arg name="ics" type="s" direction="out"/>
    </method>
    <method name="Save">
      <arg name="event" type="s" direction="in"/>
      <arg name="calendar" type="s" direction="in"/>
      <arg name="ics" type="s" direction="in"/>
      <arg name="saved" type="s" direction="out"/>
    </method>
    <method name="Remove">
      <arg name="event" type="s" direction="in"/>
    </method>
    <method name="Show">
      <arg name="calendar" type="s" direction="in"/>
      <arg name="shown" type="b" direction="in"/>
    </method>
    <signal name="Changed"/>
  </interface>
  <interface name="org.meridian.Records.Accounts">
    <method name="Accounts">
      <arg name="accounts" type="a(sssssxssss)" direction="out"/>
    </method>
    <method name="Add">
      <arg name="name" type="s" direction="in"/>
      <arg name="url" type="s" direction="in"/>
      <arg name="user" type="s" direction="in"/>
      <arg name="password" type="s" direction="in"/>
      <arg name="id" type="s" direction="out"/>
    </method>
    <method name="AddMail">
      <arg name="name" type="s" direction="in"/>
      <arg name="address" type="s" direction="in"/>
      <arg name="sender" type="s" direction="in"/>
      <arg name="user" type="s" direction="in"/>
      <arg name="password" type="s" direction="in"/>
      <arg name="imap" type="s" direction="in"/>
      <arg name="smtp" type="s" direction="in"/>
      <arg name="id" type="s" direction="out"/>
    </method>
    <method name="Remove">
      <arg name="id" type="s" direction="in"/>
    </method>
    <method name="Sync">
      <arg name="id" type="s" direction="in"/>
    </method>
    <signal name="Changed"/>
  </interface>
  <interface name="org.meridian.Records.Mail">
    <method name="Mailboxes">
      <arg name="mailboxes" type="a(ssssuu)" direction="out"/>
    </method>
    <method name="Mail">
      <arg name="mailbox" type="s" direction="in"/>
      <arg name="before" type="x" direction="in"/>
      <arg name="most" type="u" direction="in"/>
      <arg name="mail" type="a(xssssxbbbs)" direction="out"/>
    </method>
    <method name="Search">
      <arg name="words" type="s" direction="in"/>
      <arg name="most" type="u" direction="in"/>
      <arg name="mail" type="a(xssssxbbbs)" direction="out"/>
    </method>
    <method name="Letter">
      <arg name="id" type="x" direction="in"/>
      <arg name="letter" type="(xssasasssxsa(sst)ss)" direction="out"/>
    </method>
    <method name="Attachment">
      <arg name="id" type="x" direction="in"/>
      <arg name="index" type="u" direction="in"/>
      <arg name="path" type="s" direction="out"/>
    </method>
    <method name="OpenAttachment">
      <arg name="id" type="x" direction="in"/>
      <arg name="index" type="u" direction="in"/>
      <arg name="file" type="h" direction="out"/>
    </method>
    <method name="Mark">
      <arg name="ids" type="ax" direction="in"/>
      <arg name="flag" type="s" direction="in"/>
      <arg name="on" type="b" direction="in"/>
    </method>
    <method name="Move">
      <arg name="ids" type="ax" direction="in"/>
      <arg name="role" type="s" direction="in"/>
    </method>
    <method name="Send">
      <arg name="outgoing" type="(sasasasssxas)" direction="in"/>
    </method>
    <signal name="Changed"/>
  </interface>
</node>"#;

/// The D-Bus errors adding an account answers with, by why it was not
/// added.
pub mod refused {
    /// The server did not take the user name and password.
    pub const PASSWORD: &str = "org.meridian.Records.Error.Password";
    /// The server could not be reached, or did not answer as one.
    pub const UNREACHABLE: &str = "org.meridian.Records.Error.Unreachable";
    /// The server has no address books or calendars, or no mail servers
    /// were found for the address.
    pub const NOTHING_FOUND: &str = "org.meridian.Records.Error.NothingFound";
    /// The password could not be kept in the keyring.
    pub const KEYRING: &str = "org.meridian.Records.Error.Keyring";
}

/// Why an account was not added.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    Password,
    Unreachable,
    NothingFound,
    Keyring,
}

/// Why the records could not be asked.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("the records service did not answer: {0}")]
    Bus(#[from] glib::Error),
    #[error("the records service answered {method} with {got}")]
    Reply { method: &'static str, got: String },
}

impl Error {
    /// Why an account was not added, as the service told it.
    pub fn refusal(&self) -> Option<Refusal> {
        let Self::Bus(error) = self else {
            return None;
        };
        match gio::DBusError::remote_error(error)?.as_str() {
            refused::PASSWORD => Some(Refusal::Password),
            refused::UNREACHABLE => Some(Refusal::Unreachable),
            refused::NOTHING_FOUND => Some(Refusal::NothingFound),
            refused::KEYRING => Some(Refusal::Keyring),
            _ => None,
        }
    }
}

/// One address book's card for someone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub id: String,
    /// The address book it is kept in.
    pub book: String,
    pub card: Card,
}

/// Someone, from one or more entries the user joined.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Person {
    pub id: String,
    pub entries: Vec<Entry>,
}

impl Person {
    /// What they are shown as: the first entry's name that has one.
    pub fn shown_name(&self) -> &str {
        self.entries
            .iter()
            .map(|entry| entry.card.shown_name())
            .find(|name| !name.trim().is_empty())
            .unwrap_or("")
    }

    /// Every number of theirs, each once.
    pub fn phones(&self) -> Vec<&vcard::Phone> {
        let mut phones: Vec<&vcard::Phone> = Vec::new();
        for phone in self.entries.iter().flat_map(|entry| &entry.card.phones) {
            if !phones
                .iter()
                .any(|kept| same_number(&kept.number, &phone.number))
            {
                phones.push(phone);
            }
        }
        phones
    }

    /// Whether `number` is one of theirs.
    pub fn has_number(&self, number: &str) -> bool {
        self.entries
            .iter()
            .flat_map(|entry| &entry.card.phones)
            .any(|phone| same_number(&phone.number, number))
    }
}

/// The person of `people` that `number` belongs to: one with every digit
/// alike before one with the last nine alike.
pub fn owner<'a>(people: &'a [Person], number: &str) -> Option<&'a Person> {
    let digits = number::digits(number);
    let whole = |person: &&Person| {
        person
            .entries
            .iter()
            .flat_map(|entry| &entry.card.phones)
            .any(|phone| !digits.is_empty() && number::digits(&phone.number) == digits)
    };
    people
        .iter()
        .find(whole)
        .or_else(|| people.iter().find(|person| person.has_number(number)))
}

/// Who a number belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Named {
    pub person: String,
    pub name: String,
}

/// How a call went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    Outgoing,
    Incoming,
    /// Rang here and was never answered.
    Missed,
}

impl Way {
    pub fn wire(self) -> u32 {
        match self {
            Way::Outgoing => 0,
            Way::Incoming => 1,
            Way::Missed => 2,
        }
    }

    pub fn of(wire: u32) -> Self {
        match wire {
            1 => Way::Incoming,
            2 => Way::Missed,
            _ => Way::Outgoing,
        }
    }
}

/// A call made or taken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    pub id: i64,
    pub number: String,
    /// Seconds since the epoch it began at.
    pub at: i64,
    /// Seconds it was talked for.
    pub talked: i64,
    pub way: Way,
}

/// Where a message is on its way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Received,
    Sending,
    Sent,
    Failed,
}

impl State {
    pub fn wire(self) -> u32 {
        match self {
            State::Received => 0,
            State::Sending => 1,
            State::Sent => 2,
            State::Failed => 3,
        }
    }

    pub fn of(wire: u32) -> Self {
        match wire {
            1 => State::Sending,
            2 => State::Sent,
            3 => State::Failed,
            _ => State::Received,
        }
    }
}

/// A message, to or from `number`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Text {
    pub id: i64,
    pub number: String,
    pub body: String,
    /// Seconds since the epoch.
    pub at: i64,
    pub state: State,
    pub read: bool,
}

/// The messages to and from one number: the newest, and how many are
/// unread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conversation {
    pub newest: Text,
    pub unread: u32,
}

/// An address book.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Book {
    pub id: String,
    /// The account it is synced with, none for one kept on this device.
    pub account: Option<String>,
    pub name: String,
    /// Whether its people are among everyone's.
    pub shown: bool,
}

/// A calendar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Calendar {
    pub id: String,
    /// The account it is synced with, none for one kept on this device.
    pub account: Option<String>,
    pub name: String,
    /// As the server gives it, `#rrggbb` or `#rrggbbaa`, or empty.
    pub color: String,
    /// Whether its events are shown.
    pub shown: bool,
}

/// One time an event is on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Occurrence {
    pub event: String,
    pub calendar: String,
    pub summary: String,
    /// Seconds since the epoch: the start, and the end, after it.
    pub start: i64,
    pub end: i64,
    pub all_day: bool,
    /// Its calendar's color.
    pub color: String,
}

/// An online account that address books, calendars or mail are synced
/// with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub id: String,
    pub name: String,
    /// The server of its address books and calendars, empty for none.
    pub url: String,
    pub user: String,
    /// What went wrong in its last sync, empty for nothing.
    pub problem: String,
    /// When it was last synced, seconds since the epoch, 0 for never.
    pub synced: i64,
    /// Its mail address, and the name mail sent from it goes out under;
    /// empty for an account without mail.
    pub address: String,
    pub sender: String,
    /// Its mail servers, as `imaps://host:993` and `smtp://host:587`.
    pub imap: String,
    pub smtp: String,
}

/// What a client is told changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Changed {
    /// The contacts, or the address books.
    Contacts,
    Calls,
    /// The messages to and from this number.
    Messages(String),
    /// The events, or the calendars.
    Calendars,
    /// The accounts, or how their syncing goes.
    Accounts,
    /// The mail, or the mailboxes.
    Mail,
}

/// A person as the bus carries them: their id and each entry's id,
/// address book and vCard.
pub type WirePerson = (String, Vec<(String, String, String)>);
/// A call as the bus carries it: id, number, start, seconds talked, way.
pub type WireCall = (i64, String, i64, i64, u32);
/// A message as the bus carries it: id, number, body, time, state, read.
pub type WireText = (i64, String, String, i64, u32, bool);
/// A conversation as the bus carries it: its newest message, then how
/// many are unread.
pub type WireConversation = (i64, String, String, i64, u32, bool, u32);
/// An address book as the bus carries it: id, account (empty for none),
/// name, shown.
pub type WireBook = (String, String, String, bool);
/// A calendar as the bus carries it: id, account (empty for none), name,
/// color, shown.
pub type WireCalendar = (String, String, String, String, bool);
/// An occurrence as the bus carries it: event, calendar, summary, start,
/// end, all day, color.
pub type WireOccurrence = (String, String, String, i64, i64, bool, String);
/// An account as the bus carries it: id, name, server, user, problem, when
/// last synced, address, sender, IMAP and SMTP servers.
pub type WireAccount = (
    String,
    String,
    String,
    String,
    String,
    i64,
    String,
    String,
    String,
    String,
);

fn account_of(account: String) -> Option<String> {
    (!account.is_empty()).then_some(account)
}

fn text((id, number, body, at, state, read): WireText) -> Text {
    Text {
        id,
        number,
        body,
        at,
        state: State::of(state),
        read,
    }
}

/// The records service, as a client asks it.
#[derive(Debug, Clone)]
pub struct Records {
    connection: gio::DBusConnection,
}

/// Changes told while it is kept.
pub struct Following(
    #[expect(dead_code, reason = "unsubscribes as it drops")] gio::SignalSubscription,
);

impl Records {
    /// The records on the session bus.
    ///
    /// # Errors
    /// When there is no session bus.
    pub async fn session() -> Result<Self, Error> {
        Ok(Self::on(&gio::bus_get_future(gio::BusType::Session).await?))
    }

    /// The records on `connection`.
    pub fn on(connection: &gio::DBusConnection) -> Self {
        Self {
            connection: connection.clone(),
        }
    }

    async fn call(
        &self,
        interface: &str,
        method: &'static str,
        parameters: Option<Variant>,
    ) -> Result<Variant, Error> {
        // What the service asks a mail or calendar server first can take
        // longer than the bus's own 25 s, finding an address's servers most.
        let reaches_server = (interface == ACCOUNTS && method.starts_with("Add"))
            || (interface == MAIL && matches!(method, "Letter" | "Send"));
        let timeout = if reaches_server { SERVER_WAIT_MS } else { -1 };
        Ok(self
            .connection
            .call_future(
                Some(NAME),
                PATH,
                interface,
                method,
                parameters.as_ref(),
                None,
                gio::DBusCallFlags::NONE,
                timeout,
            )
            .await?)
    }

    async fn ask<T: glib::variant::FromVariant>(
        &self,
        interface: &str,
        method: &'static str,
        parameters: Option<Variant>,
    ) -> Result<T, Error> {
        let reply = self.call(interface, method, parameters).await?;
        reply.get::<T>().ok_or_else(|| Error::Reply {
            method,
            got: reply.type_().to_string(),
        })
    }

    /// Everyone in every address book, by the name they are shown by.
    ///
    /// # Errors
    /// When the service cannot be asked.
    pub async fn people(&self) -> Result<Vec<Person>, Error> {
        let (people,): (Vec<WirePerson>,) = self.ask(CONTACTS, "People", None).await?;
        Ok(people
            .into_iter()
            .map(|(id, entries)| Person {
                id,
                entries: entries
                    .into_iter()
                    .filter_map(|(id, book, written)| {
                        Some(Entry {
                            id,
                            book,
                            card: Card::parse(&written).ok()?,
                        })
                    })
                    .collect(),
            })
            .filter(|person| !person.entries.is_empty())
            .collect())
    }

    /// Keeps `card` as the entry `entry`, in the address book it is in, or
    /// as a new one in the local address book for none, giving back its id.
    ///
    /// # Errors
    /// When the service cannot be asked or refuses the card.
    pub async fn save(&self, entry: Option<&str>, card: &Card) -> Result<String, Error> {
        let parameters = (entry.unwrap_or(""), "", card.written()).to_variant();
        let (saved,): (String,) = self.ask(CONTACTS, "Save", Some(parameters)).await?;
        Ok(saved)
    }

    /// # Errors
    /// When the service cannot be asked.
    pub async fn remove(&self, entry: &str) -> Result<(), Error> {
        self.call(CONTACTS, "Remove", Some((entry,).to_variant()))
            .await
            .map(drop)
    }

    /// Makes one person of `entries`, giving back who.
    ///
    /// # Errors
    /// When the service cannot be asked.
    pub async fn join(&self, entries: &[String]) -> Result<String, Error> {
        let (person,): (String,) = self
            .ask(CONTACTS, "Join", Some((entries.to_vec(),).to_variant()))
            .await?;
        Ok(person)
    }

    /// Makes `entry` a person of its own again.
    ///
    /// # Errors
    /// When the service cannot be asked.
    pub async fn part(&self, entry: &str) -> Result<(), Error> {
        self.call(CONTACTS, "Part", Some((entry,).to_variant()))
            .await
            .map(drop)
    }

    /// Entries of different people that share a number or an address, each
    /// group a join to offer.
    ///
    /// # Errors
    /// When the service cannot be asked.
    pub async fn suggested(&self) -> Result<Vec<Vec<String>>, Error> {
        let (groups,): (Vec<Vec<String>>,) = self.ask(CONTACTS, "Suggested", None).await?;
        Ok(groups)
    }

    /// Who `number` belongs to, if anyone.
    ///
    /// # Errors
    /// When the service cannot be asked.
    pub async fn named(&self, number: &str) -> Result<Option<Named>, Error> {
        let (found, person, name): (bool, String, String) = self
            .ask(CONTACTS, "Named", Some((number,).to_variant()))
            .await?;
        Ok(found.then_some(Named { person, name }))
    }

    /// Every address book, this device's first.
    ///
    /// # Errors
    /// When the service cannot be asked.
    pub async fn books(&self) -> Result<Vec<Book>, Error> {
        let (books,): (Vec<WireBook>,) = self.ask(CONTACTS, "Books", None).await?;
        Ok(books
            .into_iter()
            .map(|(id, account, name, shown)| Book {
                id,
                account: account_of(account),
                name,
                shown,
            })
            .collect())
    }

    /// Keeps `card` as the entry `entry` in `book`, or as a new one there
    /// for none, giving back its id.
    ///
    /// # Errors
    /// When the service cannot be asked or refuses the card.
    pub async fn save_in(
        &self,
        entry: Option<&str>,
        book: &str,
        card: &Card,
    ) -> Result<String, Error> {
        let parameters = (entry.unwrap_or(""), book, card.written()).to_variant();
        let (saved,): (String,) = self.ask(CONTACTS, "Save", Some(parameters)).await?;
        Ok(saved)
    }

    /// Shows or hides the people of `book` among everyone's.
    ///
    /// # Errors
    /// When the service cannot be asked.
    pub async fn show_book(&self, book: &str, shown: bool) -> Result<(), Error> {
        self.call(CONTACTS, "Show", Some((book, shown).to_variant()))
            .await
            .map(drop)
    }

    /// Every calendar, this device's first.
    ///
    /// # Errors
    /// When the service cannot be asked.
    pub async fn calendars(&self) -> Result<Vec<Calendar>, Error> {
        let (calendars,): (Vec<WireCalendar>,) = self.ask(CALENDARS, "Calendars", None).await?;
        Ok(calendars
            .into_iter()
            .map(|(id, account, name, color, shown)| Calendar {
                id,
                account: account_of(account),
                name,
                color,
                shown,
            })
            .collect())
    }

    /// The times events of the calendars shown are on from `from` up to
    /// `to`, seconds since the epoch: all-day ones first, then by when they
    /// start.
    ///
    /// # Errors
    /// When the service cannot be asked.
    pub async fn occurrences(&self, from: i64, to: i64) -> Result<Vec<Occurrence>, Error> {
        let (found,): (Vec<WireOccurrence>,) = self
            .ask(CALENDARS, "Occurrences", Some((from, to).to_variant()))
            .await?;
        Ok(found
            .into_iter()
            .map(
                |(event, calendar, summary, start, end, all_day, color)| Occurrence {
                    event,
                    calendar,
                    summary,
                    start,
                    end,
                    all_day,
                    color,
                },
            )
            .collect())
    }

    /// The calendar `event` is in, and its iCalendar text.
    ///
    /// # Errors
    /// When the service cannot be asked or has no such event.
    pub async fn event(&self, event: &str) -> Result<(String, String), Error> {
        self.ask(CALENDARS, "Event", Some((event,).to_variant()))
            .await
    }

    /// Keeps `ics` as the event `event` in `calendar`, or as a new one there
    /// for none, giving back its id.
    ///
    /// # Errors
    /// When the service cannot be asked or refuses the event.
    pub async fn save_event(
        &self,
        event: Option<&str>,
        calendar: &str,
        ics: &str,
    ) -> Result<String, Error> {
        let parameters = (event.unwrap_or(""), calendar, ics).to_variant();
        let (saved,): (String,) = self.ask(CALENDARS, "Save", Some(parameters)).await?;
        Ok(saved)
    }

    /// # Errors
    /// When the service cannot be asked.
    pub async fn remove_event(&self, event: &str) -> Result<(), Error> {
        self.call(CALENDARS, "Remove", Some((event,).to_variant()))
            .await
            .map(drop)
    }

    /// Shows or hides the events of `calendar`.
    ///
    /// # Errors
    /// When the service cannot be asked.
    pub async fn show_calendar(&self, calendar: &str, shown: bool) -> Result<(), Error> {
        self.call(CALENDARS, "Show", Some((calendar, shown).to_variant()))
            .await
            .map(drop)
    }

    /// # Errors
    /// When the service cannot be asked.
    pub async fn accounts(&self) -> Result<Vec<Account>, Error> {
        let (accounts,): (Vec<WireAccount>,) = self.ask(ACCOUNTS, "Accounts", None).await?;
        Ok(accounts
            .into_iter()
            .map(
                |(id, name, url, user, problem, synced, address, sender, imap, smtp)| Account {
                    id,
                    name,
                    url,
                    user,
                    problem,
                    synced,
                    address,
                    sender,
                    imap,
                    smtp,
                },
            )
            .collect())
    }

    /// Adds the account of `user` on the server at `url`, once its address
    /// books or calendars are found there with `password`, giving back its
    /// id; the password is kept in the keyring.
    ///
    /// # Errors
    /// When the service cannot be asked, the server cannot be reached,
    /// does not take the password or offers neither.
    pub async fn add_account(
        &self,
        name: &str,
        url: &str,
        user: &str,
        password: &str,
    ) -> Result<String, Error> {
        let parameters = (name, url, user, password).to_variant();
        let (id,): (String,) = self.ask(ACCOUNTS, "Add", Some(parameters)).await?;
        Ok(id)
    }

    /// Adds the mail account of `address`, mail sent from it going out
    /// under `sender`, once `user` and `password` log in to its servers;
    /// gives back its id. Servers left empty are looked for from the
    /// address's domain.
    ///
    /// # Errors
    /// When the service cannot be asked, no servers are found, or they
    /// cannot be reached or do not take the password.
    #[expect(clippy::too_many_arguments, reason = "what an account is made of")]
    pub async fn add_mail_account(
        &self,
        name: &str,
        address: &str,
        sender: &str,
        user: &str,
        password: &str,
        imap: &str,
        smtp: &str,
    ) -> Result<String, Error> {
        let parameters = (name, address, sender, user, password, imap, smtp).to_variant();
        let (id,): (String,) = self.ask(ACCOUNTS, "AddMail", Some(parameters)).await?;
        Ok(id)
    }

    /// Takes out the account `id`, with everything synced from it and its
    /// password.
    ///
    /// # Errors
    /// When the service cannot be asked.
    pub async fn remove_account(&self, id: &str) -> Result<(), Error> {
        self.call(ACCOUNTS, "Remove", Some((id,).to_variant()))
            .await
            .map(drop)
    }

    /// Syncs the account `id` now, or every account for none.
    ///
    /// # Errors
    /// When the service cannot be asked.
    pub async fn sync(&self, id: Option<&str>) -> Result<(), Error> {
        self.call(ACCOUNTS, "Sync", Some((id.unwrap_or(""),).to_variant()))
            .await
            .map(drop)
    }

    /// Keeps a call, giving back its id.
    ///
    /// # Errors
    /// When the service cannot be asked.
    pub async fn add_call(
        &self,
        number: &str,
        way: Way,
        at: i64,
        talked: i64,
    ) -> Result<i64, Error> {
        let (id,): (i64,) = self
            .ask(
                CALLS,
                "Add",
                Some((number, way.wire(), at, talked).to_variant()),
            )
            .await?;
        Ok(id)
    }

    /// The calls kept, the newest first, up to `most`.
    ///
    /// # Errors
    /// When the service cannot be asked.
    pub async fn recent_calls(&self, most: u32) -> Result<Vec<Call>, Error> {
        let (calls,): (Vec<WireCall>,) = self
            .ask(CALLS, "Recent", Some((most,).to_variant()))
            .await?;
        Ok(calls
            .into_iter()
            .map(|(id, number, at, talked, way)| Call {
                id,
                number,
                at,
                talked,
                way: Way::of(way),
            })
            .collect())
    }

    /// # Errors
    /// When the service cannot be asked.
    pub async fn remove_calls(&self, ids: &[i64]) -> Result<(), Error> {
        self.call(CALLS, "Remove", Some((ids.to_vec(),).to_variant()))
            .await
            .map(drop)
    }

    /// # Errors
    /// When the service cannot be asked.
    pub async fn clear_calls(&self) -> Result<(), Error> {
        self.call(CALLS, "Clear", None).await.map(drop)
    }

    /// Keeps a message, giving back its id and whether it was kept just
    /// now: one received that is kept already, as a modem gives one again,
    /// gives back the one kept.
    ///
    /// # Errors
    /// When the service cannot be asked.
    pub async fn add_text(
        &self,
        number: &str,
        body: &str,
        at: i64,
        state: State,
    ) -> Result<(i64, bool), Error> {
        self.ask(
            MESSAGES,
            "Add",
            Some((number, body, at, state.wire()).to_variant()),
        )
        .await
    }

    /// # Errors
    /// When the service cannot be asked.
    pub async fn set_text_state(&self, id: i64, state: State) -> Result<(), Error> {
        self.call(MESSAGES, "SetState", Some((id, state.wire()).to_variant()))
            .await
            .map(drop)
    }

    /// Marks every message from `number` read.
    ///
    /// # Errors
    /// When the service cannot be asked.
    pub async fn mark_read(&self, number: &str) -> Result<(), Error> {
        self.call(MESSAGES, "MarkRead", Some((number,).to_variant()))
            .await
            .map(drop)
    }

    /// Each number's conversation, the newest first.
    ///
    /// # Errors
    /// When the service cannot be asked.
    pub async fn conversations(&self) -> Result<Vec<Conversation>, Error> {
        let (conversations,): (Vec<WireConversation>,) =
            self.ask(MESSAGES, "Conversations", None).await?;
        Ok(conversations
            .into_iter()
            .map(|(id, number, body, at, state, read, unread)| Conversation {
                newest: text((id, number, body, at, state, read)),
                unread,
            })
            .collect())
    }

    /// The messages to and from `number`, oldest first.
    ///
    /// # Errors
    /// When the service cannot be asked.
    pub async fn texts(&self, number: &str) -> Result<Vec<Text>, Error> {
        let (texts,): (Vec<WireText>,) = self
            .ask(MESSAGES, "Texts", Some((number,).to_variant()))
            .await?;
        Ok(texts.into_iter().map(text).collect())
    }

    /// # Errors
    /// When the service cannot be asked.
    pub async fn remove_texts(&self, ids: &[i64]) -> Result<(), Error> {
        self.call(MESSAGES, "Remove", Some((ids.to_vec(),).to_variant()))
            .await
            .map(drop)
    }

    /// Tells `changed` what changed in the records, for as long as the
    /// `Following` is kept.
    pub fn follow(&self, changed: impl Fn(Changed) + 'static) -> Following {
        let subscription = self.connection.subscribe_to_signal(
            Some(NAME),
            None,
            Some("Changed"),
            Some(PATH),
            None,
            gio::DBusSignalFlags::NONE,
            move |signal| {
                let told = match signal.interface_name {
                    CONTACTS => Changed::Contacts,
                    CALLS => Changed::Calls,
                    MESSAGES => match signal.parameters.get::<(String,)>() {
                        Some((number,)) => Changed::Messages(number),
                        None => return,
                    },
                    CALENDARS => Changed::Calendars,
                    ACCOUNTS => Changed::Accounts,
                    MAIL => Changed::Mail,
                    _ => return,
                };
                changed(told);
            },
        );
        let connection = self.connection.clone();
        glib::spawn_future_local(async move {
            if let Err(error) = connection
                .call_future(
                    Some(NAME),
                    PATH,
                    FOLLOWING,
                    "Follow",
                    None,
                    None,
                    gio::DBusCallFlags::NONE,
                    -1,
                )
                .await
            {
                tracing::warn!("cannot follow the records: {error}");
            }
        });
        Following(subscription)
    }
}
