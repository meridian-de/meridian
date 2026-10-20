//! The themes installed for GTK 3 apps, icons and the pointer, found where
//! the toolkits look for them, and the page that picks them.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    rc::Rc,
};

use gio::prelude::*;
use meridian_i18n::{gettext, ngettext_f};
use meridian_toolkit::{
    Align, Image, Paint, Sender, Sides, View, boxed_list, column, image, label, lazy_grid, overlay,
    preferences_group, preferences_page, row,
    style::{DISABLED, Style},
};

use crate::{
    cursors,
    dark_choice::DarkChoice,
    rows::{Choice, choices, installed_settings, write},
    window::{Message as Shown, Page, Ui},
};

const BUILT_IN: &str = "Adwaita";
const FALLBACKS: [&str; 2] = ["hicolor", "locolor"];
const ALIAS: &str = "default";
const CURSOR_SIZES: [i32; 5] = [24, 32, 48, 64, 96];
/// How large a cursor shows in its theme's tile, in logical pixels, and
/// how far apart; how large a tile is at least.
const PREVIEW_SIZE: f32 = 32.0;
const PREVIEW_SPACING: f32 = 12.0;
const TILE: (f32, f32) = (144.0, 87.0);
const TILE_SPACING: f32 = 12.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Theme {
    /// Its folder's name, which the settings hold.
    pub id: String,
    /// As its index names it.
    pub name: String,
}

/// What is found away from the main loop: icon and GTK 3 themes, and
/// cursor themes with their pictures.
pub struct Found {
    icons: Vec<Theme>,
    gtk: Vec<Theme>,
    cursors: Vec<(Theme, Vec<cursors::Picture>)>,
}

#[derive(Clone)]
pub enum Message {
    Found(Rc<Found>),
    Cursor(String),
    Differs,
    Shown(bool),
}

struct Tile {
    theme: Theme,
    pictures: Vec<Image>,
}

struct Themes {
    interface: Option<gio::Settings>,
    appearance: Option<gio::Settings>,
    found: Option<Rc<Found>>,
    tiles: Rc<[Tile]>,
    dark: DarkChoice,
}

/// A row each for the themes of icons and GTK 3 apps, and the cursor themes
/// as previews to pick from, the dark style's its own if it differs; all
/// listed away from the main loop.
pub fn page(sender: &Sender<Shown>) -> Box<dyn Page> {
    let told = sender.clone();
    glib::spawn_future_local(async move {
        let found = gio::spawn_blocking(|| {
            let icons = folders("icons");
            let cursors = cursor_themes(&icons)
                .into_iter()
                .map(|theme| {
                    #[expect(
                        clippy::cast_possible_truncation,
                        clippy::cast_sign_loss,
                        reason = "a cursor size"
                    )]
                    let size = (PREVIEW_SIZE * 2.0) as u32;
                    let pictures = cursors::folder(&icons, &theme.id)
                        .map(|folder| cursors::pictures(&folder, size))
                        .unwrap_or_default();
                    (theme, pictures)
                })
                .collect();
            Found {
                icons: icon_themes(&icons),
                gtk: gtk_themes(&folders("themes")),
                cursors,
            }
        })
        .await;
        if let Ok(found) = found {
            told.send(Shown::Themes(Message::Found(Rc::new(found))));
        }
    });
    let appearance = installed_settings(sender, "org.meridian.appearance").filter(|appearance| {
        appearance
            .settings_schema()
            .is_some_and(|schema| schema.has_key("cursor-theme-dark"))
    });
    Box::new(Themes {
        interface: installed_settings(sender, "org.gnome.desktop.interface"),
        appearance,
        found: None,
        tiles: Rc::from([]),
        dark: DarkChoice::default(),
    })
}

impl Themes {
    fn kept(&self, interface: &gio::Settings) -> (String, String) {
        let shown = interface.string("cursor-theme").to_string();
        let kept = |key| {
            self.appearance
                .as_ref()
                .map(|appearance| appearance.string(key).to_string())
                .filter(|kept| !kept.is_empty())
        };
        (
            kept("cursor-theme-light").unwrap_or_else(|| shown.clone()),
            kept("cursor-theme-dark").unwrap_or(shown),
        )
    }

    fn set_themes(&self, interface: &gio::Settings, light: String, dark: String) {
        let Some(appearance) = &self.appearance else {
            write(interface, "cursor-theme", &light.to_variant());
            return;
        };
        let (day, night) = if light == dark {
            write(interface, "cursor-theme", &light.to_variant());
            (String::new(), String::new())
        } else {
            (light, dark)
        };
        // Both at once, for the shell never to see one without the other.
        appearance.delay();
        write(appearance, "cursor-theme-light", &day.to_variant());
        write(appearance, "cursor-theme-dark", &night.to_variant());
        appearance.apply();
    }
}

