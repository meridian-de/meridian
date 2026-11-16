//! The page that picks the themes of GTK 3 apps, icons and the pointer.

use std::rc::Rc;

use meridian_config::groups::Themes as Kept;
use meridian_i18n::{gettext, ngettext_f};
use meridian_themes::{Theme, cursor_themes, folders, gtk_themes, icon_themes};
use meridian_toolkit::{
    Align, Image, Insets, Paint, Sender, View, Widget, WidgetAccess, WidgetInput, WidgetLayout,
    WidgetLook, column, image, label, lazy_grid, overlay, paint, row, section, sections,
    style::DISABLED,
};

use crate::{
    config, cursors,
    dark_choice::DarkChoice,
    window::{Message as Shown, Page, Ui},
};

const CURSOR_SIZES: [u32; 5] = [24, 32, 48, 64, 96];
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
    Box::new(Themes {
        found: None,
        tiles: Rc::from([]),
        dark: DarkChoice::default(),
    })
}

impl Themes {
    fn kept() -> (String, String) {
        let themes = config::get::<Kept>();
        (themes.cursor.clone(), themes.cursor_of(true).to_owned())
    }

    fn set_themes(light: String, dark: String) {
        let dark = if dark == light { String::new() } else { dark };
        config::change::<Kept>(|themes| {
            themes.cursor = light;
            themes.dark_cursor = dark;
        });
    }
}

impl Page for Themes {
    fn update(&mut self, ui: &Ui, message: &Shown) {
        let Shown::Themes(message) = message else {
            return;
        };
        let (light, dark) = Self::kept();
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
                Some(false) => Self::set_themes(id.clone(), dark),
                Some(true) => Self::set_themes(light, id.clone()),
                None => Self::set_themes(id.clone(), id.clone()),
            },
            Message::Differs => {
                if let Some(dark_in_use) = self.dark.flip(light != dark) {
                    let kept = if dark_in_use { dark } else { light };
                    Self::set_themes(kept.clone(), kept);
                }
            }
            Message::Shown(dark) => self.dark.show(*dark),
        }
    }

    #[expect(clippy::too_many_lines, reason = "a row for each setting it shows")]
    fn view(&self, _: &Ui) -> View<Shown> {
        let kept = config::get::<Kept>();
        let found = self.found.as_deref();
        let row_of = |field: fn(&mut Kept) -> &mut String,
                      key: &'static str,
                      title: String,
                      subtitle: String,
                      themes: Option<&Vec<Theme>>| {
            let set = field(&mut kept.clone()).clone();
            let mut listed: Vec<(String, String)> = (themes.into_iter().flatten())
                .map(|theme| (theme.id.clone(), theme.name.clone()))
                .collect();
            // A theme set elsewhere and not found shows as it is named.
            if !listed.iter().any(|(id, _)| *id == set) {
                listed.push((set.clone(), set));
            }
            let row = config::choices::<Kept, _>(field, key, title, subtitle, listed);
            if found.is_some() {
                row
            } else {
                row.enabled(false).opacity(DISABLED)
            }
        };
        let themes = section("")
            .rows([
                row_of(
                    |themes| &mut themes.icons,
                    "icon-theme",
                    gettext("Icons"),
                    String::new(),
                    found.map(|found| &found.icons),
                ),
                row_of(
                    |themes| &mut themes.gtk,
                    "gtk-theme",
                    gettext("GTK 3 Apps"),
                    gettext("Newer apps keep their own look"),
                    found.map(|found| &found.gtk),
                ),
            ])
            .key("themes");
        let (light, dark) = Self::kept();
        let differ = light != dark;
        let chosen = if self.dark.editing_dark(differ) == Some(true) {
            dark
        } else {
            light
        };
        let tiles = Rc::clone(&self.tiles);
        let preview_fill = Paint::Foreground(0.06);
        let grid = lazy_grid(1, tiles.len(), TILE, move |at| {
            let tile = &tiles[at];
            let pictures = row(tile
                .pictures
                .iter()
                .map(|picture| image(picture).min_size(PREVIEW_SIZE, PREVIEW_SIZE)))
            .spacing(PREVIEW_SPACING)
            .align(Align::Center, Align::Center);
            let preview = overlay![pictures]
                .min_size(0.0, PREVIEW_SIZE * 2.0)
                .radius(8.0)
                .background(preview_fill);
            let tile_view = column![
                preview,
                label(tile.theme.name.clone())
                    .ellipsize()
                    .align(Align::Center, Align::Center),
            ]
            .spacing(6.0)
            .radius(8.0)
            .tooltip(tile.theme.name.clone())
            .on_press(Shown::Themes(Message::Cursor(tile.theme.id.clone())))
            .key(tile.theme.id.clone());
            if tile.theme.id == chosen {
                overlay![tile_view]
                    .radius(10.0)
                    .border(3.0, paint::ACCENT)
                    .margin(Insets::all(-5.0))
            } else {
                tile_view.into()
            }
        })
        .fit_columns(2, 8)
        .spacing(TILE_SPACING)
        .arrow_navigation();
        let cursor = section(gettext("Cursor"));
        let cursor = match self.dark.styles(
            differ,
            [
                gettext("The cursor of the light style"),
                gettext("The cursor of the dark style"),
            ],
            |dark| Shown::Themes(Message::Shown(dark)),
        ) {
            Some(styles) => cursor.suffix(styles),
            None => cursor,
        };
        let cursor = cursor.content(grid.key("cursors")).key("cursor");
        let mut sizes: Vec<(u32, String)> = CURSOR_SIZES
            .into_iter()
            .zip([
                gettext("Default"),
                gettext("Medium"),
                gettext("Large"),
                gettext("Larger"),
                gettext("Largest"),
            ])
            .collect();
        // A size set elsewhere shows as it is.
        if !CURSOR_SIZES.contains(&kept.cursor_size) {
            let size = kept.cursor_size;
            let named = ngettext_f(
                "{size} Pixel",
                "{size} Pixels",
                size,
                &[("size", &size.to_string())],
            );
            sizes.push((size, named));
        }
        let size_rows = [
            self.dark
                .row(differ, Shown::Themes(Message::Differs))
                .key("differs"),
            config::choices::<Kept, _>(
                |themes| &mut themes.cursor_size,
                "cursor-size",
                gettext("Cursor Size"),
                "",
                sizes,
            ),
        ];
        let sizes = section("").rows(size_rows).key("size");
        sections([themes, cursor, sizes]).into()
    }
}
