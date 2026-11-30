//! The machines a stream is paired with, kept as ssh keeps its keys: a file
//! for each, the user's alone, named by the machine's key in hex. It holds
//! the name the machine gave, where it was reached, and what was chosen for
//! it, a line each.

use std::{
    fs,
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

const NAME_LENGTH: usize = 64;

/// Which list a machine paired with goes on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum List {
    /// PCs this machine may show.
    Pcs,
    /// Devices that may connect to this one.
    Devices,
}

impl List {
    fn directory(self) -> &'static str {
        match self {
            Self::Pcs => "pcs",
            Self::Devices => "devices",
        }
    }
}

/// How large the pictures of a PC are against the panel they are shown on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Size {
    /// The largest both machines keep up with, found at each connect.
    #[default]
    Automatic,
    Native,
    ThreeQuarters,
    Half,
}

/// Why a size or quality flag could not be parsed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ParseError {
    #[error("{0} is none of auto, native, 3/4 and half")]
    Size(String),
    #[error("{0} is none of auto, sharper and faster")]
    Quality(String),
}

impl Size {
    pub const ALL: [Self; 4] = [
        Self::Automatic,
        Self::Native,
        Self::ThreeQuarters,
        Self::Half,
    ];

    /// As `meridian-stream connect --size` takes it.
    pub fn as_arg(self) -> &'static str {
        match self {
            Self::Automatic => "auto",
            Self::Native => "native",
            Self::ThreeQuarters => "3/4",
            Self::Half => "1/2",
        }
    }

    /// The parts of the panel to try for it, the largest first, the layout
    /// kept as the scale follows.
    pub fn parts(self) -> &'static [(u32, u32)] {
        match self {
            Self::Automatic => &[(1, 1), (3, 4), (1, 2)],
            Self::Native => &[(1, 1)],
            Self::ThreeQuarters => &[(3, 4)],
            Self::Half => &[(1, 2)],
        }
    }

    /// # Errors
    /// When it is none of the sizes, saying so.
    pub fn parse(said: &str) -> Result<Self, ParseError> {
        match said {
            "" | "auto" | "automatic" => Ok(Self::Automatic),
            "native" => Ok(Self::Native),
            "3/4" | "three-quarters" => Ok(Self::ThreeQuarters),
            "1/2" | "half" => Ok(Self::Half),
            _ => Err(ParseError::Size(said.to_owned())),
        }
    }
}

/// How a PC's pictures are coded, of what its encoder offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Quality {
    /// Sharper, unless the pictures tried at connect say the encoder is then
    /// too slow for the size and rate chosen.
    #[default]
    Automatic,
    /// The best the encoder codes.
    Sharper,
    /// The quickest the encoder codes.
    Faster,
}

impl Quality {
    /// As `meridian-stream connect --quality` takes it.
    pub fn as_arg(self) -> &'static str {
        match self {
            Self::Automatic => "auto",
            Self::Sharper => "sharper",
            Self::Faster => "faster",
        }
    }

    /// # Errors
    /// When it is none of the qualities, saying so.
    pub fn parse(said: &str) -> Result<Self, ParseError> {
        match said {
            "" | "auto" | "automatic" => Ok(Self::Automatic),
            "sharper" => Ok(Self::Sharper),
            "faster" => Ok(Self::Faster),
            _ => Err(ParseError::Quality(said.to_owned())),
        }
    }
}

/// A machine paired with, as its file says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Machine {
    pub file: PathBuf,
    pub name: String,
    /// Where it was reached at pairing; empty for a device, which reaches
    /// this machine itself.
    pub address: String,
    pub size: Size,
    /// Refreshes a second, in thousandths; none to follow the panel's.
    pub millihertz: Option<u32>,
    pub quality: Quality,
    /// Whether the PC's encoder had sharper and faster pictures to choose
    /// from at the last connect; none before the first.
    pub qualities: Option<bool>,
}

/// Where the lists are kept: under the user's data directory.
pub fn directory() -> Option<PathBuf> {
    std::env::var_os("XDG_DATA_HOME")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|path| !path.is_empty())
                .map(|home| PathBuf::from(home).join(".local/share"))
        })
        .map(|data| data.join("meridian-stream"))
}

/// A side of a part of the panel, in pixels: even, as coders work on blocks.
pub fn part_of(side: u32, (over, under): (u32, u32)) -> u32 {
    (side * over / under) & !1
}

/// A name as another machine gave it, fit to show and to keep line by line.
pub fn clean_name(name: &str) -> String {
    name.chars()
        .filter(|character| !character.is_control())
        .take(NAME_LENGTH)
        .collect()
}

/// The machines on a list kept in `directory`, by name.
pub fn machines_in(directory: &Path, list: List) -> Vec<Machine> {
    let Ok(listing) = fs::read_dir(directory.join(list.directory())) else {
        return Vec::new();
    };
    let mut machines: Vec<Machine> = listing
        .filter_map(Result::ok)
        .filter_map(|entry| Machine::read(entry.path()))
        .collect();
    machines.sort_by_cached_key(|machine| machine.name.to_lowercase());
    machines
}