impl Page for Themes {
    fn update(&mut self, ui: &Ui, message: &Shown) {
        let Shown::Themes(message) = message else {
            return;
        };
        let Some(interface) = self.interface.clone() else {
            return;
        };
        let (light, dark) = self.kept(&interface);
        match message {
            Message::Found(found) => {
                self.tiles = found
                    .cursors
                    .iter()
                    .map(|(theme, pictures)| Tile {
                        theme: theme.clone(),
                        pictures: pictures
                            .iter()
                            .filter_map(|picture| {
                                ui.display()?.image_from_pixels(
                                    picture.width,
                                    picture.height,
                                    picture.width * 4,
                                    &picture.pixels,
                                )
                            })
                            .collect(),
                    })
                    .collect();
                self.found = Some(Rc::clone(found));
            }
            Message::Cursor(id) => match self.dark.editing_dark(light != dark) {
                Some(false) => self.set_themes(&interface, id.clone(), dark),
                Some(true) => self.set_themes(&interface, light, id.clone()),
                None => self.set_themes(&interface, id.clone(), id.clone()),
            },
            Message::Differs => {
                if let Some(dark_in_use) = self.dark.flip(light != dark) {
                    let kept = if dark_in_use { dark } else { light };
                    self.set_themes(&interface, kept.clone(), kept);
                }
            }
            Message::Shown(dark) => self.dark.show(*dark),
        }
    }

    #[expect(clippy::too_many_lines, reason = "a row for each setting it shows")]
    fn view(&self, ui: &Ui, style: &Style) -> View<Shown> {
        let Some(interface) = &self.interface else {
            return preferences_page([]);
        };
        let listed = |themes: Option<&Vec<Theme>>| {
            themes
                .into_iter()
                .flatten()
                .map(|theme| Choice::new(theme.id.as_str(), theme.name.clone()))
                .collect::<Vec<_>>()
        };
        let found = self.found.as_deref();
        let row_of =
            |key: &'static str, title: String, subtitle: String, themes: Option<&Vec<Theme>>| {
                let row = choices(
                    ui,
                    style,
                    interface,
                    key,
                    title,
                    subtitle,
                    listed(themes),
                    None,
                );
                if found.is_some() {
                    row
                } else {
                    row.sensitive(false).opacity(DISABLED)
                }
            };
        let themes = preferences_group(
            "",
            "",
            None,
            [boxed_list(
                style,
                false,
                None,
                [
                    row_of(
                        "icon-theme",
                        gettext("Icons"),
                        String::new(),
                        found.map(|found| &found.icons),
                    ),
                    row_of(
                        "gtk-theme",
                        gettext("GTK 3 Apps"),
                        gettext("Newer apps keep their own look"),
                        found.map(|found| &found.gtk),
                    ),
                ],
            )],
        )
        .key("themes");
        let (light, dark) = self.kept(interface);
        let differ = light != dark;
        let chosen = if self.dark.editing_dark(differ) == Some(true) {
            dark
        } else {
            light
        };
        let tiles = Rc::clone(&self.tiles);
        let accent = style.accent.background;
        let preview_fill = Paint::Current(0.06);
        let grid = lazy_grid(1, tiles.len(), TILE, move |at| {
            let tile = &tiles[at];
            let pictures = row(tile
                .pictures
                .iter()
                .map(|picture| image(picture).least(PREVIEW_SIZE, PREVIEW_SIZE)))
            .spacing(PREVIEW_SPACING)
            .align(Align::Center, Align::Center);
            let preview = overlay([pictures])
                .least(0.0, PREVIEW_SIZE * 2.0)
                .radius(8.0)
                .fill(preview_fill);
            let tile_view = column([
                preview,
                label(tile.theme.name.clone())
                    .ellipsize()
                    .align(Align::Center, Align::Center),
            ])
            .spacing(6.0)
            .radius(8.0)
            .tooltip(tile.theme.name.clone())
            .on_press(Shown::Themes(Message::Cursor(tile.theme.id.clone())))
            .key(tile.theme.id.clone());
            if tile.theme.id == chosen {
                overlay([tile_view])
                    .radius(10.0)
                    .border(3.0, accent)
                    .margin(Sides::all(-5.0))
            } else {
                tile_view
            }
        })
        .fit_columns(2, 8)
        .spacing(TILE_SPACING)
        .arrows();
        let cursor = preferences_group(
            gettext("Cursor"),
            "",
            self.dark.styles(
                style,
                differ,
                [
                    gettext("The cursor of the light style"),
                    gettext("The cursor of the dark style"),
                ],
                |dark| Shown::Themes(Message::Shown(dark)),
            ),
            [grid.key("cursors")],
        )
        .key("cursor");
        let mut size_rows = Vec::new();
        if self.appearance.is_some() {
            size_rows.push(
                self.dark
                    .row(style, differ, Shown::Themes(Message::Differs))
                    .key("differs"),
            );
        }
        size_rows.push(choices(
            ui,
            style,
            interface,
            "cursor-size",
            gettext("Cursor Size"),
            "",
            CURSOR_SIZES
                .iter()
                .zip([
                    gettext("Default"),
                    gettext("Medium"),
                    gettext("Large"),
                    gettext("Larger"),
                    gettext("Largest"),
                ])
                .map(|(size, name)| Choice::new(*size, name))
                .collect(),
            Some(|size| {
                let size = size.get::<i32>().unwrap_or_default();
                ngettext_f(
                    "{size} Pixel",
                    "{size} Pixels",
                    size.unsigned_abs(),
                    &[("size", &size.to_string())],
                )
            }),
        ));
        let sizes = preferences_group("", "", None, [boxed_list(style, false, None, size_rows)])
            .key("size");
        preferences_page([themes, cursor, sizes])
    }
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
