//! Syncing an account's mail: the changes made here sent first, then each
//! mailbox's new mail, flags and what was taken out read from the server,
//! and the text of recent mail kept here. Also what reads a message kept
//! here, and what writes one to send.

use imap_proto::BodyStructure;
use mail_parser::{MessageParser, MimeHeaders};
use meridian_config::groups::Records;
use meridian_records::{Outgoing, WireLetter};

use crate::{
    imap::{self, Fetched, Imap, set_of},
    net::Server,
    store::{Header, MailAccount, Refused, Store},
};

const HEADERS_AT_ONCE: usize = 200;
const TEXTS_AT_ONCE: usize = 10;
const HEADER_ITEMS: &str = "(UID FLAGS INTERNALDATE RFC822.SIZE BODYSTRUCTURE \
     BODY.PEEK[HEADER.FIELDS (DATE FROM TO CC SUBJECT MESSAGE-ID)])";
const SNIPPET: usize = 200;

/// What a sync of mail changed.
#[derive(Debug, Default)]
pub struct Synced {
    pub changed: bool,
    /// Mail come into the inbox since the last sync, unseen.
    pub arrived: Vec<i64>,
}

/// Why mail could not be synced, read or sent.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Imap(#[from] imap::Error),
    #[error("{0}")]
    Smtp(#[from] crate::smtp::Error),
    #[error("the mail server {0} cannot be read")]
    BadServer(String),
    #[error("the records could not be read or written: {0}")]
    Store(String),
    #[error("{0}")]
    Unreadable(String),
}

impl From<Refused> for Error {
    fn from(refused: Refused) -> Self {
        Self::Store(match refused {
            Refused::Asked(why) => why,
            Refused::Database(error) => error.to_string(),
        })
    }
}

pub fn imap_server(account: &MailAccount) -> Result<Server, Error> {
    Server::parse(&account.imap, "imap").ok_or_else(|| Error::BadServer(account.imap.clone()))
}

pub fn smtp_server(account: &MailAccount) -> Result<Server, Error> {
    Server::parse(&account.smtp, "smtp").ok_or_else(|| Error::BadServer(account.smtp.clone()))
}

/// Syncs the mail of `account`, logged in with `password`; only its inbox
/// when `inbox_only`.
pub async fn account(
    store: &Store,
    settings: &MailAccount,
    password: &str,
    account: &str,
    inbox_only: bool,
) -> Result<Synced, Error> {
    let mut imap = Imap::login(&imap_server(settings)?, &settings.user, password).await?;
    let mut synced = Synced {
        changed: send_changes(&mut imap, store, account).await?,
        ..Synced::default()
    };
    let listed: Vec<(String, String)> = imap
        .list()
        .await?
        .into_iter()
        .filter(|folder| folder.selectable)
        .map(|folder| (folder.name, folder.role.unwrap_or("").to_owned()))
        .collect();
    for (id, name, validity, modseq) in store.keep_mailboxes(account, &listed)? {
        let inbox = name.eq_ignore_ascii_case("INBOX");
        if inbox_only && !inbox {
            continue;
        }
        let read = mailbox(&mut imap, store, &id, &name, validity, modseq).await?;
        synced.changed |= read.changed || validity.is_none();
        // The first sync of a mailbox brings all of it, none of it new.
        if inbox && validity.is_some() {
            synced.arrived.extend(read.arrived);
        }
    }
    imap.logout().await;
    Ok(synced)
}

