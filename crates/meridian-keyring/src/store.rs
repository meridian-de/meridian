//! Where keyrings are kept: `$XDG_DATA_HOME/meridian/keyrings`, a file each,
//! with the aliases beside them. One daemon at a time holds the directory.

use std::{
    fmt::Write as _,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

use rustix::fs::{FlockOperation, flock};

use crate::{format, keyring::Keyring};

const EXTENSION: &str = "keyring";
const ALIASES: &str = "aliases";

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("cannot make {}: {source}", path.display())]
    Directory {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("another keyring daemon holds {}", .0.display())]
    Held(PathBuf),
}

pub struct Store {
    directory: PathBuf,
    _lock: File,
}

impl Store {
    pub fn default_directory() -> PathBuf {
        glib::user_data_dir().join("meridian").join("keyrings")
    }

    /// Takes `directory` for this process, making it if need be.
    pub fn open(directory: &Path) -> Result<Self, StoreError> {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(directory)
            .map_err(|source| StoreError::Directory {
                path: directory.to_owned(),
                source,
            })?;
        // A directory made by someone else keeps the mode they gave it.
        fs::set_permissions(directory, fs::Permissions::from_mode(0o700)).map_err(|source| {
            StoreError::Directory {
                path: directory.to_owned(),
                source,
            }
        })?;
        let lock = File::open(directory).map_err(|source| StoreError::Directory {
            path: directory.to_owned(),
            source,
        })?;
        flock(&lock, FlockOperation::NonBlockingLockExclusive)
            .map_err(|_| StoreError::Held(directory.to_owned()))?;
        Ok(Self {
            directory: directory.to_owned(),
            _lock: lock,
        })
    }

    pub fn path(&self, id: &str) -> PathBuf {
        self.directory.join(format!("{id}.{EXTENSION}"))
    }

    /// Every keyring file there, locked.
    pub fn load(&self) -> Vec<Keyring> {
        let Ok(listing) = fs::read_dir(&self.directory) else {
            return Vec::new();
        };
        let mut keyrings: Vec<Keyring> = listing
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let path = entry.path();
                let id = path
                    .file_name()?
                    .to_str()?
                    .strip_suffix(&format!(".{EXTENSION}"))?
                    .to_owned();
                is_id(&id).then(|| Keyring::load(id, path))
            })
            .collect();
        keyrings.sort_by(|one, other| one.id().cmp(other.id()));
        keyrings
    }

    /// An id for a keyring labeled `label` that no file has.
    pub fn fresh_id(&self, label: &str, taken: impl Fn(&str) -> bool) -> String {
        let mut base: String = label
            .chars()
            .map(|character| {
                if character.is_ascii_alphanumeric() {
                    character.to_ascii_lowercase()
                } else {
                    '_'
                }
            })
            .take(32)
            .collect();
        if base.is_empty() || base == "session" {
            "keyring".clone_into(&mut base);
        }
        let free = |id: &str| !taken(id) && !self.path(id).exists() && id != "session";
        if free(&base) {
            return base;
        }
        (2..u32::MAX)
            .map(|number| format!("{base}_{number}"))
            .find(|id| free(id))
            .expect("some number is free")
    }

    /// Writes `keyring`'s file so that a crash at any point leaves the old
    /// one or the new one whole: a temporary file, synced, checked, then
    /// renamed over. The old one is kept as `.old` until the new one reads
    /// back. A broken keyring is never written.
    pub fn save(&self, keyring: &Keyring) -> io::Result<()> {
        if keyring.is_broken() {
            return Err(io::Error::other(format!(
                "{} does not read, so it is left as it is",
                keyring.id()
            )));
        }
        let (Some(bytes), Some(master), Some(path)) =
            (keyring.encode(), keyring.master(), keyring.file())
        else {
            return Ok(());
        };
        let temporary = path.with_extension(format!("{EXTENSION}.new"));
        let old = path.with_extension(format!("{EXTENSION}.old"));
        write_synced(&temporary, &bytes)?;
        let check = |file: &Path| -> io::Result<()> {
            let read = fs::read(file)?;
            if read != bytes || format::read_contents(&read, master).is_err() {
                return Err(io::Error::other(format!(
                    "{} did not read back as written",
                    file.display()
                )));
            }
            Ok(())
        };
        if let Err(error) = check(&temporary) {
            let _ = fs::remove_file(&temporary);
            return Err(error);
        }
        if path.exists() {
            let _ = fs::remove_file(&old);
            fs::hard_link(path, &old)?;
        }
        fs::rename(&temporary, path)?;
        sync_directory(&self.directory)?;
        check(path)?;
        if old.exists() {
            fs::remove_file(&old)?;
            sync_directory(&self.directory)?;
        }
        Ok(())
    }

    /// Moves `keyring`'s file aside, out of the store, keeping it:
    /// `<id>.keyring.old-<date>`.
    pub fn set_aside(&self, keyring: &Keyring) -> io::Result<PathBuf> {
        let Some(path) = keyring.file() else {
            return Err(io::Error::other("the session keyring has no file"));
        };
        let date = glib::DateTime::now_local()
            .and_then(|now| now.format("%Y-%m-%d"))
            .map_or_else(|_| "unknown".to_owned(), |date| date.to_string());
        let aside = (1..u32::MAX)
            .map(|number| {
                let suffix = if number == 1 {
                    format!("old-{date}")
                } else {
                    format!("old-{date}-{number}")
                };
                path.with_extension(format!("{EXTENSION}.{suffix}"))
            })
            .find(|aside| !aside.exists())
            .expect("some number is free");
        fs::rename(path, &aside)?;
        sync_directory(&self.directory)?;
        Ok(aside)
    }

    /// The aliases, as `name=id` lines say.
    pub fn aliases(&self) -> Vec<(String, String)> {
        let Ok(text) = fs::read_to_string(self.directory.join(ALIASES)) else {
            return Vec::new();
        };
        text.lines()
            .filter_map(|line| {
                let (name, id) = line.split_once('=')?;
                (is_alias(name) && is_id(id)).then(|| (name.to_owned(), id.to_owned()))
            })
            .collect()
    }

    pub fn save_aliases(&self, aliases: &[(String, String)]) -> io::Result<()> {
        let text = aliases.iter().fold(String::new(), |mut text, (name, id)| {
            let _ = writeln!(text, "{name}={id}");
            text
        });
        let path = self.directory.join(ALIASES);
        let temporary = self.directory.join(format!("{ALIASES}.new"));
        write_synced(&temporary, text.as_bytes())?;
        fs::rename(&temporary, path)?;
        sync_directory(&self.directory)
    }
}

/// Ids are what object paths and file names can both hold.
pub fn is_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

pub fn is_alias(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

fn write_synced(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

fn sync_directory(directory: &Path) -> io::Result<()> {
    File::open(directory)?.sync_all()
}
