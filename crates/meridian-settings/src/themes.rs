//! The themes installed for GTK 3 apps, icons and the pointer, found where
//! the toolkits look for them, and the page that picks them.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use adw::prelude::*;
use meridian_i18n::ngettext_f;

use crate::rows::{bind_choices, builder, installed_settings, object};

const BUILT_IN: &str = "Adwaita";
const FALLBACKS: [&str; 2] = ["hicolor", "locolor"];
const ALIAS: &str = "default";
const CURSOR_SIZES: [i32; 5] = [24, 32, 48, 64, 96];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Theme {
    /// Its folder's name, which the settings hold.
    pub id: String,
    /// As its index names it.
    pub name: String,
}

/// A row each for the themes of icons, the pointer and GTK 3 apps, listed
/// away from the main loop, and the pointer's size.
pub fn page() -> gtk::Widget {
    let builder = builder("themes");
    let page: gtk::Widget = object(&builder, "page");
    let Some(interface) = installed_settings("org.gnome.desktop.interface") else {
        object::<gtk::Widget>(&builder, "themes_group").set_visible(false);
        return page;
    };
    bind_choices(
        &object(&builder, "cursor_size"),
        &interface,
        "cursor-size",
        CURSOR_SIZES.map(|size| size.to_variant()).into(),
        Some(|size| {
            let size = size.get::<i32>().unwrap_or_default();
            ngettext_f(
                "{size} Pixel",
                "{size} Pixels",
                size.unsigned_abs(),
                &[("size", &size.to_string())],
            )
        }),
    );
    let rows: [(adw::ComboRow, &'static str); 3] = [
        (object(&builder, "icon_theme"), "icon-theme"),
        (object(&builder, "cursor_theme"), "cursor-theme"),
        (object(&builder, "gtk_theme"), "gtk-theme"),
    ];
    glib::spawn_future_local(async move {
        let found = gio::spawn_blocking(|| {
            let icons = folders("icons");
            [
                icon_themes(&icons),
                cursor_themes(&icons),
                gtk_themes(&folders("themes")),
            ]
        })
        .await;
        let Ok(found) = found else {
            return;
        };
        for ((row, key), found) in rows.into_iter().zip(found) {
            let labels = row
                .model()
                .and_downcast::<gtk::StringList>()
                .expect("a combo row of strings");
            for theme in &found {
                labels.append(&theme.name);
            }
            let values = found
                .iter()
                .map(|Theme { id, .. }| id.to_variant())
                .collect();
            bind_choices(&row, &interface, key, values, None);
            row.set_sensitive(true);
        }
    });
    page
}

/// Themes for GTK 3 apps: those with a gtk-3.0 folder.
pub fn gtk_themes(bases: &[PathBuf]) -> Vec<Theme> {
    let mut themes = vec![Theme {
        id: BUILT_IN.to_owned(),
        name: BUILT_IN.to_owned(),
    }];
    themes.extend(found(bases, |folder| {
        (folder.join("gtk-3.0").is_dir() && !folder.ends_with(BUILT_IN))
            .then(|| named(folder, ICON_SECTION))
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
            .is_ok_and(|folders| !folders.is_empty());
        let hidden =
            index.boolean(ICON_SECTION, "Hidden").unwrap_or(false) && !folder.ends_with(BUILT_IN);
        let fallback = FALLBACKS.iter().any(|name| folder.ends_with(name));
        (listed && !hidden && !fallback).then(|| named(folder, ICON_SECTION))
    }))
}

/// Cursor themes: those with a cursors folder.
pub fn cursor_themes(bases: &[PathBuf]) -> Vec<Theme> {
    sorted(found(bases, |folder| {
        (folder.join("cursors").is_dir() && !folder.ends_with(ALIAS))
            .then(|| named(folder, ICON_SECTION))
    }))
}

/// Sound themes: those whose index says it is one, and does not hide it.
pub fn sound_themes(bases: &[PathBuf]) -> Vec<Theme> {
    sorted(found(bases, |folder| {
        let index = index(folder)?;
        let hidden = index.boolean(SOUND_SECTION, "Hidden").unwrap_or(false);
        (index.has_group(SOUND_SECTION) && !hidden).then(|| named(folder, SOUND_SECTION))
    }))
}

/// Where themes of a `kind` ("themes", "icons" or "sounds") are looked
/// for, the user's own first.
pub fn folders(kind: &str) -> Vec<PathBuf> {
    let mut folders = vec![
        glib::user_data_dir().join(kind),
        glib::home_dir().join(format!(".{kind}")),
    ];
    folders.extend(glib::system_data_dirs().iter().map(|data| data.join(kind)));
    folders
}

const ICON_SECTION: &str = "Icon Theme";
const SOUND_SECTION: &str = "Sound Theme";

fn index(folder: &Path) -> Option<glib::KeyFile> {
    let index = glib::KeyFile::new();
    index
        .load_from_file(folder.join("index.theme"), glib::KeyFileFlags::NONE)
        .ok()?;
    Some(index)
}

fn named(folder: &Path, section: &str) -> Theme {
    let id = folder
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let name = index(folder)
        .and_then(|index| index.locale_string(section, "Name", None).ok())
        .map(|name| name.to_string())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| id.clone());
    Theme { id, name }
}

fn found(bases: &[PathBuf], theme: impl Fn(&Path) -> Option<Theme>) -> Vec<Theme> {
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
            if seen.insert(name)
                && let Some(found) = theme(&folder)
            {
                themes.push(found);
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
    fn cursor_themes_have_cursors() {
        let system = Scratch::new("cursors");
        system.folder("arrows/cursors");
        system.folder("default/cursors");
        system.file("papirus/index.theme", "[Icon Theme]\nDirectories=a\n");
        assert_eq!(
            ids(&cursor_themes(std::slice::from_ref(&system.0))),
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
