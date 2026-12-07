//! One collection: what its file says while locked, its items once
//! unlocked. The session collection lives in memory only.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use crate::{
    crypto::{self, KEY_LEN, Kdf, Sealed},
    format::{self, Contents, FormatError, Header, Item, MAX_ATTRIBUTES, MAX_SECRET, MAX_STRING},
    sys::Locked,
};

pub type Attributes = BTreeMap<String, String>;

#[derive(Debug, thiserror::Error)]
pub enum KeyringError {
    #[error("the keyring is locked")]
    Locked,
    #[error("no item {0}")]
    NoSuchItem(u32),
    #[error("{0} is over its bound")]
    TooLarge(&'static str),
    #[error("the password does not unlock the keyring")]
    WrongPassword,
    #[error("{}: {reason}", file.display())]
    Broken { file: PathBuf, reason: String },
    #[error("the keyring holds {} items already", format::MAX_ITEMS)]
    Full,
}

/// What a new item or a changed one is made of.
pub struct Draft {
    pub label: String,
    pub attributes: Attributes,
    pub content_type: String,
    pub secret: Sealed,
}

impl Draft {
    /// Holds it to the bounds a keyring file has.
    pub fn check(&self) -> Result<(), KeyringError> {
        check_label(&self.label)?;
        check_attributes(&self.attributes)?;
        if self.content_type.len() > MAX_STRING {
            return Err(KeyringError::TooLarge("the content type"));
        }
        if self.secret.len() > MAX_SECRET {
            return Err(KeyringError::TooLarge("the secret"));
        }
        Ok(())
    }
}

pub fn check_label(label: &str) -> Result<(), KeyringError> {
    if label.len() > MAX_STRING {
        return Err(KeyringError::TooLarge("the label"));
    }
    Ok(())
}

pub fn check_attributes(attributes: &Attributes) -> Result<(), KeyringError> {
    if attributes.len() > MAX_ATTRIBUTES {
        return Err(KeyringError::TooLarge("the number of attributes"));
    }
    if attributes
        .iter()
        .any(|(name, value)| name.len() > MAX_STRING || value.len() > MAX_STRING)
    {
        return Err(KeyringError::TooLarge("an attribute"));
    }
    Ok(())
}

/// A keyring unlocked: its master key and its items.
pub struct Opened {
    pub header: Header,
    pub master: Locked,
    pub contents: Contents,
}

/// Mutable state of an unlocked keyring, saved before a disk write so a failed
/// save can roll back in memory without duplicating the locked master key.
pub struct Snapshot {
    header: Header,
    contents: Contents,
}

pub struct Keyring {
    id: String,
    file: Option<PathBuf>,
    state: State,
}

enum State {
    Locked(Header),
    Open(Opened),
    Broken { label: String },
}

impl Keyring {
    /// The one at `file`, locked, as its header says. A file that does not
    /// read is kept in a broken state instead of discarded.
    pub fn load(id: String, file: PathBuf) -> Self {
        let state = match std::fs::read(&file)
            .map_err(|error| error.to_string())
            .and_then(|bytes| format::read_header(&bytes).map_err(|error| error.to_string()))
        {
            Ok((header, _)) => State::Locked(header),
            Err(reason) => {
                tracing::warn!("{}: {reason}", file.display());
                State::Broken { label: id.clone() }
            }
        };
        Self {
            id,
            file: Some(file),
            state,
        }
    }

    /// A new one sealed under `password`, unlocked. Not on disk until saved.
    pub fn create(
        id: String,
        file: PathBuf,
        label: String,
        password: &[u8],
    ) -> Result<Self, FormatError> {
        let master = Locked::from_slice(&crypto::random::<KEY_LEN>());
        let (salt, wrapped) = format::wrap(&master, password, Kdf::DEFAULT)?;
        Ok(Self::fresh(
            id,
            Some(file),
            label,
            master,
            Kdf::DEFAULT,
            salt,
            wrapped,
        ))
    }

    /// The session collection, which no file keeps.
    pub fn session() -> Self {
        let master = Locked::from_slice(&crypto::random::<KEY_LEN>());
        Self::fresh(
            "session".to_owned(),
            None,
            String::new(),
            master,
            Kdf::DEFAULT,
            [0; crypto::SALT_LEN],
            [0; KEY_LEN + crypto::SEAL_OVERHEAD],
        )
    }

