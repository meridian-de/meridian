//! The user's folders: the home folder, the folders for data, settings
//! and caches, and those for documents, downloads, pictures and the like
//! as `user-dirs.dirs` names them.

use std::{
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
};

/// One of the user's folders `user-dirs.dirs` names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Folder {
    Desktop,
    Documents,
    Downloads,
    Music,
    Pictures,
    PublicShare,
    Templates,
    Videos,
}

impl Folder {
    const ALL: [Self; 8] = [
        Self::Desktop,
        Self::Documents,
        Self::Downloads,
        Self::Music,
        Self::Pictures,
        Self::PublicShare,
        Self::Templates,
        Self::Videos,
    ];

    fn index(self) -> usize {
        match self {
            Self::Desktop => 0,
            Self::Documents => 1,
            Self::Downloads => 2,
            Self::Music => 3,
            Self::Pictures => 4,
            Self::PublicShare => 5,
            Self::Templates => 6,
            Self::Videos => 7,
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::Desktop => "XDG_DESKTOP_DIR",
            Self::Documents => "XDG_DOCUMENTS_DIR",
            Self::Downloads => "XDG_DOWNLOAD_DIR",
            Self::Music => "XDG_MUSIC_DIR",
            Self::Pictures => "XDG_PICTURES_DIR",
            Self::PublicShare => "XDG_PUBLICSHARE_DIR",
            Self::Templates => "XDG_TEMPLATES_DIR",
            Self::Videos => "XDG_VIDEOS_DIR",
        }
    }

