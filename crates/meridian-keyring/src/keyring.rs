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

pub struct Keyring {
    id: String,
    file: Option<PathBuf>,
    state: State,
}

enum State {
    Locked(Header),
    Open(Opened),
    Broken {
        label: String,
        reason: String,
    },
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
                State::Broken {
                    label: id.clone(),
                    reason,
                }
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

    /// Adds `draft`, or with `replace` puts it in place of an item with the
    /// same attributes. The item's id, and whether it is a new one.
    pub fn create_item(
        &mut self,
        draft: Draft,
        replace: bool,
    ) -> Result<(u32, bool), KeyringError> {
        draft.check()?;
        let opened = self.opened_mut()?;
        let now = now();
        let contents = &mut opened.contents;
        if replace
            && let Some(item) = contents
                .items
                .iter_mut()
                .find(|item| item.attributes == draft.attributes)
        {
            item.label = draft.label;
            item.content_type = draft.content_type;
            item.secret = draft.secret;
            item.modified = now;
            opened.header.modified = now;
            return Ok((item.id, false));
        }
        if contents.items.len() >= format::MAX_ITEMS || contents.next_id == u32::MAX {
            return Err(KeyringError::Full);
        }
        let id = contents.next_id;
        contents.next_id += 1;
        contents.items.push(Item {
            id,
            label: draft.label,
            created: now,
            modified: now,
            attributes: draft.attributes,
            content_type: draft.content_type,
            secret: draft.secret,
        });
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
        let opened = self.opened_mut()?;
        let item = opened
            .contents
            .items
            .iter_mut()
            .find(|item| item.id == id)
            .ok_or(KeyringError::NoSuchItem(id))?;
        change(item);
        let now = now();
        item.modified = now;
        opened.header.modified = now;
        Ok(())
    }

    pub fn set_label(&mut self, label: String) -> Result<(), KeyringError> {
        check_label(&label)?;
        let opened = self.opened_mut()?;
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

    /// Why the file did not read, for a broken keyring.
    pub fn broken_reason(&self) -> Option<&str> {
        match &self.state {
            State::Broken { reason, .. } => Some(reason),
            _ => None,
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
