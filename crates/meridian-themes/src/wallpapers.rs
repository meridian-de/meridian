//! The wallpapers to choose from, each a light picture and a dark one, which
//! may be the same: those installed for Meridian, listed in the XML files of
//! the meridian/wallpapers folders of the system's data, and the pictures
//! chosen by hand, copied into the backgrounds folder of the user's. Lists
//! other desktops install are not read: their pictures are added by hand.

use std::path::{Path, PathBuf};

use serde::Deserialize;

const LISTS: &str = "meridian/wallpapers";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wallpaper {
    pub name: String,
    /// URIs of the pictures.
    pub light: String,
    pub dark: String,
    /// A copy in the user's backgrounds folder, which Settings may delete.
    pub added: bool,
}

impl Wallpaper {
    pub fn single(uri: &str, added: bool) -> Self {
        let name = meridian_desktop::exec::path_of_uri(uri)
            .and_then(|path| path.file_name().map(|name| name.display().to_string()))
            .unwrap_or_default();
        Self {
            name,
            light: uri.to_owned(),
            dark: uri.to_owned(),
            added,
        }
    }
}

#[derive(Deserialize)]
struct List {
    #[serde(rename = "wallpaper", default)]
    wallpapers: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    #[serde(rename = "@deleted", default)]
    deleted: Option<String>,
    #[serde(default)]
    name: Vec<Name>,
    filename: Option<String>,
    #[serde(rename = "filename-dark")]
    filename_dark: Option<String>,
}

#[derive(Deserialize)]
struct Name {
    #[serde(rename = "@xml:lang")]
    lang: Option<String>,
    #[serde(rename = "$text", default)]
    text: String,
}

/// The wallpapers installed, in the order of the lists' names; those whose
/// pictures are missing, and slideshows, are left out.
pub fn installed() -> Vec<Wallpaper> {
    let mut wallpapers: Vec<Wallpaper> = Vec::new();
    for folder in meridian_dirs::data_dirs() {
        let Ok(entries) = std::fs::read_dir(folder.join(LISTS)) else {
            continue;
        };
        let mut lists: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|extension| extension == "xml"))
            .collect();
        lists.sort();
        for list in lists {
            let Ok(text) = std::fs::read_to_string(&list) else {
                continue;
            };
            for wallpaper in parse(&text) {
                if !wallpapers.contains(&wallpaper) {
                    wallpapers.push(wallpaper);
                }
            }
        }
    }
    wallpapers
}

fn parse(text: &str) -> Vec<Wallpaper> {
    let Ok(list) = quick_xml::de::from_str::<List>(text) else {
        return Vec::new();
    };
    let picture = |path: Option<String>| {
        let path = PathBuf::from(path?.trim());
        let shown = path.extension().is_some_and(|extension| extension != "xml") && path.exists();
        shown.then(|| meridian_desktop::exec::uri_of_path(&path))
    };
    list.wallpapers
        .into_iter()
        .filter(|entry| entry.deleted.as_deref() != Some("true"))
        .filter_map(|entry| {
            let light = picture(entry.filename)?;
            let dark = picture(entry.filename_dark).unwrap_or_else(|| light.clone());
            let name = entry
                .name
                .into_iter()
                .find(|name| name.lang.is_none())
                .map(|name| name.text)
                .unwrap_or_default();
            Some(Wallpaper {
                name,
                light,
                dark,
                added: false,
            })
        })
        .collect()
}

/// Where pictures added from Settings are copied.
pub fn added_folder() -> PathBuf {
    meridian_dirs::data_home().join("backgrounds")
}

/// The pictures added, the latest last.
pub fn added() -> Vec<Wallpaper> {
    let Ok(entries) = std::fs::read_dir(added_folder()) else {
        return Vec::new();
    };
    let types = meridian_desktop::mime::Database::load();
    let mut pictures: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .filter(|entry| {
            let name = entry.file_name();
            types
                .guess(Some(&name.to_string_lossy()), None)
                .starts_with("image/")
        })
        .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
        .collect();
    pictures.sort();
    pictures
        .into_iter()
        .map(|(_, path)| Wallpaper::single(&meridian_desktop::exec::uri_of_path(&path), true))
        .collect()
}

