//! The themes installed for GTK 3 apps, icons, the pointer and sounds, found
//! where the toolkits look for them.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use meridian_desktop::KeyFile;

const BUILT_IN: &str = "Adwaita";
const FALLBACKS: [&str; 2] = ["hicolor", "locolor"];
const ALIAS: &str = "default";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Theme {
    /// Its folder's name, which the settings hold.
    pub id: String,
    /// As its index names it.
    pub name: String,
}

/// Themes for GTK 3 apps: those with a gtk-3.0 folder.
pub fn gtk_themes(bases: &[PathBuf]) -> Vec<Theme> {
    let mut themes = vec![Theme {
        id: BUILT_IN.to_owned(),
        name: BUILT_IN.to_owned(),
    }];
    themes.extend(found(bases, |folder| {
        folder
            .join("gtk-3.0")
            .is_dir()
            .then(|| (!folder.ends_with(BUILT_IN)).then(|| named(folder, ICON_SECTION)))
    }));
    sorted(themes)
}

/// Icon themes: those whose index lists folders of icons, and does not
/// hide them, but for GTK's own.
pub fn icon_themes(bases: &[PathBuf]) -> Vec<Theme> {
    sorted(found(bases, |folder| {
        let index = index(folder)?;
        let listed = index
            .string(ICON_SECTION, "Directories")
            .is_some_and(|folders| !folders.is_empty());
        let hidden =
            index.boolean(ICON_SECTION, "Hidden").unwrap_or(false) && !folder.ends_with(BUILT_IN);
        let fallback = FALLBACKS.iter().any(|name| folder.ends_with(name));
        Some((listed && !hidden && !fallback).then(|| named(folder, ICON_SECTION)))
    }))
}

/// Cursor themes: those with a cursors folder.
pub fn cursor_themes(bases: &[PathBuf]) -> Vec<Theme> {
    sorted(found(bases, |folder| {
        folder
            .join("cursors")
            .is_dir()
            .then(|| (!folder.ends_with(ALIAS)).then(|| named(folder, ICON_SECTION)))
    }))
}

/// Sound themes: those whose index says it is one, and does not hide it.
pub fn sound_themes(bases: &[PathBuf]) -> Vec<Theme> {
    sorted(found(bases, |folder| {
        let index = index(folder)?;
        let hidden = index.boolean(SOUND_SECTION, "Hidden").unwrap_or(false);
        Some((index.has_group(SOUND_SECTION) && !hidden).then(|| named(folder, SOUND_SECTION)))
    }))
}

/// Where themes of a `kind` ("themes", "icons" or "sounds") are looked
/// for, the user's own first.
pub fn folders(kind: &str) -> Vec<PathBuf> {
    let data = meridian_desktop::apps::data_folders();
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .map(|home| home.join(format!(".{kind}")));
    let (user, system) = data
        .split_first()
        .map_or((None, &[][..]), |(user, system)| (Some(user), system));
    let user = user.map(|user| user.join(kind));
    let (first, second) = if kind == "icons" {
        (home, user)
    } else {
        (user, home)
    };
    first
        .into_iter()
        .chain(second)
        .chain(system.iter().map(|data| data.join(kind)))
        .collect()
}

/// The GTK 3 theme shown for `theme` with the dark style or the light
/// one, which GTK 3 does not follow itself: its variant for that style,
/// "-dark" after its name, where `bases` hold one, else `theme`.
pub fn gtk_theme_shown(theme: &str, dark: bool, bases: &[PathBuf]) -> String {
    let installed = |name: &str| {
        matches!(name, "Adwaita" | "Adwaita-dark")
            || bases
                .iter()
                .any(|base| base.join(name).join("gtk-3.0").is_dir())
    };
    variant(theme, dark, installed).unwrap_or_else(|| theme.to_owned())
}

fn variant(theme: &str, dark: bool, installed: impl Fn(&str) -> bool) -> Option<String> {
    let light = theme
        .strip_suffix("-dark")
        .or_else(|| theme.strip_suffix("-Dark"));
    match (dark, light) {
        (true, None) => [format!("{theme}-dark"), format!("{theme}-Dark")]
            .into_iter()
            .find(|name| installed(name)),
        (false, Some(light)) => installed(light).then(|| light.to_owned()),
        _ => None,
    }
}

const ICON_SECTION: &str = "Icon Theme";
const SOUND_SECTION: &str = "Sound Theme";

fn index(folder: &Path) -> Option<KeyFile> {
    KeyFile::load(&folder.join("index.theme")).ok()
}

fn named(folder: &Path, section: &str) -> Theme {
    let id = folder
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let name = index(folder)
        .and_then(|index| index.locale_string(section, "Name"))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| id.clone());
    Theme { id, name }
}

fn found(bases: &[PathBuf], theme: impl Fn(&Path) -> Option<Option<Theme>>) -> Vec<Theme> {
    let mut seen = HashSet::new();
    let mut themes = Vec::new();
    for base in bases {
        let Ok(entries) = std::fs::read_dir(base) else {
            continue;
        };
        let mut folders: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.is_dir())
            .collect();
        folders.sort();
        for folder in folders {
            let Some(name) = folder.file_name().map(ToOwned::to_owned) else {
                continue;
            };
            if seen.contains(&name) {
                continue;
            }
            if let Some(found) = theme(&folder) {
                seen.insert(name);
                themes.extend(found);
            }
        }
    }
    themes
}