async fn send_changes(imap: &mut Imap, store: &Store, account: &str) -> Result<bool, Error> {
    let changes = store.mail_changes(account)?;
    let mut selected: Option<String> = None;
    for change in &changes {
        if selected.as_deref() != Some(&change.mailbox) {
            imap.select(&change.name).await?;
            selected = Some(change.mailbox.clone());
        }
        let uid = change.uid.to_string();
        tracing::debug!("{} of {uid} in {} sent", change.change, change.name);
        let made = match change.change.as_str() {
            "seen" => imap.store(&uid, "+FLAGS.SILENT (\\Seen)").await,
            "unseen" => imap.store(&uid, "-FLAGS.SILENT (\\Seen)").await,
            "flagged" => imap.store(&uid, "+FLAGS.SILENT (\\Flagged)").await,
            "unflagged" => imap.store(&uid, "-FLAGS.SILENT (\\Flagged)").await,
            "answered" => imap.store(&uid, "+FLAGS.SILENT (\\Answered)").await,
            "unanswered" => imap.store(&uid, "-FLAGS.SILENT (\\Answered)").await,
            "expunge" => imap.expunge(&uid).await,
            other => match other.strip_prefix("move:") {
                Some(to) => imap.move_to(&uid, to).await,
                None => Ok(()),
            },
        };
        match made {
            Ok(()) => {}
            // A message gone from the server meanwhile: nothing is left to
            // change.
            Err(imap::Error::No(why)) => {
                tracing::info!("{} of {} was not made: {why}", change.change, change.uid);
            }
            Err(error) => return Err(error.into()),
        }
        store.mail_change_sent(change)?;
    }
    Ok(!changes.is_empty())
}

#[derive(Default)]
struct Read {
    changed: bool,
    arrived: Vec<i64>,
}

async fn mailbox(
    imap: &mut Imap,
    store: &Store,
    id: &str,
    name: &str,
    validity: Option<u32>,
    modseq: Option<u64>,
) -> Result<Read, Error> {
    let selected = imap.select(name).await?;
    let same = validity.is_some() && validity == selected.validity;
    store.set_mailbox_state(id, selected.validity, modseq.filter(|_| same))?;
    let mut read = Read::default();
    let kept = store.uids(id)?;
    let on_server = if selected.exists == 0 {
        Vec::new()
    } else {
        imap.search("ALL").await?
    };
    let gone: Vec<u32> = kept
        .iter()
        .filter(|uid| on_server.binary_search(uid).is_err())
        .copied()
        .collect();
    if !gone.is_empty() {
        store.drop_uids(id, &gone)?;
        read.changed = true;
    }
    let new: Vec<u32> = on_server
        .iter()
        .filter(|uid| kept.binary_search(uid).is_err())
        .copied()
        .collect();
    for chunk in new.chunks(HEADERS_AT_ONCE) {
        for fetched in imap.fetch(&set_of(chunk), HEADER_ITEMS).await? {
            let header = header_of(&fetched);
            let mail = store.keep_header(id, &header)?;
            if !header.seen {
                read.arrived.push(mail);
            }
            read.changed = true;
        }
    }
    if let Some(&last) = kept.last()
        && !on_server.is_empty()
    {
        let items = match modseq {
            Some(modseq) if same && imap.offers("CONDSTORE") => {
                format!("(UID FLAGS) (CHANGEDSINCE {modseq})")
            }
            _ => "(UID FLAGS)".to_owned(),
        };
        for fetched in imap.fetch(&format!("1:{last}"), &items).await? {
            let (seen, flagged, answered) = flags(&fetched.flags);
            read.changed |= store.set_flags(id, fetched.uid, seen, flagged, answered)?;
        }
    }
    store.set_mailbox_state(id, selected.validity, selected.modseq)?;
    let since = jiff::Timestamp::now().as_second() - i64::from(text_days()) * 86_400;
    let wanting = store.wanting_text(id, since)?;
    for chunk in wanting.chunks(TEXTS_AT_ONCE) {
        let uids: Vec<u32> = chunk.iter().map(|(_, uid)| *uid).collect();
        for fetched in imap.fetch(&set_of(&uids), "(UID BODY.PEEK[])").await? {
            let Some(&(mail, _)) = chunk.iter().find(|(_, uid)| *uid == fetched.uid) else {
                continue;
            };
            if let Some(raw) = &fetched.body {
                keep_text(store, mail, raw)?;
                read.changed = true;
            }
        }
    }
    Ok(read)
}

fn text_days() -> u32 {
    meridian_config::Store::desktop().get::<Records>().mail_days
}

/// Fetches the whole of the message `mail` from its server and keeps it.
pub async fn fetch_text(
    store: &Store,
    settings: &MailAccount,
    password: &str,
    mail: i64,
) -> Result<(), Error> {
    let (_, _, name, uid, _) = store.mail_place(mail)?;
    let mut imap = Imap::login(&imap_server(settings)?, &settings.user, password).await?;
    imap.select(&name).await?;
    let fetched = imap.fetch(&uid.to_string(), "(UID BODY.PEEK[])").await?;
    imap.logout().await;
    let raw = fetched
        .into_iter()
        .find(|fetched| fetched.uid == uid)
        .and_then(|fetched| fetched.body)
        .ok_or_else(|| Error::Unreadable(format!("the server has no message {uid} in {name}")))?;
    keep_text(store, mail, &raw)
}

