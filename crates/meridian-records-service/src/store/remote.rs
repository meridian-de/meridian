//! Accounts and what the store keeps to sync with their servers: each
//! address book's and calendar's place and sync token, each item's place
//! and version there, the items changed here, and those taken out here
//! that are still to be taken off the server.

use meridian_records::{Card, WireAccount, WireBook, WireCalendar};
use rusqlite::{Connection, OptionalExtension, params};

use super::{Done, Refused, Store, forget_if_empty, write_entry};

/// What a collection holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Book,
    Calendar,
}

impl Kind {
    fn collections(self) -> &'static str {
        match self {
            Kind::Book => "books",
            Kind::Calendar => "calendars",
        }
    }

    fn items(self) -> &'static str {
        match self {
            Kind::Book => "entries",
            Kind::Calendar => "events",
        }
    }

    fn owner(self) -> &'static str {
        match self {
            Kind::Book => "book",
            Kind::Calendar => "calendar",
        }
    }

    fn text(self) -> &'static str {
        match self {
            Kind::Book => "vcard",
            Kind::Calendar => "ics",
        }
    }
}

/// An address book or calendar of an account, as synced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Collection {
    pub id: String,
    pub kind: Kind,
    pub url: String,
    /// The server's sync token as of the last sync, if it gives them.
    pub token: Option<String>,
}

/// An address book or calendar found on a server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub kind: Kind,
    pub url: String,
    pub name: String,
    pub color: String,
}

/// An item changed here since it was last sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dirty {
    pub id: String,
    /// Its place on the server, none for one never sent.
    pub href: Option<String>,
    pub etag: Option<String>,
    pub text: String,
    pub uid: String,
}

pub(super) fn tombstone(
    database: &Connection,
    collection: &str,
    href: &str,
    etag: Option<&str>,
) -> Done<()> {
    database.execute(
        "INSERT INTO removed (collection, href, etag) VALUES (?1, ?2, ?3)",
        params![collection, href, etag],
    )?;
    Ok(())
}

impl Store {
    pub fn add_account(
        &self,
        id: &str,
        name: &str,
        url: &str,
        user: &str,
        allow_insecure: bool,
    ) -> Done<()> {
        self.database.execute(
            "INSERT INTO accounts (id, name, url, user, allow_insecure) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, name, url, user, i64::from(allow_insecure)],
        )?;
        Ok(())
    }