fn sorted(mut themes: Vec<Theme>) -> Vec<Theme> {
    themes.sort_by_key(|theme| theme.name.to_lowercase());
    themes
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn each_style_takes_its_own_variant_of_a_theme_that_has_both() {
        let installed = |name: &str| matches!(name, "paper" | "paper-dark" | "Ink" | "Ink-Dark");
        assert_eq!(
            variant("paper", true, installed).as_deref(),
            Some("paper-dark")
        );
        assert_eq!(
            variant("paper-dark", false, installed).as_deref(),
            Some("paper")
        );
        assert_eq!(variant("Ink", true, installed).as_deref(), Some("Ink-Dark"));
        assert_eq!(variant("paper-dark", true, installed), None, "already dark");
        assert_eq!(variant("paper", false, installed), None, "already light");
        assert_eq!(variant("plain", true, installed), None, "no dark variant");
        assert_eq!(
            variant("lone-dark", false, installed),
            None,
            "no light variant"
        );
    }

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("meridian-themes-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn file(&self, path: &str, content: &str) {
            let path = self.0.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }

        fn folder(&self, path: &str) {
            fs::create_dir_all(self.0.join(path)).unwrap();
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn ids(themes: &[Theme]) -> Vec<&str> {
        themes.iter().map(|theme| theme.id.as_str()).collect()
    }

    #[test]
    fn icon_themes_list_icons_and_are_named_by_their_index() {
        let user = Scratch::new("icons-user");
        let system = Scratch::new("icons-system");
        system.file(
            "papirus/index.theme",
            "[Icon Theme]\nName=Papirus\nDirectories=16x16/apps\n",
        );
        system.file(
            "arrows/index.theme",
            "[Icon Theme]\nName=Arrows\nInherits=Adwaita\n",
        );
        system.folder("arrows/cursors");
        system.file(
            "secret/index.theme",
            "[Icon Theme]\nName=Secret\nDirectories=a\nHidden=true\n",
        );
        system.file(
            "hicolor/index.theme",
            "[Icon Theme]\nName=Hicolor\nDirectories=a\n",
        );
        user.file(
            "papirus/index.theme",
            "[Icon Theme]\nName=My Papirus\nDirectories=16x16/apps\n",
        );
        user.file(
            "aqua/index.theme",
            "[Icon Theme]\nName=aqua\nDirectories=a\n",
        );
        system.file(
            "Adwaita/index.theme",
            "[Icon Theme]\nName=Adwaita\nDirectories=a\nHidden=true\n",
        );
        let themes = icon_themes(&[user.0.clone(), system.0.clone()]);
        assert_eq!(ids(&themes), ["Adwaita", "aqua", "papirus"]);
        assert_eq!(themes[2].name, "My Papirus");
    }

    #[test]
    fn a_folder_of_icons_without_an_index_leaves_the_theme_of_its_name_listed() {
        let copies = Scratch::new("icons-copies");
        let system = Scratch::new("icons-installed");
        copies.file("Meridian/scalable/places/folder.svg", "<svg/>");
        system.file(
            "Meridian/index.theme",
            "[Icon Theme]\nName=Meridian\nDirectories=scalable/places\n",
        );
        system.file(
            "Hidden/index.theme",
            "[Icon Theme]\nName=Hidden\nDirectories=a\n",
        );
        copies.file(
            "Hidden/index.theme",
            "[Icon Theme]\nName=Hidden\nDirectories=a\nHidden=true\n",
        );
        let themes = icon_themes(&[copies.0.clone(), system.0.clone()]);
        assert_eq!(ids(&themes), ["Meridian"]);
    }

    #[test]
    fn cursor_themes_have_cursors() {
        let system = Scratch::new("cursors");
        let user = Scratch::new("cursors-user");
        system.folder("arrows/cursors");
        system.folder("default/cursors");
        system.file("papirus/index.theme", "[Icon Theme]\nDirectories=a\n");
        user.file("arrows/index.theme", "[Icon Theme]\nName=Arrows\n");
        assert_eq!(
            ids(&cursor_themes(&[user.0.clone(), system.0.clone()])),
            ["arrows"]
        );
    }

    #[test]
    fn sound_themes_are_those_whose_index_says_so() {
        let system = Scratch::new("sounds");
        system.file(
            "meridian/index.theme",
            "[Sound Theme]\nName=Meridian\nInherits=freedesktop\n",
        );
        system.file(
            "secret/index.theme",
            "[Sound Theme]\nName=Secret\nHidden=true\n",
        );
        system.file("icons/index.theme", "[Icon Theme]\nName=Icons\n");
        system.folder("bare/stereo");
        let themes = sound_themes(std::slice::from_ref(&system.0));
        assert_eq!(ids(&themes), ["meridian"]);
        assert_eq!(themes[0].name, "Meridian");
    }

    #[test]
    fn gtk_themes_have_a_gtk_3_folder_and_the_built_in_one() {
        let system = Scratch::new("gtk");
        system.file("Breeze/gtk-3.0/gtk.css", "");
        system.file("Old/gtk-2.0/gtkrc", "");
        system.folder("Adwaita/gtk-3.0");
        assert_eq!(
            ids(&gtk_themes(std::slice::from_ref(&system.0))),
            ["Adwaita", "Breeze"]
        );
    }
}