fn keep_text(store: &Store, mail: i64, raw: &[u8]) -> Result<(), Error> {
    let message = MessageParser::default().parse(raw);
    let text = message.as_ref().map(text_of).unwrap_or_default();
    let attached = message
        .as_ref()
        .is_some_and(|message| message.attachment_count() > 0);
    store.keep_text(mail, raw, &snippet(&text), &text, attached)?;
    Ok(())
}

fn text_of(message: &mail_parser::Message<'_>) -> String {
    message
        .body_text(0)
        .map(|text| text.replace("\r\n", "\n"))
        .unwrap_or_default()
}

fn snippet(text: &str) -> String {
    let mut snippet = String::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('>') {
            continue;
        }
        if !snippet.is_empty() {
            snippet.push(' ');
        }
        snippet.push_str(line);
        if snippet.chars().count() >= SNIPPET {
            break;
        }
    }
    snippet.chars().take(SNIPPET).collect()
}

fn flags(flags: &[String]) -> (bool, bool, bool) {
    let has = |name: &str| flags.iter().any(|flag| flag.eq_ignore_ascii_case(name));
    (has("\\Seen"), has("\\Flagged"), has("\\Answered"))
}

fn header_of(fetched: &Fetched) -> Header {
    let (seen, flagged, answered) = flags(&fetched.flags);
    let mut header = Header {
        uid: fetched.uid,
        size: fetched.size,
        seen,
        flagged,
        answered,
        attached: fetched.structure.as_ref().is_some_and(attached),
        at: fetched
            .internal_date
            .as_deref()
            .and_then(internal_date)
            .unwrap_or(0),
        ..Header::default()
    };
    let Some(message) = fetched
        .body
        .as_deref()
        .and_then(|raw| MessageParser::default().parse(raw))
    else {
        return header;
    };
    message
        .subject()
        .unwrap_or("")
        .clone_into(&mut header.subject);
    if let Some(from) = message.from().and_then(|from| from.first()) {
        from.address().unwrap_or("").clone_into(&mut header.address);
        header.sender = from
            .name()
            .filter(|name| !name.trim().is_empty())
            .map_or_else(|| header.address.clone(), str::to_owned);
    }
    let mut people = Vec::new();
    for addresses in [message.from(), message.to(), message.cc()]
        .into_iter()
        .flatten()
    {
        for address in addresses.iter() {
            people.extend(address.name().map(str::to_owned));
            people.extend(address.address().map(str::to_owned));
        }
    }
    header.people = people.join(" ");
    message
        .message_id()
        .unwrap_or("")
        .clone_into(&mut header.message_id);
    if let Some(date) = message.date() {
        header.at = date.to_timestamp();
    }
    header
}

fn attached(structure: &BodyStructure<'_>) -> bool {
    match structure {
        BodyStructure::Multipart { bodies, .. } => bodies.iter().any(attached),
        BodyStructure::Message { .. } => true,
        BodyStructure::Basic { common, .. } | BodyStructure::Text { common, .. } => {
            let saved = common
                .disposition
                .as_ref()
                .is_some_and(|disposition| disposition.ty.eq_ignore_ascii_case("attachment"));
            let named_file = matches!(structure, BodyStructure::Basic { .. })
                && common.disposition.is_none()
                && common.ty.params.as_ref().is_some_and(|params| {
                    params
                        .iter()
                        .any(|(key, _)| key.eq_ignore_ascii_case("name"))
                });
            saved || named_file
        }
    }
}

