//! Mail in the store: each account's mailboxes, a row for every message
//! with what lists and searches show of it, its raw text in a file of its
//! own once kept here, and the changes made here still to be sent.

use std::{
    io::Write as _,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::PathBuf,
};

use meridian_records::{WireMail, WireMailbox};
use rusqlite::{OptionalExtension, params};

use super::{Done, Refused, Store};

/// How an account reaches its mail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailAccount {
    pub address: String,
    pub sender: String,
    pub user: String,
    pub imap: String,
    pub smtp: String,
}

/// What a list shows of a message, from its headers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Header {
    pub uid: u32,
    pub message_id: String,
    pub subject: String,
    pub sender: String,
    pub address: String,
    /// Everyone it is from and to, as text to search.
    pub people: String,
    pub at: i64,
    pub size: u32,
    pub seen: bool,
    pub flagged: bool,
    pub answered: bool,
    pub attached: bool,
}

/// A change made here, still to be made on the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub id: i64,
    pub mail: i64,
    pub mailbox: String,
    /// The mailbox's name on the server.
    pub name: String,
    pub uid: u32,
    /// "seen", "unseen", "flagged", "unflagged", "answered", "expunge", or
    /// "move:" and the name of the mailbox it goes to.
    pub change: String,
}

/// A mailbox kept here: its id, its name on the server, its UID validity
/// and its last modification sequence.
pub type KeptMailbox = (String, String, Option<u32>, Option<u64>);

const MAIL_COLUMNS: &str =
    "mail.id, mail.mailbox, mail.subject, mail.sender, mail.address, mail.at, mail.seen,
         mail.flagged, mail.attached, mail.snippet";

fn wire_mail(row: &rusqlite::Row<'_>) -> rusqlite::Result<WireMail> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
        row.get(6)?,
        row.get(7)?,
        row.get(8)?,
        row.get(9)?,
    ))
}

impl Store {
    pub fn add_mail_account(&self, id: &str, name: &str, account: &MailAccount) -> Done<()> {
        self.database.execute(
            "INSERT INTO accounts (id, name, url, user, address, sender, imap, smtp)
                 VALUES (?1, ?2, '', ?3, ?4, ?5, ?6, ?7)",
            params![
                id,
                name,
                account.user,
                account.address,
                account.sender,
                account.imap,
                account.smtp
            ],
        )?;
        Ok(())
    }

    /// How the account `id` reaches its mail, none for one without.
    pub fn mail_account(&self, id: &str) -> Done<Option<MailAccount>> {
        Ok(self
            .database
            .query_row(
                "SELECT address, sender, user, imap, smtp FROM accounts WHERE id = ?1 AND imap != ''",
                params![id],
                |row| {
                    Ok(MailAccount {
                        address: row.get(0)?,
                        sender: row.get(1)?,
                        user: row.get(2)?,
                        imap: row.get(3)?,
                        smtp: row.get(4)?,
                    })
                },
            )
            .optional()?)
    }

    /// The file a message's raw text is kept in.
    pub fn mail_file(&self, mail: i64) -> PathBuf {
        self.folder.join("mail").join(format!("{mail}.eml"))
    }

    /// Takes out the files of the messages `mails`.
    pub fn forget_mail_files(&self, mails: &[i64]) {
        for &mail in mails {
            let path = self.mail_file(mail);
            if let Err(error) = std::fs::remove_file(&path)
                && error.kind() != std::io::ErrorKind::NotFound
            {
                tracing::warn!("{} stays: {error}", path.display());
            }
        }
    }

    /// The messages kept of the account `account`.
    pub fn mail_of_account(&self, account: &str) -> Done<Vec<i64>> {
        let mut query = self.database.prepare(
            "SELECT mail.id FROM mail JOIN mailboxes ON mailboxes.id = mail.mailbox
                 WHERE mailboxes.account = ?1 AND mail.kept",
        )?;
        Ok(query
            .query_map(params![account], |row| row.get(0))?
            .collect::<Result<_, _>>()?)
    }