/// The machines on a list, by name.
pub fn machines(list: List) -> Vec<Machine> {
    directory().map_or_else(Vec::new, |directory| machines_in(&directory, list))
}

/// The file of the machine with a key, on a list kept in `directory`.
pub fn file_of(directory: &Path, list: List, key: &str) -> PathBuf {
    directory.join(list.directory()).join(key)
}

/// Makes a directory only its owner can enter, and those above it.
///
/// # Errors
/// When it cannot be made.
pub fn make_private_directory(path: &Path) -> io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
}

/// Writes a file only its owner can read, whole.
///
/// # Errors
/// When it cannot be written.
pub fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(bytes)
}

impl Machine {
    /// A machine just paired with, by its file, the name it gave and where it
    /// was reached, with nothing chosen for it yet.
    pub fn new(file: PathBuf, name: &str, address: &str) -> Self {
        Self {
            file,
            name: clean_name(name),
            address: address.to_owned(),
            size: Size::Automatic,
            millihertz: None,
            quality: Quality::Automatic,
            qualities: None,
        }
    }

    /// The machine a file tells of, if it can be read.
    pub fn read(file: PathBuf) -> Option<Self> {
        let told = fs::read(&file).ok()?;
        let told = String::from_utf8_lossy(&told);
        let mut lines = told.lines();
        let mut line = || lines.next().unwrap_or_default().to_owned();
        let (name, address, size, millihertz, quality, qualities) =
            (line(), line(), line(), line(), line(), line());
        Some(Self {
            file,
            name,
            address,
            size: Size::parse(&size).unwrap_or_default(),
            millihertz: millihertz.parse().ok(),
            quality: Quality::parse(&quality).unwrap_or_default(),
            qualities: match qualities.as_str() {
                "1" => Some(false),
                "2" => Some(true),
                _ => None,
            },
        })
    }

    /// Its key, in hex, as its file is named.
    pub fn key(&self) -> &str {
        self.file
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
    }

    /// Writes it as it is now.
    ///
    /// # Errors
    /// When its file cannot be written.
    pub fn keep(&self) -> io::Result<()> {
        if let Some(directory) = self.file.parent() {
            make_private_directory(directory)?;
        }
        let told = format!(
            "{}\n{}\n{}\n{}\n{}\n{}",
            self.name,
            self.address,
            self.size.as_arg(),
            self.millihertz
                .map_or_else(String::new, |rate| rate.to_string()),
            self.quality.as_arg(),
            match self.qualities {
                None => "",
                Some(false) => "1",
                Some(true) => "2",
            },
        );
        write_private(&self.file, told.as_bytes())
    }

    /// Unpairs it.
    ///
    /// # Errors
    /// When its file cannot be removed.
    pub fn forget(&self) -> io::Result<()> {
        fs::remove_file(&self.file)
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn a_machine_kept_reads_back_as_it_was() {
        let directory = tempfile::tempdir().unwrap();
        let mut machine = Machine::new(
            file_of(directory.path(), List::Pcs, "ab12"),
            "Desk\u{7}top",
            "pc.lan",
        );
        machine.size = Size::ThreeQuarters;
        machine.millihertz = Some(90_000);
        machine.quality = Quality::Faster;
        machine.qualities = Some(true);
        machine.keep().unwrap();
        assert_eq!(machine.name, "Desktop");
        assert_eq!(machines_in(directory.path(), List::Pcs), [machine.clone()]);
        assert_eq!(machine.key(), "ab12");
        let mode = fs::metadata(&machine.file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn a_file_from_before_any_choice_reads_as_automatic() {
        let directory = tempfile::tempdir().unwrap();
        let file = file_of(directory.path(), List::Devices, "cd34");
        make_private_directory(file.parent().unwrap()).unwrap();
        fs::write(&file, "Tablet\n").unwrap();
        let machine = Machine::read(file).unwrap();
        assert_eq!(machine.name, "Tablet");
        assert_eq!(machine.size, Size::Automatic);
        assert_eq!(machine.quality, Quality::Automatic);
        assert_eq!((machine.millihertz, machine.qualities), (None, None));
    }

    #[test]
    fn automatic_goes_from_the_largest_down() {
        assert_eq!(Size::parse("auto").unwrap().parts()[0], (1, 1));
        assert_eq!(Size::parse("half").unwrap().parts(), &[(1, 2)]);
        assert!(Size::parse("huge").is_err());
    }

    #[test]
    fn parts_are_even() {
        assert_eq!(part_of(1921, (1, 1)), 1920);
        assert_eq!(part_of(1800, (3, 4)), 1350);
        assert_eq!(part_of(1438, (1, 2)), 718);
    }

    #[test]
    fn machines_come_by_name_whatever_their_case() {
        let directory = tempfile::tempdir().unwrap();
        for (key, name) in [("1", "zeta"), ("2", "Alpha"), ("3", "beta")] {
            Machine::new(file_of(directory.path(), List::Pcs, key), name, "")
                .keep()
                .unwrap();
        }
        let names: Vec<String> = machines_in(directory.path(), List::Pcs)
            .into_iter()
            .map(|machine| machine.name)
            .collect();
        assert_eq!(names, ["Alpha", "beta", "zeta"]);
    }
}