    /// Its icon in the icon theme.
    pub fn icon(self) -> &'static str {
        match self {
            Self::Desktop => "user-desktop",
            Self::Documents => "folder-documents",
            Self::Downloads => "folder-download",
            Self::Music => "folder-music",
            Self::Pictures => "folder-pictures",
            Self::PublicShare => "folder-publicshare",
            Self::Templates => "folder-templates",
            Self::Videos => "folder-videos",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct FileStamp {
    dev: u64,
    ino: u64,
    mtime: (i64, i64),
    ctime: (i64, i64),
    len: u64,
}

struct CachedDirs {
    config: PathBuf,
    home: PathBuf,
    stamp: Option<FileStamp>,
    folders: [Option<PathBuf>; 8],
}

static CACHE: Mutex<Option<CachedDirs>> = Mutex::new(None);

fn file_stamp(path: &Path) -> Option<FileStamp> {
    let meta = fs::metadata(path).ok()?;
    Some(FileStamp {
        dev: meta.dev(),
        ino: meta.ino(),
        mtime: (meta.mtime(), meta.mtime_nsec()),
        ctime: (meta.ctime(), meta.ctime_nsec()),
        len: meta.len(),
    })
}

fn with_cached_reader<R>(
    config: &Path,
    home: &Path,
    read: impl FnOnce(&Path) -> String,
    f: impl FnOnce(&[Option<PathBuf>; 8]) -> R,
) -> R {
    let stamp = file_stamp(config);
    let mut cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    let fresh = cache.as_ref().is_some_and(|cached| {
        cached.config == config && cached.home == home && cached.stamp == stamp
    });
    if !fresh {
        let named = read(config);
        let folders = Folder::ALL.map(|folder| folder_in(&named, folder, home));
        *cache = Some(CachedDirs {
            config: config.to_path_buf(),
            home: home.to_path_buf(),
            stamp,
            folders,
        });
    }
    f(&cache.as_ref().expect("populated above").folders)
}

fn with_cached<R>(config: &Path, home: &Path, f: impl FnOnce(&[Option<PathBuf>; 8]) -> R) -> R {
    with_cached_reader(
        config,
        home,
        |path| fs::read_to_string(path).unwrap_or_default(),
        f,
    )
}

/// Where the user's `folder` is, if they have one.
pub fn folder(folder: Folder) -> Option<PathBuf> {
    let config = meridian_dirs::config_home().join("user-dirs.dirs");
    let home = meridian_dirs::home();
    with_cached(&config, &home, |folders| folders[folder.index()].clone())
}

fn folder_in(named: &str, folder: Folder, home: &Path) -> Option<PathBuf> {
    let value = named.lines().find_map(|line| {
        let (key, value) = line.trim().split_once('=')?;
        (key.trim() == folder.key()).then(|| unquote(value.trim()))
    });
    let path = value.and_then(|value| {
        if let Some(rest) = value.strip_prefix("$HOME") {
            Some(home.join(rest.trim_start_matches('/')))
        } else {
            value.starts_with('/').then(|| PathBuf::from(value))
        }
    });
    path.or_else(|| (folder == Folder::Desktop).then(|| home.join("Desktop")))
}

fn unquote(value: &str) -> String {
    let inner = value
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
        .unwrap_or(value);
    let mut unquoted = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(char) = chars.next() {
        if char == '\\'
            && let Some(escaped) = chars.next()
        {
            unquoted.push(escaped);
        } else {
            unquoted.push(char);
        }
    }
    unquoted
}

/// The icon of `path` when it is the home folder or one of the user's
/// folders.
pub fn icon_of(path: &Path) -> Option<&'static str> {
    let home = meridian_dirs::home();
    if path == home {
        return Some("user-home");
    }
    let config = meridian_dirs::config_home().join("user-dirs.dirs");
    with_cached(&config, &home, |folders| {
        Folder::ALL
            .into_iter()
            .find(|known| folders[known.index()].as_deref() == Some(path))
            .map(Folder::icon)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_user_s_folders_are_read_as_the_shell_would_their_names() {
        let named = r#"# written by xdg-user-dirs-update
XDG_DOWNLOAD_DIR="$HOME/Down loads"
XDG_MUSIC_DIR="/srv/music"
XDG_PICTURES_DIR="$HOME/My \"Pictures\""
XDG_TEMPLATES_DIR="$HOME/"
XDG_VIDEOS_DIR="Videos"
"#;
        let home = Path::new("/home/someone");
        let at = |folder| folder_in(named, folder, home);
        assert_eq!(at(Folder::Downloads), Some(home.join("Down loads")));
        assert_eq!(at(Folder::Music), Some(PathBuf::from("/srv/music")));
        assert_eq!(at(Folder::Pictures), Some(home.join("My \"Pictures\"")));
        assert_eq!(at(Folder::Templates), Some(home.to_owned()));
        assert_eq!(at(Folder::Videos), None);
        assert_eq!(at(Folder::Documents), None);
        assert_eq!(at(Folder::Desktop), Some(home.join("Desktop")));
    }

    #[test]
    fn user_dirs_cache_reuses_entries_and_invalidates_on_file_change() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("user-dirs.dirs");
        let home = dir.path().join("home");
        fs::write(&config, "XDG_DOWNLOAD_DIR=\"$HOME/Downloads\"\n").unwrap();

        let reads = std::cell::Cell::new(0_usize);
        let read = |path: &Path| {
            reads.set(reads.get() + 1);
            fs::read_to_string(path).unwrap_or_default()
        };

        let first = with_cached_reader(&config, &home, read, |f| {
            f[Folder::Downloads.index()].clone()
        });
        let cached = with_cached_reader(&config, &home, read, |f| {
            f[Folder::Downloads.index()].clone()
        });
        assert_eq!(first, Some(home.join("Downloads")));
        assert_eq!(cached, first);
        assert_eq!(reads.get(), 1, "unchanged file must be served from cache");

        // Atomic replacement with identical byte length still changes inode and invalidates.
        let replacement = dir.path().join("user-dirs.dirs.new");
        fs::write(&replacement, "XDG_DOWNLOAD_DIR=\"$HOME/Grabbed00\"\n").unwrap();
        fs::rename(&replacement, &config).unwrap();

        let updated = with_cached_reader(&config, &home, read, |f| {
            f[Folder::Downloads.index()].clone()
        });
        assert_eq!(updated, Some(home.join("Grabbed00")));
        assert_eq!(reads.get(), 2, "replaced file must invalidate cached entry");
    }
}