/// Why a picture could not be set as the wallpaper.
#[derive(Debug, thiserror::Error)]
pub enum WallpaperError {
    #[error("cannot keep a copy of {}: {source}", path.display())]
    Copy {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("cannot write the wallpaper setting: {0}")]
    Setting(#[source] meridian_config::Error),
}

/// Shows the picture at `path` as the wallpaper with both styles, in the
/// settings of `store`, a copy of it kept among those added.
///
/// # Errors
/// When the copy cannot be made or the setting written.
pub fn set_wallpaper(path: &Path, store: &meridian_config::Store) -> Result<(), WallpaperError> {
    let copy = add(path).map_err(|source| WallpaperError::Copy {
        path: path.to_owned(),
        source,
    })?;
    let uri = meridian_desktop::exec::uri_of_path(&copy);
    store
        .update::<meridian_config::groups::Wallpaper>(|wallpaper| wallpaper.show(&uri, &uri))
        .map(drop)
        .map_err(WallpaperError::Setting)
}

/// Copies a picture among those added, unless it is one already, so that it
/// stays when the one chosen is moved or deleted; where the copy is.
///
/// # Errors
/// When the folder cannot be made or the picture cannot be copied.
pub fn add(path: &Path) -> std::io::Result<PathBuf> {
    let folder = added_folder();
    if path.parent() == Some(folder.as_path()) {
        return Ok(path.to_owned());
    }
    std::fs::create_dir_all(&folder)?;
    let copy = copy_name(path);
    std::fs::copy(path, &copy).map(|_| copy)
}

/// A name in the added folder for a copy of `path`, which is its own name
/// unless a picture has it already.
pub fn copy_name(path: &Path) -> PathBuf {
    let folder = added_folder();
    let name = path.file_name().unwrap_or(path.as_os_str());
    let (stem, extension) = (
        path.file_stem().unwrap_or(name).to_string_lossy(),
        path.extension()
            .map(|extension| extension.to_string_lossy()),
    );
    (1..=u16::MAX)
        .map(|count| {
            if count == 1 {
                folder.join(name)
            } else if let Some(extension) = &extension {
                folder.join(format!("{stem}-{count}.{extension}"))
            } else {
                folder.join(format!("{stem}-{count}"))
            }
        })
        .find(|copy| !copy.exists())
        .unwrap_or_else(|| folder.join(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_gives_its_pairs_and_single_pictures() {
        let folder = std::env::temp_dir().join(format!("wallpapers-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        for name in ["day.png", "night.png", "plain.png"] {
            std::fs::write(folder.join(name), "").unwrap();
        }
        let at = |name: &str| folder.join(name).display().to_string();
        let text = format!(
            r#"<?xml version="1.0"?>
<!DOCTYPE wallpapers SYSTEM "gnome-wp-list.dtd">
<wallpapers>
  <wallpaper deleted="false">
    <name xml:lang="de">Tag</name>
    <name>Day &amp; Night</name>
    <filename>{day}</filename>
    <filename-dark>{night}</filename-dark>
    <options>zoom</options>
  </wallpaper>
  <wallpaper>
    <name>Plain</name>
    <filename>{plain}</filename>
  </wallpaper>
  <wallpaper deleted="true">
    <name>Gone</name>
    <filename>{plain}</filename>
  </wallpaper>
  <wallpaper>
    <name>Missing</name>
    <filename>{missing}</filename>
  </wallpaper>
  <wallpaper>
    <name>Slideshow</name>
    <filename>{slides}</filename>
  </wallpaper>
</wallpapers>"#,
            day = at("day.png"),
            night = at("night.png"),
            plain = at("plain.png"),
            missing = at("missing.png"),
            slides = at("slides.xml"),
        );
        let uri = |name: &str| meridian_desktop::exec::uri_of_path(&folder.join(name));
        let listed = parse(&text);
        std::fs::remove_dir_all(&folder).unwrap();
        assert_eq!(
            listed,
            [
                Wallpaper {
                    name: "Day & Night".to_owned(),
                    light: uri("day.png"),
                    dark: uri("night.png"),
                    added: false,
                },
                Wallpaper {
                    name: "Plain".to_owned(),
                    light: uri("plain.png"),
                    dark: uri("plain.png"),
                    added: false,
                },
            ]
        );
    }
}
