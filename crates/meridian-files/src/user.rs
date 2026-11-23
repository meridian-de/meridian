//! The user's folders: the home folder, the folders for data, settings
//! and caches, and those for documents, downloads, pictures and the like
//! as `user-dirs.dirs` names them.

use std::{
    fs,
    path::{Path, PathBuf},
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

/// The home folder, as the session's environment has it.
pub fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|home| home.is_absolute())
        .unwrap_or_else(|| PathBuf::from("/"))
}

fn base(variable: &str, fallback: &str) -> PathBuf {
    std::env::var_os(variable)
        .map(PathBuf::from)
        .filter(|folder| folder.is_absolute())
        .unwrap_or_else(|| home().join(fallback))
}

pub fn data_home() -> PathBuf {
    base("XDG_DATA_HOME", ".local/share")
}

pub fn config_home() -> PathBuf {
    base("XDG_CONFIG_HOME", ".config")
}

pub fn cache_home() -> PathBuf {
    base("XDG_CACHE_HOME", ".cache")
}

/// Where the user's `folder` is, if they have one.
pub fn folder(folder: Folder) -> Option<PathBuf> {
    let named = fs::read_to_string(config_home().join("user-dirs.dirs")).unwrap_or_default();
    folder_in(&named, folder, &home())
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
    let home = home();
    if path == home {
        return Some("user-home");
    }
    let named = fs::read_to_string(config_home().join("user-dirs.dirs")).unwrap_or_default();
    Folder::ALL
        .into_iter()
        .find(|known| folder_in(&named, *known, &home).as_deref() == Some(path))
        .map(Folder::icon)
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
}