/// A message's arrival as IMAP writes it, "17-Jul-1996 02:44:25 -0700", in
/// seconds since the epoch.
fn internal_date(text: &str) -> Option<i64> {
    let mut parts = text.trim().split([' ', '-', ':']);
    let day: i32 = parts.next()?.trim().parse().ok()?;
    let month = parts.next()?;
    let month = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ]
    .iter()
    .position(|name| month.eq_ignore_ascii_case(name))?;
    let month = i32::try_from(month).ok()? + 1;
    let year: i32 = parts.next()?.parse().ok()?;
    let hour: i32 = parts.next()?.parse().ok()?;
    let minute: i32 = parts.next()?.parse().ok()?;
    let second: i32 = parts.next()?.parse().ok()?;
    let rest = text.trim().rsplit(' ').next()?;
    let (sign, offset) = match rest.split_at_checked(1)? {
        ("+", offset) => (1, offset),
        ("-", offset) => (-1, offset),
        _ => return None,
    };
    let offset: i32 = offset.parse().ok()?;
    let seconds = sign * (offset / 100 * 3600 + offset % 100 * 60);
    let utc = jiff::civil::DateTime::new(
        i16::try_from(year).ok()?,
        i8::try_from(month).ok()?,
        i8::try_from(day).ok()?,
        i8::try_from(hour).ok()?,
        i8::try_from(minute).ok()?,
        i8::try_from(second).ok()?,
        0,
    )
    .ok()?
    .to_zoned_datetime(jiff::tz::TimeZone::UTC)
    .ok()?;
    Some(utc.timestamp().as_second() - i64::from(seconds))
}

/// The message `mail` kept here, read whole.
pub fn letter(store: &Store, mail: i64, mailbox: &str) -> Result<WireLetter, Error> {
    let raw = std::fs::read(store.mail_file(mail))
        .map_err(|error| Error::Unreadable(format!("message {mail} is not kept: {error}")))?;
    let message = MessageParser::default()
        .parse(&raw)
        .ok_or_else(|| Error::Unreadable(format!("message {mail} is not mail")))?;
    let shown = |address: &mail_parser::Addr<'_>| match (address.name(), address.address()) {
        (Some(name), Some(address)) if !name.trim().is_empty() => format!("{name} <{address}>"),
        (_, Some(address)) => address.to_owned(),
        (Some(name), None) => name.to_owned(),
        (None, None) => String::new(),
    };
    let all = |addresses: Option<&mail_parser::Address<'_>>| -> Vec<String> {
        addresses
            .map(|addresses| addresses.iter().map(shown).collect())
            .unwrap_or_default()
    };
    let attachments = message
        .attachments()
        .map(|part| {
            let kind = part.content_type().map_or_else(
                || "application/octet-stream".to_owned(),
                |kind| match kind.subtype() {
                    Some(subtype) => format!("{}/{subtype}", kind.ctype()),
                    None => kind.ctype().to_owned(),
                },
            );
            (
                part.attachment_name().unwrap_or("").to_owned(),
                kind,
                part.contents().len() as u64,
            )
        })
        .collect();
    let references = message
        .references()
        .as_text_list()
        .map(|list| list.join(" "))
        .or_else(|| message.references().as_text().map(str::to_owned))
        .unwrap_or_default();
    Ok((
        mail,
        mailbox.to_owned(),
        all(message.from()).join(", "),
        all(message.to()),
        all(message.cc()),
        all(message.reply_to()).join(", "),
        message.subject().unwrap_or("").to_owned(),
        message
            .date()
            .map_or(0, mail_parser::DateTime::to_timestamp),
        text_of(&message),
        attachments,
        message.message_id().unwrap_or("").to_owned(),
        references,
    ))
}

/// Writes the attachment `index` of the message `mail` to a file of its own
/// under `folder`, giving back its path.
pub fn save_attachment(
    store: &Store,
    mail: i64,
    index: u32,
    folder: &std::path::Path,
) -> Result<std::path::PathBuf, Error> {
    let raw = std::fs::read(store.mail_file(mail))
        .map_err(|error| Error::Unreadable(format!("message {mail} is not kept: {error}")))?;
    let message = MessageParser::default()
        .parse(&raw)
        .ok_or_else(|| Error::Unreadable(format!("message {mail} is not mail")))?;
    let part = message
        .attachment(index)
        .ok_or_else(|| Error::Unreadable(format!("message {mail} has no attachment {index}")))?;
    let name: String = part
        .attachment_name()
        .unwrap_or("attachment")
        .chars()
        .map(|letter| {
            if "/\\\0".contains(letter) {
                '_'
            } else {
                letter
            }
        })
        .collect();
    let name = if name.trim_matches('.').is_empty() {
        "attachment".to_owned()
    } else {
        name
    };
    let folder = folder.join(format!("{mail}-{index}"));
    let path = folder.join(name);
    write_private(&folder, &path, part.contents())
        .map_err(|error| Error::Unreadable(format!("cannot write {}: {error}", path.display())))?;
    Ok(path)
}