    /// Keeps the mailboxes `listed`, each its name on the server and what it
    /// is for, as the account's, taking out those the server does not list; gives
    /// back each one's id, name, UID validity and last modification
    /// sequence.
    pub fn keep_mailboxes(
        &self,
        account: &str,
        listed: &[(String, String)],
    ) -> Done<Vec<KeptMailbox>> {
        let transaction = self.database.unchecked_transaction()?;
        let mut gone: Vec<i64> = Vec::new();
        {
            let mut kept =
                transaction.prepare("SELECT id, name FROM mailboxes WHERE account = ?1")?;
            let kept: Vec<(String, String)> = kept
                .query_map(params![account], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<Result<_, _>>()?;
            for (id, name) in kept {
                if listed.iter().any(|(listed, _)| *listed == name) {
                    continue;
                }
                let mut files =
                    transaction.prepare("SELECT id FROM mail WHERE mailbox = ?1 AND kept")?;
                gone.extend(
                    files
                        .query_map(params![id], |row| row.get::<_, i64>(0))?
                        .collect::<Result<Vec<_>, _>>()?,
                );
                transaction.execute("DELETE FROM mailboxes WHERE id = ?1", params![id])?;
            }
        }
        for (name, role) in listed {
            transaction.execute(
                "INSERT INTO mailboxes (id, account, name, role) VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT (account, name) DO UPDATE SET role = excluded.role",
                params![glib::uuid_string_random().as_str(), account, name, role],
            )?;
        }
        let mut query = transaction.prepare(
            "SELECT id, name, validity, modseq FROM mailboxes WHERE account = ?1
                 ORDER BY role != 'inbox', name",
        )?;
        let mailboxes = query
            .query_map(params![account], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get::<_, Option<i64>>(2)?
                        .map(|validity| validity as u32),
                    row.get::<_, Option<i64>>(3)?.map(|modseq| modseq as u64),
                ))
            })?
            .collect::<Result<_, _>>()?;
        drop(query);
        transaction.commit()?;
        self.forget_mail_files(&gone);
        Ok(mailboxes)
    }

    /// Keeps the UID validity and modification sequence the server gave
    /// for `mailbox`; another validity than before takes out its mail,
    /// whose UIDs then name other messages.
    pub fn set_mailbox_state(
        &self,
        mailbox: &str,
        validity: Option<u32>,
        modseq: Option<u64>,
    ) -> Done<()> {
        let was: Option<Option<i64>> = self
            .database
            .query_row(
                "SELECT validity FROM mailboxes WHERE id = ?1",
                params![mailbox],
                |row| row.get(0),
            )
            .optional()?;
        if let (Some(Some(was)), Some(validity)) = (was, validity)
            && was != i64::from(validity)
        {
            let gone = self.uids(mailbox)?;
            self.drop_uids(mailbox, &gone)?;
        }
        self.database.execute(
            "UPDATE mailboxes SET validity = ?2, modseq = ?3 WHERE id = ?1",
            params![
                mailbox,
                validity.map(i64::from),
                modseq.and_then(|modseq| i64::try_from(modseq).ok())
            ],
        )?;
        Ok(())
    }

    /// The UIDs of the messages kept of `mailbox`.
    pub fn uids(&self, mailbox: &str) -> Done<Vec<u32>> {
        let mut query = self
            .database
            .prepare("SELECT uid FROM mail WHERE mailbox = ?1 ORDER BY uid")?;
        Ok(query
            .query_map(params![mailbox], |row| row.get(0))?
            .collect::<Result<_, _>>()?)
    }

    /// Keeps a message of `mailbox` as `header` says, giving back its id;
    /// the flags of one kept already are taken unless it has changes here
    /// still to send.
    pub fn keep_header(&self, mailbox: &str, header: &Header) -> Done<i64> {
        let id: Option<i64> = self
            .database
            .query_row(
                "SELECT id FROM mail WHERE mailbox = ?1 AND uid = ?2",
                params![mailbox, header.uid],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(id) = id {
            self.set_flags(
                mailbox,
                header.uid,
                header.seen,
                header.flagged,
                header.answered,
            )?;
            return Ok(id);
        }
        let transaction = self.database.unchecked_transaction()?;
        transaction.execute(
            "INSERT INTO mail (mailbox, uid, message_id, subject, sender, address, people, at,
                     size, seen, flagged, answered, attached)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                mailbox,
                header.uid,
                header.message_id,
                header.subject,
                header.sender,
                header.address,
                header.people,
                header.at,
                header.size,
                header.seen,
                header.flagged,
                header.answered,
                header.attached
            ],
        )?;
        let id = transaction.last_insert_rowid();
        transaction.execute(
            "INSERT INTO mail_words (rowid, subject, people, body) VALUES (?1, ?2, ?3, '')",
            params![id, header.subject, header.people],
        )?;
        transaction.commit()?;
        Ok(id)
    }

    /// Takes the server's flags of a message, unless it has changes here
    /// still to send; gives back whether they differed from those kept.
    pub fn set_flags(
        &self,
        mailbox: &str,
        uid: u32,
        seen: bool,
        flagged: bool,
        answered: bool,
    ) -> Done<bool> {
        let changed = self.database.execute(
            "UPDATE mail SET seen = ?3, flagged = ?4, answered = ?5
                 WHERE mailbox = ?1 AND uid = ?2
                     AND (seen, flagged, answered) IS NOT (?3, ?4, ?5)
                     AND NOT EXISTS (SELECT 1 FROM mail_changes WHERE mail_changes.mail = mail.id)",
            params![mailbox, uid, seen, flagged, answered],
        )?;
        Ok(changed > 0)
    }

    /// Takes out the messages `uids` of `mailbox`, as gone from the server.
    pub fn drop_uids(&self, mailbox: &str, uids: &[u32]) -> Done<()> {
        let transaction = self.database.unchecked_transaction()?;
        let mut files = Vec::new();
        for uid in uids {
            let gone: Option<(i64, bool)> = transaction
                .query_row(
                    "DELETE FROM mail WHERE mailbox = ?1 AND uid = ?2 RETURNING id, kept",
                    params![mailbox, uid],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            if let Some((id, true)) = gone {
                files.push(id);
            }
        }
        transaction.commit()?;
        self.forget_mail_files(&files);
        Ok(())
    }

    /// The messages of `mailbox` from `since` on whose text is not kept
    /// here: id and UID.
    pub fn wanting_text(&self, mailbox: &str, since: i64) -> Done<Vec<(i64, u32)>> {
        let mut query = self.database.prepare(
            "SELECT id, uid FROM mail WHERE mailbox = ?1 AND NOT kept AND at >= ?2 AND NOT leaving",
        )?;
        Ok(query
            .query_map(params![mailbox, since], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?
            .collect::<Result<_, _>>()?)
    }

    /// Keeps `raw`, the whole of the message `mail`, with its start
    /// `snippet` and `text` to search, and whether it carries attachments.
    pub fn keep_text(
        &self,
        mail: i64,
        raw: &[u8],
        snippet: &str,
        text: &str,
        attached: bool,
    ) -> Done<()> {
        let path = self.mail_file(mail);
        let written = path
            .parent()
            .map_or(Ok(()), |folder| {
                std::fs::create_dir_all(folder).and_then(|()| {
                    std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700))
                })
            })
            .and_then(|()| {
                std::fs::OpenOptions::new()
                    .write(true)
                    .create(true)
                    .truncate(true)
                    .mode(0o600)
                    .open(&path)
            })
            .and_then(|mut file| file.write_all(raw));
        if let Err(error) = written {
            return Err(Refused::Asked(format!(
                "cannot keep {}: {error}",
                path.display()
            )));
        }
        let transaction = self.database.unchecked_transaction()?;
        let (subject, people): (String, String) = transaction.query_row(
            "UPDATE mail SET kept = 1, snippet = ?2, attached = ?3 WHERE id = ?1
                 RETURNING subject, people",
            params![mail, snippet, attached],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        transaction.execute("DELETE FROM mail_words WHERE rowid = ?1", params![mail])?;
        transaction.execute(
            "INSERT INTO mail_words (rowid, subject, people, body) VALUES (?1, ?2, ?3, ?4)",
            params![mail, subject, people, text],
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Every account's mailboxes with what is unread and in them, each
    /// account's inbox first.
    pub fn mailboxes(&self) -> Done<Vec<WireMailbox>> {
        let mut query = self.database.prepare(
            "SELECT mailboxes.id, account, name, role,
                     COUNT(mail.id) FILTER (WHERE NOT mail.seen), COUNT(mail.id)
                 FROM mailboxes LEFT JOIN mail ON mail.mailbox = mailboxes.id AND NOT mail.leaving
                 GROUP BY mailboxes.id
                 ORDER BY account, role != 'inbox', role = '', name",
        )?;
        Ok(query
            .query_map([], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    crate::imap::decoded_name(&row.get::<_, String>(2)?),
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            })?
            .collect::<Result<_, _>>()?)
    }

    /// The mail of `mailbox` sent before `before`, or the newest for 0, the
    /// newest first, up to `most`.
    pub fn mail(&self, mailbox: &str, before: i64, most: u32) -> Done<Vec<WireMail>> {
        let before = if before == 0 { i64::MAX } else { before };
        let mut query = self.database.prepare(&format!(
            "SELECT {MAIL_COLUMNS} FROM mail
                 WHERE mailbox = ?1 AND at < ?2 AND NOT leaving
                 ORDER BY at DESC, id DESC LIMIT ?3"
        ))?;
        Ok(query
            .query_map(params![mailbox, before, most], wire_mail)?
            .collect::<Result<_, _>>()?)
    }

    /// The mail with every one of `words` in it, at the start of one of its
    /// words, the newest first, up to `most`.
    pub fn search_mail(&self, words: &str, most: u32) -> Done<Vec<WireMail>> {
        let wanted: Vec<String> = words
            .split_whitespace()
            .map(|word| format!("\"{}\"*", word.replace('"', "\"\"")))
            .collect();
        if wanted.is_empty() {
            return Ok(Vec::new());
        }
        let mut query = self.database.prepare(&format!(
            "SELECT {MAIL_COLUMNS} FROM mail_words JOIN mail ON mail.id = mail_words.rowid
                 WHERE mail_words MATCH ?1 AND NOT mail.leaving
                 ORDER BY mail.at DESC LIMIT ?2"
        ))?;
        Ok(query
            .query_map(params![wanted.join(" "), most], wire_mail)?
            .collect::<Result<_, _>>()?)
    }

    /// Of the message `mail`: its account, its mailbox and the mailbox's
    /// name on the server, its UID, and whether its text is kept here.
    pub fn mail_place(&self, mail: i64) -> Done<(String, String, String, u32, bool)> {
        self.database
            .query_row(
                "SELECT account, mailbox, name, uid, kept FROM mail
                     JOIN mailboxes ON mailboxes.id = mail.mailbox WHERE mail.id = ?1",
                params![mail],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .optional()?
            .ok_or_else(|| Refused::Asked(format!("no message {mail}")))
    }

    /// The mailbox of `account` for `role`: its id and its name on the
    /// server.
    pub fn mailbox_for(&self, account: &str, role: &str) -> Done<Option<(String, String)>> {
        Ok(self
            .database
            .query_row(
                "SELECT id, name FROM mailboxes WHERE account = ?1 AND role = ?2 ORDER BY name",
                params![account, role],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?)
    }

    /// Sets or clears `flag`, "seen", "flagged" or "answered", of the
    /// messages `mails` here, keeping the change to send; gives back their
    /// accounts.
    pub fn mark_mail(&self, mails: &[i64], flag: &str, on: bool) -> Done<Vec<String>> {
        let column = match flag {
            "seen" | "flagged" | "answered" => flag,
            _ => return Err(Refused::Asked(format!("no flag {flag}"))),
        };
        let change = if on {
            flag.to_owned()
        } else {
            format!("un{flag}")
        };
        let transaction = self.database.unchecked_transaction()?;
        let mut accounts = Vec::new();
        for mail in mails {
            let changed = transaction.execute(
                &format!("UPDATE mail SET {column} = ?2 WHERE id = ?1 AND {column} != ?2"),
                params![mail, on],
            )?;
            if changed == 0 {
                continue;
            }
            transaction.execute(
                "INSERT INTO mail_changes (mail, change) VALUES (?1, ?2)",
                params![mail, change],
            )?;
            let account: String = transaction.query_row(
                "SELECT account FROM mail JOIN mailboxes ON mailboxes.id = mail.mailbox
                     WHERE mail.id = ?1",
                params![mail],
                |row| row.get(0),
            )?;
            if !accounts.contains(&account) {
                accounts.push(account);
            }
        }
        transaction.commit()?;
        Ok(accounts)
    }

    /// Moves the messages `mails` to their account's mailbox for `role`,
    /// or out for good from the trash to the trash: they leave the lists
    /// here at once, and the change is kept to send. Gives back their
    /// accounts.
    pub fn move_mail(&self, mails: &[i64], role: &str) -> Done<Vec<String>> {
        let transaction = self.database.unchecked_transaction()?;
        let mut accounts = Vec::new();
        for &mail in mails {
            let (account, mailbox): (String, String) = transaction
                .query_row(
                    "SELECT account, mailbox FROM mail JOIN mailboxes ON mailboxes.id = mail.mailbox
                         WHERE mail.id = ?1",
                    params![mail],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?
                .ok_or_else(|| Refused::Asked(format!("no message {mail}")))?;
            let to: Option<(String, String)> = transaction
                .query_row(
                    "SELECT id, name FROM mailboxes WHERE account = ?1 AND role = ?2 ORDER BY name",
                    params![account, role],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            let change = match to {
                Some((to, _)) if to == mailbox && role == "trash" => "expunge".to_owned(),
                Some((to, _)) if to == mailbox => continue,
                Some((_, name)) => format!("move:{name}"),
                None if role == "trash" => "expunge".to_owned(),
                None => return Err(Refused::Asked(format!("the account has no {role} mailbox"))),
            };
            transaction.execute("UPDATE mail SET leaving = 1 WHERE id = ?1", params![mail])?;
            transaction.execute(
                "INSERT INTO mail_changes (mail, change) VALUES (?1, ?2)",
                params![mail, change],
            )?;
            if !accounts.contains(&account) {
                accounts.push(account);
            }
        }
        transaction.commit()?;
        Ok(accounts)
    }

    /// The changes made here to the mail of `account`, in the order made.
    pub fn mail_changes(&self, account: &str) -> Done<Vec<Change>> {
        let mut query = self.database.prepare(
            "SELECT mail_changes.id, mail.id, mailboxes.id, mailboxes.name, mail.uid, change
                 FROM mail_changes JOIN mail ON mail.id = mail_changes.mail
                     JOIN mailboxes ON mailboxes.id = mail.mailbox
                 WHERE mailboxes.account = ?1 ORDER BY mail_changes.id",
        )?;
        Ok(query
            .query_map(params![account], |row| {
                Ok(Change {
                    id: row.get(0)?,
                    mail: row.get(1)?,
                    mailbox: row.get(2)?,
                    name: row.get(3)?,
                    uid: row.get(4)?,
                    change: row.get(5)?,
                })
            })?
            .collect::<Result<_, _>>()?)
    }

    /// The change `change` was made on the server; a message moved or taken
    /// out goes from here too.
    pub fn mail_change_sent(&self, change: &Change) -> Done<()> {
        self.database
            .execute("DELETE FROM mail_changes WHERE id = ?1", params![change.id])?;
        if change.change == "expunge" || change.change.starts_with("move:") {
            let kept: Option<bool> = self
                .database
                .query_row(
                    "DELETE FROM mail WHERE id = ?1 RETURNING kept",
                    params![change.mail],
                    |row| row.get(0),
                )
                .optional()?;
            if kept == Some(true) {
                self.forget_mail_files(&[change.mail]);
            }
        }
        Ok(())
    }

    /// The accounts with changes to their mail still to send.
    pub fn accounts_with_mail_changes(&self) -> Done<Vec<String>> {
        let mut query = self.database.prepare(
            "SELECT DISTINCT account FROM mail_changes JOIN mail ON mail.id = mail_changes.mail
                 JOIN mailboxes ON mailboxes.id = mail.mailbox",
        )?;
        Ok(query
            .query_map([], |row| row.get(0))?
            .collect::<Result<_, _>>()?)
    }

    /// Who the message `mail` is from, and its subject.
    pub fn mail_heading(&self, mail: i64) -> Done<(String, String)> {
        Ok(self.database.query_row(
            "SELECT sender, subject FROM mail WHERE id = ?1",
            params![mail],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?)
    }

    /// The Message-ID of the message `mail`.
    pub fn message_id(&self, mail: i64) -> Done<String> {
        Ok(self.database.query_row(
            "SELECT message_id FROM mail WHERE id = ?1",
            params![mail],
            |row| row.get(0),
        )?)
    }
}

#[cfg(test)]
mod tests {
    use super::{Header, MailAccount};
    use crate::store::Store;

    fn header(uid: u32, subject: &str, at: i64) -> Header {
        Header {
            uid,
            subject: subject.to_owned(),
            sender: "Ada".to_owned(),
            address: "ada@example.org".to_owned(),
            people: "Ada ada@example.org".to_owned(),
            at,
            ..Header::default()
        }
    }

    fn store_with_inbox(folder: &std::path::Path) -> (Store, String) {
        let store = Store::open(folder).unwrap();
        let account = MailAccount {
            address: "ada@example.org".to_owned(),
            sender: "Ada".to_owned(),
            user: "ada".to_owned(),
            imap: "imaps://mail.example.org".to_owned(),
            smtp: "smtp://mail.example.org".to_owned(),
        };
        store.add_mail_account("a", "Example", &account).unwrap();
        let mailboxes = store
            .keep_mailboxes(
                "a",
                &[
                    ("INBOX".to_owned(), "inbox".to_owned()),
                    ("Trash".to_owned(), "trash".to_owned()),
                ],
            )
            .unwrap();
        (store, mailboxes[0].0.clone())
    }

    #[test]
    fn mail_is_listed_newest_first_and_found_by_its_words() {
        let folder = tempfile::tempdir().unwrap();
        let (store, inbox) = store_with_inbox(folder.path());
        let first = store
            .keep_header(&inbox, &header(1, "Lunch plans", 100))
            .unwrap();
        store
            .keep_header(&inbox, &header(2, "Invoice", 200))
            .unwrap();
        let listed = store.mail(&inbox, 0, 10).unwrap();
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].2, "Invoice");
        assert_eq!(store.mail(&inbox, 200, 10).unwrap()[0].2, "Lunch plans");
        store
            .keep_text(
                first,
                b"Subject: Lunch plans\r\n\r\nTacos?",
                "Tacos?",
                "Tacos?",
                false,
            )
            .unwrap();
        assert_eq!(store.search_mail("taco", 10).unwrap()[0].0, first);
        assert!(store.search_mail("invoice lunch", 10).unwrap().is_empty());
        assert!(store.mail_file(first).exists());
        let mailboxes = store.mailboxes().unwrap();
        assert_eq!((mailboxes[0].3.as_str(), mailboxes[0].4), ("inbox", 2));
    }

    #[test]
    fn a_change_made_here_holds_until_sent_and_a_move_takes_the_mail_out() {
        let folder = tempfile::tempdir().unwrap();
        let (store, inbox) = store_with_inbox(folder.path());
        let id = store.keep_header(&inbox, &header(7, "Hello", 100)).unwrap();
        assert_eq!(store.mark_mail(&[id], "seen", true).unwrap(), ["a"]);
        // The server still says unseen: what was done here wins until sent.
        store.set_flags(&inbox, 7, false, false, false).unwrap();
        assert!(store.mail(&inbox, 0, 10).unwrap()[0].6);
        store.move_mail(&[id], "trash").unwrap();
        assert!(store.mail(&inbox, 0, 10).unwrap().is_empty());
        let changes = store.mail_changes("a").unwrap();
        assert_eq!(
            changes
                .iter()
                .map(|change| change.change.as_str())
                .collect::<Vec<_>>(),
            ["seen", "move:Trash"]
        );
        for change in &changes {
            store.mail_change_sent(change).unwrap();
        }
        assert!(store.uids(&inbox).unwrap().is_empty());
        assert!(store.accounts_with_mail_changes().unwrap().is_empty());
    }

    #[test]
    fn a_new_uid_validity_drops_the_mail_kept_of_a_mailbox() {
        let folder = tempfile::tempdir().unwrap();
        let (store, inbox) = store_with_inbox(folder.path());
        store.set_mailbox_state(&inbox, Some(1), None).unwrap();
        store.keep_header(&inbox, &header(1, "Old", 100)).unwrap();
        store.set_mailbox_state(&inbox, Some(1), Some(5)).unwrap();
        assert_eq!(store.uids(&inbox).unwrap(), [1]);
        store.set_mailbox_state(&inbox, Some(2), None).unwrap();
        assert!(store.uids(&inbox).unwrap().is_empty());
    }
}