    pub fn accounts(&self) -> Done<Vec<WireAccount>> {
        let mut query = self.database.prepare(
            "SELECT id, name, url, user, problem, synced, address, sender, imap, smtp
                 FROM accounts ORDER BY name, id",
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
                    row.get(7)?,
                    row.get(8)?,
                    row.get(9)?,
                ))
            })?
            .collect::<Result<_, _>>()?)
    }

    /// The server, user, and whether unencrypted HTTP was confirmed for account `id`.
    pub fn account(&self, id: &str) -> Done<(String, String, bool)> {
        self.database
            .query_row(
                "SELECT url, user, allow_insecure FROM accounts WHERE id = ?1",
                params![id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get::<_, i64>(2)? != 0)),
            )
            .optional()?
            .ok_or_else(|| Refused::Asked(format!("no account {id}")))
    }

    /// Keeps what went wrong in the last sync of `account`, empty for
    /// nothing, and when it last went right.
    pub fn set_account_state(&self, account: &str, problem: &str, synced: Option<i64>) -> Done<()> {
        self.database.execute(
            "UPDATE accounts SET problem = ?2, synced = COALESCE(?3, synced) WHERE id = ?1",
            params![account, problem, synced],
        )?;
        Ok(())
    }

    /// Takes out the account `id` with everything synced from it.
    pub fn remove_account(&self, id: &str) -> Done<()> {
        let transaction = self.database.unchecked_transaction()?;
        for kind in [Kind::Book, Kind::Calendar] {
            transaction.execute(
                &format!(
                    "DELETE FROM removed WHERE collection IN (SELECT id FROM {} WHERE account = ?1)",
                    kind.collections()
                ),
                params![id],
            )?;
        }
        let removed = transaction.execute("DELETE FROM accounts WHERE id = ?1", params![id])?;
        if removed == 0 {
            return Err(Refused::Asked(format!("no account {id}")));
        }
        transaction.execute(
            "DELETE FROM people WHERE NOT EXISTS (SELECT 1 FROM entries WHERE person = people.id)",
            [],
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Every address book: id, account (empty for this device's), name, and
    /// whether its people are shown.
    pub fn books(&self) -> Done<Vec<WireBook>> {
        let mut query = self.database.prepare(
            "SELECT id, COALESCE(account, ''), name, shown FROM books ORDER BY account IS NOT NULL, name, id",
        )?;
        Ok(query
            .query_map([], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })?
            .collect::<Result<_, _>>()?)
    }

    /// Every calendar: id, account (empty for this device's), name, color,
    /// and whether its events are shown.
    pub fn calendars(&self) -> Done<Vec<WireCalendar>> {
        let mut query = self.database.prepare(
            "SELECT id, COALESCE(account, ''), name, color, shown FROM calendars
                 ORDER BY account IS NOT NULL, name, id",
        )?;
        Ok(query
            .query_map([], |row| {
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

    /// Shows or hides the address book or calendar `id`, as `kind` says it
    /// is: this device's book and calendar share an id.
    pub fn set_shown(&self, kind: Kind, id: &str, shown: bool) -> Done<()> {
        let changed = self.database.execute(
            &format!("UPDATE {} SET shown = ?2 WHERE id = ?1", kind.collections()),
            params![id, shown],
        )?;
        if changed == 0 {
            let what = match kind {
                Kind::Book => "address book",
                Kind::Calendar => "calendar",
            };
            return Err(Refused::Asked(format!("no {what} {id}")));
        }
        Ok(())
    }

    /// The accounts with changes made here still to be sent.
    pub fn waiting_accounts(&self) -> Done<Vec<String>> {
        let mut waiting: Vec<String> = Vec::new();
        for kind in [Kind::Book, Kind::Calendar] {
            let (collections, items, owner) = (kind.collections(), kind.items(), kind.owner());
            let mut query = self.database.prepare(&format!(
                "SELECT DISTINCT account FROM {collections} WHERE account IS NOT NULL AND (
                     EXISTS (SELECT 1 FROM {items} WHERE {owner} = {collections}.id AND dirty)
                     OR EXISTS (SELECT 1 FROM removed WHERE collection = {collections}.id))"
            ))?;
            for account in query.query_map([], |row| row.get::<_, String>(0))? {
                let account = account?;
                if !waiting.contains(&account) {
                    waiting.push(account);
                }
            }
        }
        Ok(waiting)
    }

    /// The address books and calendars of `account`.
    pub fn collections(&self, account: &str) -> Done<Vec<Collection>> {
        let mut found = Vec::new();
        for kind in [Kind::Book, Kind::Calendar] {
            let mut query = self.database.prepare(&format!(
                "SELECT id, url, token FROM {} WHERE account = ?1 AND url IS NOT NULL ORDER BY id",
                kind.collections()
            ))?;
            let rows = query.query_map(params![account], |row| {
                Ok(Collection {
                    id: row.get(0)?,
                    kind,
                    url: row.get(1)?,
                    token: row.get(2)?,
                })
            })?;
            for row in rows {
                found.push(row?);
            }
        }
        Ok(found)
    }

    /// Keeps the address books and calendars found on the server of
    /// `account`: new ones are added, the names and colors of those kept
    /// follow the server's, and those gone are taken out with what they
    /// held. Gives back whether anything changed.
    pub fn keep_collections(&self, account: &str, found: &[Found]) -> Done<bool> {
        let transaction = self.database.unchecked_transaction()?;
        let mut changed = false;
        for kind in [Kind::Book, Kind::Calendar] {
            let table = kind.collections();
            let mut kept: Vec<(String, String)> = {
                let mut query = transaction
                    .prepare(&format!("SELECT id, url FROM {table} WHERE account = ?1"))?;
                query
                    .query_map(params![account], |row| Ok((row.get(0)?, row.get(1)?)))?
                    .collect::<Result<_, _>>()?
            };
            for collection in found.iter().filter(|collection| collection.kind == kind) {
                if let Some(at) = kept.iter().position(|(_, url)| *url == collection.url) {
                    let (id, _) = kept.remove(at);
                    changed |= match kind {
                        Kind::Book => transaction.execute(
                            "UPDATE books SET name = ?2 WHERE id = ?1 AND name != ?2",
                            params![id, collection.name],
                        )?,
                        Kind::Calendar => transaction.execute(
                            "UPDATE calendars SET name = ?2, color = ?3
                                 WHERE id = ?1 AND (name != ?2 OR color != ?3)",
                            params![id, collection.name, collection.color],
                        )?,
                    } > 0;
                    continue;
                }
                let id = uuid::Uuid::new_v4().to_string();
                match kind {
                    Kind::Book => transaction.execute(
                        "INSERT INTO books (id, name, account, url) VALUES (?1, ?2, ?3, ?4)",
                        params![id, collection.name, account, collection.url],
                    )?,
                    Kind::Calendar => transaction.execute(
                        "INSERT INTO calendars (id, name, color, account, url)
                             VALUES (?1, ?2, ?3, ?4, ?5)",
                        params![
                            id,
                            collection.name,
                            collection.color,
                            account,
                            collection.url
                        ],
                    )?,
                };
                changed = true;
            }
            for (id, _) in kept {
                transaction.execute("DELETE FROM removed WHERE collection = ?1", params![id])?;
                transaction.execute(&format!("DELETE FROM {table} WHERE id = ?1"), params![id])?;
                changed = true;
            }
        }
        if changed {
            transaction.execute(
                "DELETE FROM people WHERE NOT EXISTS (SELECT 1 FROM entries WHERE person = people.id)",
                [],
            )?;
        }
        transaction.commit()?;
        Ok(changed)
    }

    pub fn set_token(&self, collection: &Collection, token: Option<&str>) -> Done<()> {
        self.database.execute(
            &format!(
                "UPDATE {} SET token = ?2 WHERE id = ?1",
                collection.kind.collections()
            ),
            params![collection.id, token],
        )?;
        Ok(())
    }

    /// The version of each item of `collection` kept from its server, by
    /// its place there.
    pub fn versions(&self, collection: &Collection) -> Done<Vec<(String, Option<String>)>> {
        let kind = collection.kind;
        let mut query = self.database.prepare(&format!(
            "SELECT href, etag FROM {} WHERE {} = ?1 AND href IS NOT NULL",
            kind.items(),
            kind.owner()
        ))?;
        Ok(query
            .query_map(params![collection.id], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<_, _>>()?)
    }

    /// The items of `collection` changed here and not yet sent.
    pub fn dirty(&self, collection: &Collection) -> Done<Vec<Dirty>> {
        let kind = collection.kind;
        let uid = match kind {
            Kind::Book => "''",
            Kind::Calendar => "uid",
        };
        let mut query = self.database.prepare(&format!(
            "SELECT id, href, etag, {}, {uid} FROM {} WHERE {} = ?1 AND dirty",
            kind.text(),
            kind.items(),
            kind.owner()
        ))?;
        let mut dirty: Vec<Dirty> = query
            .query_map(params![collection.id], |row| {
                Ok(Dirty {
                    id: row.get(0)?,
                    href: row.get(1)?,
                    etag: row.get(2)?,
                    text: row.get(3)?,
                    uid: row.get(4)?,
                })
            })?
            .collect::<Result<_, _>>()?;
        if kind == Kind::Book {
            for item in &mut dirty {
                item.uid = Card::parse(&item.text)
                    .map(|card| card.uid)
                    .unwrap_or_default();
            }
        }
        Ok(dirty)
    }

    /// Keeps that the item `id` of `collection` was sent, to `href` at
    /// version `etag`, unless it changed here again meanwhile; an unknown
    /// version is read at the next sync.
    pub fn sent(
        &self,
        collection: &Collection,
        id: &str,
        text: &str,
        href: &str,
        etag: Option<&str>,
    ) -> Done<()> {
        let kind = collection.kind;
        self.database.execute(
            &format!(
                "UPDATE {} SET href = ?2, etag = ?3, dirty = ({} != ?4) WHERE id = ?1",
                kind.items(),
                kind.text()
            ),
            params![id, href, etag, text],
        )?;
        Ok(())
    }

    /// Lets the server's copy of the item `id` win over the change made
    /// here: it is read again at the next sync.
    pub fn yield_to_server(&self, collection: &Collection, id: &str) -> Done<()> {
        self.database.execute(
            &format!(
                "UPDATE {} SET dirty = 0, etag = NULL WHERE id = ?1",
                collection.kind.items()
            ),
            params![id],
        )?;
        Ok(())
    }

    /// The places, with their versions, of items taken out of `collection`
    /// here and still on its server.
    pub fn tombstones(&self, collection: &Collection) -> Done<Vec<(String, Option<String>)>> {
        let mut query = self
            .database
            .prepare("SELECT href, etag FROM removed WHERE collection = ?1")?;
        Ok(query
            .query_map(params![collection.id], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<_, _>>()?)
    }

    pub fn forget_tombstone(&self, collection: &Collection, href: &str) -> Done<()> {
        self.database.execute(
            "DELETE FROM removed WHERE collection = ?1 AND href = ?2",
            params![collection.id, href],
        )?;
        Ok(())
    }

    /// Keeps the item at `href` of `collection` as its server has it, at
    /// version `etag`; one changed here meanwhile is left to be sent.
    pub fn keep_remote(
        &self,
        collection: &Collection,
        href: &str,
        etag: Option<&str>,
        text: &str,
    ) -> Done<()> {
        let kind = collection.kind;
        let transaction = self.database.unchecked_transaction()?;
        let kept: Option<(String, bool)> = transaction
            .query_row(
                &format!(
                    "SELECT id, dirty FROM {} WHERE {} = ?1 AND href = ?2",
                    kind.items(),
                    kind.owner()
                ),
                params![collection.id, href],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if kept.as_ref().is_some_and(|(_, dirty)| *dirty) {
            return Ok(());
        }
        let kept = kept.map(|(id, _)| id);
        let id = match kind {
            Kind::Book => write_entry(&transaction, kept.as_deref(), &collection.id, text)?,
            Kind::Calendar => {
                super::events::write_event(&transaction, kept.as_deref(), &collection.id, text)?
            }
        };
        transaction.execute(
            &format!(
                "UPDATE {} SET href = ?2, etag = ?3, dirty = 0 WHERE id = ?1",
                kind.items()
            ),
            params![id, href, etag],
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Takes out the item at `href` of `collection`, gone from its server;
    /// one changed here meanwhile is sent to it again as new.
    pub fn drop_remote(&self, collection: &Collection, href: &str) -> Done<()> {
        let kind = collection.kind;
        let transaction = self.database.unchecked_transaction()?;
        let kept: Option<(String, bool)> = transaction
            .query_row(
                &format!(
                    "SELECT id, dirty FROM {} WHERE {} = ?1 AND href = ?2",
                    kind.items(),
                    kind.owner()
                ),
                params![collection.id, href],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if let Some((id, true)) = &kept {
            transaction.execute(
                &format!(
                    "UPDATE {} SET href = NULL, etag = NULL WHERE id = ?1",
                    kind.items()
                ),
                params![id],
            )?;
        } else if let Some((id, false)) = kept {
            match kind {
                Kind::Book => {
                    let person = super::person_of(&transaction, &id)?;
                    transaction.execute("DELETE FROM entries WHERE id = ?1", params![id])?;
                    forget_if_empty(&transaction, person)?;
                }
                Kind::Calendar => {
                    transaction.execute("DELETE FROM events WHERE id = ?1", params![id])?;
                }
            }
        }
        transaction.commit()?;
        Ok(())
    }
}
