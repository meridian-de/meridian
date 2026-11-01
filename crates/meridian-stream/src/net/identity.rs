//! Who this machine is and who it was paired with, kept as ssh keeps its keys:
//! a file of the user's alone. A key taken from it still needs the account's
//! password to connect.

use std::{
    fs,
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

use zeroize::Zeroizing;

use super::secure;

const KEY: usize = 32;

/// Which list a machine paired with goes on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Paired {
    /// PCs this machine may show.
    Pcs,
    /// Devices that may connect to this one.
    Devices,
}

impl Paired {
    fn directory(self) -> &'static str {
        match self {
            Self::Pcs => "pcs",
            Self::Devices => "devices",
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum IdentityError {
    #[error("{0} is not a key")]
    NotAKey(PathBuf),
    #[error("cannot read or write {0}: {1}")]
    Files(PathBuf, io::Error),
    #[error(transparent)]
    Secure(#[from] snow::Error),
    #[error("neither XDG_DATA_HOME nor HOME says where to keep the keys")]
    NoHome,
}

/// This machine's key, and where its lists are.
pub struct Identity {
    directory: PathBuf,
    pub private: Zeroizing<Vec<u8>>,
}

fn data_home() -> Result<PathBuf, IdentityError> {
    std::env::var_os("XDG_DATA_HOME")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|path| !path.is_empty())
                .map(|home| PathBuf::from(home).join(".local/share"))
        })
        .ok_or(IdentityError::NoHome)
}

fn make_private_directory(path: &Path) -> Result<(), IdentityError> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .map_err(|error| IdentityError::Files(path.to_owned(), error))
}

impl Identity {
    /// The key this machine has, made the first time.
    ///
    /// # Errors
    /// When it cannot be read or written.
    pub fn load() -> Result<Self, IdentityError> {
        let directory = data_home()?.join("meridian-stream");
        make_private_directory(&directory)?;
        let path = directory.join("identity");
        let private = match fs::read(&path) {
            Ok(bytes) => {
                let bytes = Zeroizing::new(bytes);
                if bytes.len() != KEY {
                    return Err(IdentityError::NotAKey(path));
                }
                bytes
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let made = secure::new_key()?;
                write_private(&path, &made)?;
                made
            }
            Err(error) => return Err(IdentityError::Files(path, error)),
        };
        Ok(Self { directory, private })
    }

    fn listed(&self, list: Paired, public: &[u8]) -> PathBuf {
        self.directory
            .join(list.directory())
            .join(hex::encode(public))
    }

    /// The name of a machine with this key, when it was paired with.
    pub fn name_of(&self, list: Paired, public: &[u8]) -> Option<String> {
        let told = fs::read(self.listed(list, public)).ok()?;
        Some(
            String::from_utf8_lossy(&told)
                .lines()
                .next()
                .unwrap_or_default()
                .to_owned(),
        )
    }

    /// Remembers a machine as paired with, by its key, the name it gave and
    /// the address it was reached at, if that is known.
    ///
    /// # Errors
    /// When it cannot be written.
    pub fn remember(
        &self,
        list: Paired,
        public: &[u8],
        name: &str,
        address: Option<&str>,
    ) -> Result<(), IdentityError> {
        make_private_directory(&self.directory.join(list.directory()))?;
        let told = format!("{name}\n{}", address.unwrap_or_default());
        write_private(&self.listed(list, public), told.as_bytes())
    }
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<(), IdentityError> {
    let failed = |error| IdentityError::Files(path.to_owned(), error);
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .map_err(failed)?;
    file.write_all(bytes).map_err(failed)
}
