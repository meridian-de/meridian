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

const NAME_LENGTH: usize = 64;

/// A name as another machine gave it, fit to show and to keep line by line.
pub fn clean_name(name: &str) -> String {
    name.chars()
        .filter(|character| !character.is_control())
        .take(NAME_LENGTH)
        .collect()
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

    /// The machines paired with, by name.
    pub fn machines(&self, list: Paired) -> Vec<Machine> {
        let Ok(listing) = fs::read_dir(self.directory.join(list.directory())) else {
            return Vec::new();
        };
        let mut machines: Vec<Machine> = listing
            .filter_map(Result::ok)
            .filter_map(|entry| Machine::read(entry.path()))
            .collect();
        machines.sort_by_cached_key(|machine| machine.name.to_lowercase());
        machines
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
        let told = format!("{}\n{}", clean_name(name), address.unwrap_or_default());
        write_private(&self.listed(list, public), told.as_bytes())
    }
}

/// A machine paired with, as its file says: its name, then its address and the
/// choices made for it, a line each.
#[derive(Debug, Clone)]
pub struct Machine {
    pub file: PathBuf,
    pub name: String,
    pub address: String,
    /// As `connect --size` calls it, or nothing for the first choice.
    pub size: String,
    pub millihertz: Option<u32>,
}

impl Machine {
    fn read(file: PathBuf) -> Option<Self> {
        let told = fs::read(&file).ok()?;
        let told = String::from_utf8_lossy(&told);
        let mut lines = told.lines();
        let mut line = || lines.next().unwrap_or_default().to_owned();
        let (name, address, size, millihertz) = (line(), line(), line(), line());
        Some(Self {
            file,
            name,
            address,
            size,
            millihertz: millihertz.parse().ok(),
        })
    }

    /// Keeps what was chosen, for next time.
    pub fn keep_choices(&mut self, size: &str, millihertz: Option<u32>) {
        size.clone_into(&mut self.size);
        self.millihertz = millihertz;
        let told = format!(
            "{}\n{}\n{}\n{}",
            self.name,
            self.address,
            self.size,
            millihertz.map_or_else(String::new, |rate| rate.to_string()),
        );
        if let Err(error) = write_private(&self.file, told.as_bytes()) {
            tracing::warn!("what was chosen for {} is not kept: {error}", self.name);
        }
    }

    pub fn forget(&self) {
        if let Err(error) = fs::remove_file(&self.file) {
            tracing::warn!("cannot forget {}: {error}", self.name);
        }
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
