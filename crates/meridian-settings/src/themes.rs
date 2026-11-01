//! The page that picks the themes of GTK 3 apps, icons and the pointer.

use std::rc::Rc;

use gio::prelude::*;
use meridian_i18n::{gettext, ngettext_f};
use meridian_themes::{Theme, cursor_themes, folders, gtk_themes, icon_themes};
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

const CURSOR_SIZES: [i32; 5] = [24, 32, 48, 64, 96];
/// How large a cursor shows in its theme's tile, in logical pixels, and
/// how far apart; how large a tile is at least.
const PREVIEW_SIZE: f32 = 32.0;
const PREVIEW_SPACING: f32 = 12.0;
const TILE: (f32, f32) = (144.0, 87.0);
const TILE_SPACING: f32 = 12.0;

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