    fn fresh(
        id: String,
        file: Option<PathBuf>,
        label: String,
        master: Locked,
        kdf: Kdf,
        salt: [u8; crypto::SALT_LEN],
        wrapped: [u8; KEY_LEN + crypto::SEAL_OVERHEAD],
    ) -> Self {
        let now = now();
        let header = Header {
            kdf,
            salt,
            wrapped,
            index_key: crypto::random(),
            label,
            created: now,
            modified: now,
            index: Vec::new(),
        };
        Self {
            id,
            file,
            state: State::Open(Opened {
                header,
                master,
                contents: Contents::default(),
            }),
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn file(&self) -> Option<&Path> {
        self.file.as_deref()
    }

    pub fn is_locked(&self) -> bool {
        !matches!(self.state, State::Open(_))
    }

    pub fn is_broken(&self) -> bool {
        matches!(self.state, State::Broken { .. })
    }

    fn header(&self) -> Option<&Header> {
        match &self.state {
            State::Locked(header) => Some(header),
            State::Open(opened) => Some(&opened.header),
            State::Broken { .. } => None,
        }
    }

    pub fn label(&self) -> &str {
        match &self.state {
            State::Broken { label, .. } => label,
            _ => self.header().map_or("", |header| &header.label),
        }
    }

    pub fn created(&self) -> u64 {
        self.header().map_or(0, |header| header.created)
    }

    pub fn modified(&self) -> u64 {
        self.header().map_or(0, |header| header.modified)
    }

    /// Every item, locked or not.
    pub fn item_ids(&self) -> Vec<u32> {
        match &self.state {
            State::Locked(header) => header.index.iter().map(|entry| entry.id).collect(),
            State::Open(opened) => opened.contents.items.iter().map(|item| item.id).collect(),
            State::Broken { .. } => Vec::new(),
        }
    }

    /// An item of an unlocked keyring.
    pub fn item(&self, id: u32) -> Option<&Item> {
        self.opened()?
            .contents
            .items
            .iter()
            .find(|item| item.id == id)
    }

    fn opened(&self) -> Option<&Opened> {
        match &self.state {
            State::Open(opened) => Some(opened),
            _ => None,
        }
    }

    fn opened_mut(&mut self) -> Result<&mut Opened, KeyringError> {
        match &mut self.state {
            State::Open(opened) => Ok(opened),
            _ => Err(KeyringError::Locked),
        }
    }

    /// The items whose attributes include all of `wanted`.
    pub fn search(&self, wanted: &Attributes) -> Vec<u32> {
        match &self.state {
            State::Locked(header) => {
                let digests = format::digests(&header.index_key, wanted);
                header
                    .index
                    .iter()
                    .filter(|entry| format::index_matches(&entry.digests, &digests))
                    .map(|entry| entry.id)
                    .collect()
            }
            State::Open(opened) => opened
                .contents
                .items
                .iter()
                .filter(|item| matches(&item.attributes, wanted))
                .map(|item| item.id)
                .collect(),
            State::Broken { .. } => Vec::new(),
        }
    }

    /// Whether item `id` has attribute `key` equal to `value` (works both
    /// locked and unlocked).
    pub fn item_matches(&self, id: u32, key: &str, value: &str) -> bool {
        match &self.state {
            State::Locked(header) => {
                let wanted = BTreeMap::from([(key.to_owned(), value.to_owned())]);
                let digests = format::digests(&header.index_key, &wanted);
                header
                    .index
                    .iter()
                    .find(|entry| entry.id == id)
                    .is_some_and(|entry| format::index_matches(&entry.digests, &digests))
            }
            State::Open(opened) => opened
                .contents
                .items
                .iter()
                .find(|item| item.id == id)
                .is_some_and(|item| item.attributes.get(key).map(String::as_str) == Some(value)),
            State::Broken { .. } => false,
        }
    }

    /// Adds `draft`, or with `replace` puts it in place of an item with the
    /// same attributes. The item's id, and whether it is a new one.
    pub fn create_item(
        &mut self,
        draft: Draft,
        replace: bool,
    ) -> Result<(u32, bool), KeyringError> {
        draft.check()?;
        let kept = self.file.is_some();
        let opened = self.opened_mut()?;
        let now = now();
        let contents = &mut opened.contents;
        if replace
            && let Some(at) = contents
                .items
                .iter()
                .position(|item| item.attributes == draft.attributes)
        {
            let item = &contents.items[at];
            let replaced = Item {
                id: item.id,
                label: draft.label,
                created: item.created,
                modified: now,
                attributes: draft.attributes,
                content_type: draft.content_type,
                secret: draft.secret,
            };
            let before = std::mem::replace(&mut contents.items[at], replaced);
            if let Err(error) = check_room(kept, &opened.header.label, contents) {
                contents.items[at] = before;
                return Err(error);
            }
            opened.header.modified = now;
            return Ok((before.id, false));
        }
        if contents.items.len() >= format::MAX_ITEMS || contents.next_id == u32::MAX {
            return Err(KeyringError::Full);
        }
        let id = contents.next_id;
        contents.items.push(Item {
            id,
            label: draft.label,
            created: now,
            modified: now,
            attributes: draft.attributes,
            content_type: draft.content_type,
            secret: draft.secret,
        });
        if let Err(error) = check_room(kept, &opened.header.label, contents) {
            contents.items.pop();
            return Err(error);
        }
        contents.next_id += 1;
        opened.header.modified = now;
        Ok((id, true))
    }

    pub fn delete_item(&mut self, id: u32) -> Result<(), KeyringError> {
        let opened = self.opened_mut()?;
        let before = opened.contents.items.len();
        opened.contents.items.retain(|item| item.id != id);
        if opened.contents.items.len() == before {
            return Err(KeyringError::NoSuchItem(id));
        }
        opened.header.modified = now();
        Ok(())
    }

    /// Changes an item of an unlocked keyring with `change`.
    pub fn change_item(
        &mut self,
        id: u32,
        change: impl FnOnce(&mut Item),
    ) -> Result<(), KeyringError> {
        let kept = self.file.is_some();
        let opened = self.opened_mut()?;
        let contents = &mut opened.contents;
        let at = contents
            .items
            .iter()
            .position(|item| item.id == id)
            .ok_or(KeyringError::NoSuchItem(id))?;
        let before = contents.items[at].clone();
        change(&mut contents.items[at]);
        if let Err(error) = check_room(kept, &opened.header.label, contents) {
            contents.items[at] = before;
            return Err(error);
        }
        let now = now();
        contents.items[at].modified = now;
        opened.header.modified = now;
        Ok(())
    }

    pub fn set_label(&mut self, label: String) -> Result<(), KeyringError> {
        check_label(&label)?;
        let kept = self.file.is_some();
        let opened = self.opened_mut()?;
        check_room(kept, &label, &opened.contents)?;
        opened.header.label = label;
        opened.header.modified = now();
        Ok(())
    }

    /// Takes in what `open` unlocked.
    pub fn unlocked(&mut self, opened: Opened) {
        self.state = State::Open(opened);
    }

    pub fn lock(&mut self) {
        if let State::Open(opened) = &self.state {
            let header = Header {
                index: index(&opened.header.index_key, &opened.contents),
                ..opened.header.clone()
            };
            self.state = State::Locked(header);
        }
    }

    /// Wraps the master key as `format::wrap` did under a new password.
    pub fn set_wrapping(
        &mut self,
        kdf: Kdf,
        salt: [u8; crypto::SALT_LEN],
        wrapped: [u8; KEY_LEN + crypto::SEAL_OVERHEAD],
    ) -> Result<(), KeyringError> {
        let opened = self.opened_mut()?;
        opened.header.kdf = kdf;
        opened.header.salt = salt;
        opened.header.wrapped = wrapped;
        Ok(())
    }

    /// The keyring as its file should hold it, when it has a file and is
    /// unlocked.
    pub fn encode(&self) -> Option<Vec<u8>> {
        self.file.as_ref()?;
        let opened = self.opened()?;
        Some(format::write(
            &opened.header,
            &opened.master,
            &opened.contents,
        ))
    }

    /// The header and master key, to check a file written from `encode`.
    pub fn master(&self) -> Option<&Locked> {
        self.opened().map(|opened| &opened.master)
    }

    pub fn snapshot(&self) -> Option<Snapshot> {
        self.opened().map(|opened| Snapshot {
            header: opened.header.clone(),
            contents: opened.contents.clone(),
        })
    }

    pub fn restore(&mut self, snapshot: Snapshot) {
        if let State::Open(opened) = &mut self.state {
            opened.header = snapshot.header;
            opened.contents = snapshot.contents;
        }
    }
}

/// Unlocks the keyring file at `file` with `password`: slow, by design, so
/// it is done away from the bus. A file whose costs are below the defaults
/// is wrapped again with them.
pub fn open(file: &Path, password: &[u8]) -> Result<(Opened, bool), KeyringError> {
    let broken = |reason: String| KeyringError::Broken {
        file: file.to_owned(),
        reason,
    };
    let bytes = std::fs::read(file).map_err(|error| broken(error.to_string()))?;
    let (header, _) = format::read_header(&bytes).map_err(|error| broken(error.to_string()))?;
    let master = match format::unwrap(&header, password) {
        Ok(master) => master,
        Err(FormatError::WrongPassword) => return Err(KeyringError::WrongPassword),
        Err(error) => return Err(broken(error.to_string())),
    };
    let (header, contents) =
        format::read_contents(&bytes, &master).map_err(|error| broken(error.to_string()))?;
    let weak = header.kdf.is_weak();
    let mut opened = Opened {
        header,
        master,
        contents,
    };
    if weak {
        let (salt, wrapped) = format::wrap(&opened.master, password, Kdf::DEFAULT)
            .map_err(|error| broken(error.to_string()))?;
        opened.header.kdf = Kdf::DEFAULT;
        opened.header.salt = salt;
        opened.header.wrapped = wrapped;
    }
    Ok((opened, weak))
}

/// Holds a keyring kept in a file to what the file can hold, so that it
/// always reads back; the session collection is kept in memory only.
fn check_room(kept: bool, label: &str, contents: &Contents) -> Result<(), KeyringError> {
    if kept && format::file_len(label, contents) > format::MAX_FILE {
        return Err(KeyringError::TooLarge("the keyring"));
    }
    Ok(())
}

fn index(index_key: &[u8; KEY_LEN], contents: &Contents) -> Vec<format::IndexEntry> {
    contents
        .items
        .iter()
        .map(|item| format::IndexEntry {
            id: item.id,
            digests: format::digests(index_key, &item.attributes),
        })
        .collect()
}

pub fn matches(attributes: &Attributes, wanted: &Attributes) -> bool {
    wanted
        .iter()
        .all(|(name, value)| attributes.get(name) == Some(value))
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kept() -> Keyring {
        Keyring::fresh(
            "login".to_owned(),
            Some(PathBuf::from("/nonexistent/login.keyring")),
            "Login".to_owned(),
            Locked::from_slice(&[1; KEY_LEN]),
            Kdf::DEFAULT,
            [0; crypto::SALT_LEN],
            [0; KEY_LEN + crypto::SEAL_OVERHEAD],
        )
    }

    /// About 13 MiB, every part within its own bound: four fit in a file,
    /// a fifth does not.
    fn large(number: usize) -> Draft {
        let mut attributes: Attributes = (0..210)
            .map(|filler| (format!("filler{filler}"), "v".repeat(MAX_STRING)))
            .collect();
        attributes.insert("number".to_owned(), number.to_string());
        Draft {
            label: "Large".to_owned(),
            attributes,
            content_type: "text/plain".to_owned(),
            secret: Sealed::new(b"x"),
        }
    }

    fn small(number: usize) -> Draft {
        Draft {
            label: "Small".to_owned(),
            attributes: Attributes::from([("small".to_owned(), number.to_string())]),
            content_type: "text/plain".to_owned(),
            secret: Sealed::new(b"x"),
        }
    }

    fn file_len(keyring: &Keyring) -> usize {
        let opened = keyring.opened().unwrap();
        format::file_len(&opened.header.label, &opened.contents)
    }

    #[test]
    fn an_item_the_file_has_no_room_for_is_refused_and_the_rest_kept() {
        let mut keyring = kept();
        for number in 0..4 {
            keyring.create_item(large(number), false).unwrap();
        }
        let before = (keyring.item_ids(), file_len(&keyring));
        assert!(matches!(
            keyring.create_item(large(4), false),
            Err(KeyringError::TooLarge(_))
        ));
        assert_eq!((keyring.item_ids(), file_len(&keyring)), before);
        assert!(before.1 <= format::MAX_FILE);
        let (id, new) = keyring.create_item(small(0), false).unwrap();
        assert!(new);
        assert!(!before.0.contains(&id));
    }

    #[test]
    fn a_change_the_file_has_no_room_for_leaves_the_item_as_it_was() {
        let mut keyring = kept();
        let (id, _) = keyring.create_item(small(0), false).unwrap();
        for number in 0..4 {
            keyring.create_item(large(number), false).unwrap();
        }
        let grown = large(9).attributes;
        assert!(matches!(
            keyring.change_item(id, |item| item.attributes = grown),
            Err(KeyringError::TooLarge(_))
        ));
        assert_eq!(keyring.item(id).unwrap().attributes, small(0).attributes);
    }

    #[test]
    fn the_session_collection_kept_in_memory_has_no_such_bound() {
        let mut keyring = Keyring::session();
        for number in 0..5 {
            keyring.create_item(large(number), false).unwrap();
        }
        assert!(file_len(&keyring) > format::MAX_FILE);
    }
}