fn write_private(
    folder: &std::path::Path,
    path: &std::path::Path,
    contents: &[u8],
) -> std::io::Result<()> {
    use std::{io::Write as _, os::unix::fs::DirBuilderExt as _};
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(folder)?;
    let mut written = tempfile::NamedTempFile::new_in(folder)?;
    written.write_all(contents)?;
    written.persist(path)?;
    Ok(())
}

/// "Name <address>" or "address" as a name and an address.
pub fn parse_address(text: &str) -> (String, String) {
    let text = text.trim();
    match (text.rfind('<'), text.ends_with('>')) {
        (Some(open), true) => (
            text[..open].trim().trim_matches('"').to_owned(),
            text[open + 1..text.len() - 1].trim().to_owned(),
        ),
        _ => (String::new(), text.to_owned()),
    }
}

/// Whether "Name <address>" or "address" can be written into an SMTP
/// command and a header as it is: a control character would end the line
/// it is on, many servers ending a command at a bare line feed too, and an
/// angle bracket would end the address early.
pub fn writable_address(text: &str) -> bool {
    let (_, address) = parse_address(text);
    !text.chars().any(char::is_control) && !address.contains(['<', '>'])
}

/// `outgoing` written as a message from `settings`' address, answering the
/// message whose Message-ID and references `replying` holds.
pub fn compose(
    settings: &MailAccount,
    outgoing: &Outgoing,
    replying: Option<(String, String)>,
) -> Result<Vec<u8>, Error> {
    let address = |text: &String| {
        let (name, address) = parse_address(text);
        mail_builder::headers::address::Address::new_address(
            (!name.is_empty()).then_some(name),
            address,
        )
    };
    let list = |texts: &[String]| {
        mail_builder::headers::address::Address::new_list(texts.iter().map(address).collect())
    };
    let domain = settings
        .address
        .rsplit_once('@')
        .map_or("localhost", |(_, domain)| domain);
    let mut message = mail_builder::MessageBuilder::new()
        .message_id(format!("{}@{domain}", glib::uuid_string_random()))
        .from(if settings.sender.trim().is_empty() {
            mail_builder::headers::address::Address::new_address(
                None::<String>,
                settings.address.clone(),
            )
        } else {
            mail_builder::headers::address::Address::new_address(
                Some(settings.sender.clone()),
                settings.address.clone(),
            )
        })
        .subject(outgoing.subject.clone())
        .text_body(outgoing.text.clone());
    if !outgoing.to.is_empty() {
        message = message.to(list(&outgoing.to));
    }
    if !outgoing.cc.is_empty() {
        message = message.cc(list(&outgoing.cc));
    }
    if let Some((message_id, references)) = replying
        && !message_id.is_empty()
    {
        let mut chain: Vec<String> = references
            .split_whitespace()
            .map(|id| id.trim_matches(['<', '>']).to_owned())
            .collect();
        chain.push(message_id.clone());
        message = message.in_reply_to(message_id).references(chain);
    }
    for path in &outgoing.attachments {
        let bytes = std::fs::read(path)
            .map_err(|error| Error::Unreadable(format!("cannot read {path}: {error}")))?;
        let name = std::path::Path::new(path).file_name().map_or_else(
            || "attachment".to_owned(),
            |name| name.to_string_lossy().into_owned(),
        );
        let kind = meridian_desktop::mime::Database::load().guess(Some(&name), Some(&bytes));
        message = message.attachment(kind, name, bytes);
    }
    message
        .write_to_vec()
        .map_err(|error| Error::Unreadable(format!("the message could not be written: {error}")))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use super::{
        compose, internal_date, parse_address, save_attachment, snippet, writable_address,
    };
    use crate::store::{MailAccount, Store};
    use meridian_records::Outgoing;

    #[test]
    fn an_address_breaking_its_line_or_its_brackets_is_not_written() {
        assert!(writable_address("a@example.org"));
        assert!(writable_address("Ada Lovelace <a@example.org>"));
        assert!(!writable_address(
            "a@example.org\r\nRCPT TO:<b@example.org>"
        ));
        assert!(!writable_address("a@example.org\nDATA"));
        assert!(!writable_address("a@example.org\0"));
        assert!(!writable_address("a<b@example.org"));
        assert!(!writable_address("Ada <a>b@example.org>"));
    }

    #[test]
    fn an_attachment_saved_is_the_user_s_alone_in_folders_of_theirs() {
        rustix::process::umask(rustix::fs::Mode::from_raw_mode(0o022));
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(&root.path().join("records")).unwrap();
        let raw = store.mail_file(7);
        std::fs::create_dir_all(raw.parent().unwrap()).unwrap();
        std::fs::write(
            &raw,
            "Subject: Plans\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n\
             --b\r\nContent-Type: text/plain\r\n\r\nSee the plan.\r\n\
             --b\r\nContent-Type: text/plain\r\nContent-Disposition: attachment; \
             filename=plan.txt\r\n\r\nThe plan.\r\n--b--\r\n",
        )
        .unwrap();
        let cache = root.path().join("cache/meridian-records/attachments");
        let saved = save_attachment(&store, 7, 0, &cache).unwrap();
        assert_eq!(saved, cache.join("7-0/plan.txt"));
        assert_eq!(std::fs::read_to_string(&saved).unwrap(), "The plan.");
        let mode = |path: &std::path::Path| path.metadata().unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&saved), 0o600);
        for folder in [
            "cache",
            "cache/meridian-records",
            "cache/meridian-records/attachments",
        ] {
            assert_eq!(mode(&root.path().join(folder)), 0o700, "{folder}");
        }
        assert_eq!(mode(&cache.join("7-0")), 0o700);
    }

    #[test]
    fn an_arrival_time_is_read_with_its_offset() {
        assert_eq!(
            internal_date("17-Jul-1996 02:44:25 -0700"),
            "1996-07-17T09:44:25Z"
                .parse::<jiff::Timestamp>()
                .ok()
                .map(jiff::Timestamp::as_second)
        );
        assert!(internal_date(" 1-Jan-2026 00:00:00 +0000").is_some());
        assert_eq!(internal_date("garbage"), None);
    }

    #[test]
    fn a_message_s_text_ends_its_lines_as_this_machine_does() {
        let raw = b"Subject: Hi\r\nContent-Type: text/plain\r\n\r\nOne\r\n\r\nTwo\r\n";
        let message = mail_parser::MessageParser::default().parse(raw).unwrap();
        assert_eq!(super::text_of(&message), "One\n\nTwo\n");
    }

    #[test]
    fn a_snippet_leaves_out_quoted_lines() {
        assert_eq!(
            snippet("Yes!\n\n> Lunch?\n> Tomorrow\nSee you"),
            "Yes! See you"
        );
        assert_eq!(snippet(&"long ".repeat(100)).chars().count(), 200);
    }

    #[test]
    fn a_reply_carries_the_thread_it_answers_and_names_no_machine() {
        let account = MailAccount {
            address: "ada@example.org".to_owned(),
            sender: "Ada Lovelace".to_owned(),
            user: "ada".to_owned(),
            imap: String::new(),
            smtp: String::new(),
        };
        let outgoing = Outgoing {
            to: vec!["Charles Babbage <charles@example.org>".to_owned()],
            bcc: vec!["secret@example.org".to_owned()],
            subject: "Re: Engines".to_owned(),
            text: "Agreed.".to_owned(),
            ..Outgoing::default()
        };
        let raw = compose(
            &account,
            &outgoing,
            Some(("b@example.org".to_owned(), "<a@example.org>".to_owned())),
        )
        .unwrap();
        let text = String::from_utf8(raw).unwrap();
        assert!(text.contains("In-Reply-To: <b@example.org>"));
        assert!(text.contains("References: <a@example.org> <b@example.org>"));
        assert!(text.contains("@example.org>\r\n"), "{text}");
        assert!(!text.contains("secret@example.org"));
        assert!(text.contains("\"Charles Babbage\" <charles@example.org>"));
        assert_eq!(
            parse_address("\"Ada\" <ada@example.org>"),
            ("Ada".to_owned(), "ada@example.org".to_owned())
        );
    }
}
