//! The Control Center's settings: how it looks, and its tiles of one's own, which run commands. The shell shows them; this
//! makes, changes and removes them. A new one goes at the end of the card, and
//! one removed leaves it.

use gio::prelude::*;
use meridian_i18n::gettext;
use meridian_toolkit::{
    Align, Sender, Sides, Steps, View, action_row, boxed_list, entry, entry_row, form_dialog, icon,
    label, preferences_group, preferences_page, spin_row,
    style::{DIM, Style},
    switch_row,
};

use crate::{
    applets::flat_button,
    rows::{installed_settings, row_button, write},
    window::{Message as Shown, Page, Ui},
};

const TILES: &str = "custom-tiles";
const LAYOUT: &str = "layout";
const ROWS: &str = "visible-rows";
const TINT: &str = "tint-tiles";
const TOP_ROW_GLASS: &str = "top-row-glass";
const HEADER_SIDES: &str = "header-sides";
const FEWEST_ROWS: f64 = 2.0;
const MOST_ROWS: f64 = 6.0;
const MOST_SIDES: f64 = 96.0;
const SIDES_STEP: f64 = 2.0;
/// How a tile of one's own is named in the layout, before its id.
const PREFIX: &str = "custom:";
const DEFAULT_ICON: &str = "utilities-terminal-symbolic";
const DIALOG_WIDTH: f32 = 460.0;

#[derive(Clone, Default, PartialEq, glib::Variant)]
struct Tile {
    id: String,
    title: String,
    icon: String,
    kind: String,
    command: String,
    off_command: String,
    check: String,
}

impl Tile {
    fn icon(&self) -> &str {
        if self.icon.trim().is_empty() {
            DEFAULT_ICON
        } else {
            self.icon.trim()
        }
    }

    fn toggles(&self) -> bool {
        self.kind == "toggle"
    }
}

/// A field of a tile being made or changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Title,
    Command,
    Icon,
    OffCommand,
    Check,
}

#[derive(Clone)]
pub enum Message {
    /// The rows of a page typed, or set.
    RowsTyped(String),
    Rows(f64),
    /// The room at the header's sides typed, or set.
    SidesTyped(String),
    Sides(f64),
    /// A switch of the schema flipped, by its key.
    Flip(&'static str),
    Edit(Option<String>),
    Typed(Field, String),
    Focused(Field, bool),
    Toggles,
    Save,
    Remove(String),
    Cancel,
}

struct Editing {
    tile: Tile,
    new: bool,
    focused: Option<Field>,
}

struct ControlCenter {
    settings: Option<gio::Settings>,
    rows_typed: Option<String>,
    sides_typed: Option<String>,
    editing: Option<Editing>,
}

pub fn page(sender: &Sender<Shown>) -> Box<dyn Page> {
    Box::new(ControlCenter {
        settings: installed_settings(sender, "org.meridian.control-center"),
        rows_typed: None,
        sides_typed: None,
        editing: None,
    })
}

impl ControlCenter {
    fn tiles(settings: &gio::Settings) -> Vec<Tile> {
        settings.get(TILES)
    }

    fn layout(settings: &gio::Settings) -> Vec<(String, String)> {
        meridian_device::value(settings, LAYOUT)
            .get()
            .unwrap_or_default()
    }

    fn save(&mut self) {
        let (Some(settings), Some(editing)) = (&self.settings, self.editing.take()) else {
            return;
        };
        let mut tile = editing.tile;
        for text in [
            &mut tile.title,
            &mut tile.icon,
            &mut tile.command,
            &mut tile.off_command,
            &mut tile.check,
        ] {
            *text = text.trim().to_owned();
        }
        if !tile.toggles() {
            tile.off_command.clear();
            tile.check.clear();
        }
        let mut all = Self::tiles(settings);
        if editing.new {
            let placed = format!("{PREFIX}{}", tile.id);
            all.push(tile);
            write(settings, TILES, &all.to_variant());
            let mut layout = Self::layout(settings);
            layout.push((placed, "small".to_owned()));
            write(settings, LAYOUT, &layout.to_variant());
        } else if let Some(kept) = all.iter_mut().find(|kept| kept.id == tile.id) {
            *kept = tile;
            write(settings, TILES, &all.to_variant());
        }
    }
}

impl ControlCenter {
    fn look(&self, style: &Style, settings: &gio::Settings) -> View<Shown> {
        let flip = |key, title: String, subtitle: String| {
            switch_row(
                style,
                title,
                subtitle,
                settings.boolean(key),
                Shown::ControlCenter(Message::Flip(key)),
            )
            .key(key)
        };
        let rows_on_page = settings.int(ROWS);
        let header_sides = settings.int(HEADER_SIDES);
        let look = [
            spin_row(
                style,
                gettext("Rows of Tiles"),
                gettext("Tiles that do not fit go on to the next page"),
                self.rows_typed
                    .as_deref()
                    .unwrap_or(&rows_on_page.to_string()),
                f64::from(rows_on_page),
                Steps::new(FEWEST_ROWS, MOST_ROWS, 1.0),
                |text| Shown::ControlCenter(Message::RowsTyped(text)),
                |rows| Shown::ControlCenter(Message::Rows(rows)),
            )
            .key(ROWS),
            flip(
                TINT,
                gettext("Tint Tiles That Are On"),
                gettext("Otherwise only a tile's round icon lights up"),
            ),
            flip(
                TOP_ROW_GLASS,
                gettext("Top Row Background"),
                gettext("Behind its buttons and the battery"),
            ),
            spin_row(
                style,
                gettext("Header Side Room"),
                gettext("Kept clear of a Mobile display's rounded corners, in pixels"),
                self.sides_typed
                    .as_deref()
                    .unwrap_or(&header_sides.to_string()),
                f64::from(header_sides),
                Steps::new(0.0, MOST_SIDES, SIDES_STEP),
                |text| Shown::ControlCenter(Message::SidesTyped(text)),
                |sides| Shown::ControlCenter(Message::Sides(sides)),
            )
            .key(HEADER_SIDES),
        ];
        preferences_group(
            gettext("Look"),
            "",
            None,
            Some(boxed_list(style, false, None, look)),
        )
        .key("look")
    }
}

impl Page for ControlCenter {
    fn update(&mut self, _: &Ui, message: &Shown) {
        let message = match message {
            Shown::ControlCenter(message) => message,
            Shown::Escape if self.editing.is_some() => &Message::Cancel,
            _ => return,
        };
        let Some(settings) = &self.settings else {
            return;
        };
        match message {
            Message::RowsTyped(text) => self.rows_typed = Some(text.clone()),
            Message::Rows(rows) => {
                #[expect(clippy::cast_possible_truncation, reason = "within its steps")]
                write(settings, ROWS, &(rows.round() as i32).to_variant());
                self.rows_typed = None;
            }
            Message::SidesTyped(text) => self.sides_typed = Some(text.clone()),
            Message::Sides(sides) => {
                #[expect(clippy::cast_possible_truncation, reason = "within its steps")]
                write(settings, HEADER_SIDES, &(sides.round() as i32).to_variant());
                self.sides_typed = None;
            }
            Message::Flip(key) => {
                write(settings, key, &(!settings.boolean(key)).to_variant());
            }
            Message::Edit(id) => {
                let kept = id.as_ref().and_then(|id| {
                    Self::tiles(settings)
                        .into_iter()
                        .find(|tile| tile.id == *id)
                });
                self.editing = Some(Editing {
                    new: kept.is_none(),
                    tile: kept.unwrap_or_else(|| Tile {
                        id: glib::uuid_string_random().to_string(),
                        kind: "button".to_owned(),
                        ..Tile::default()
                    }),
                    focused: None,
                });
            }
            Message::Typed(field, text) => {
                if let Some(editing) = &mut self.editing {
                    let tile = &mut editing.tile;
                    let kept = match field {
                        Field::Title => &mut tile.title,
                        Field::Command => &mut tile.command,
                        Field::Icon => &mut tile.icon,
                        Field::OffCommand => &mut tile.off_command,
                        Field::Check => &mut tile.check,
                    };
                    kept.clone_from(text);
                }
            }
            Message::Focused(field, focused) => {
                if let Some(editing) = &mut self.editing {
                    if *focused {
                        editing.focused = Some(*field);
                    } else if editing.focused == Some(*field) {
                        editing.focused = None;
                    }
                }
            }
            Message::Toggles => {
                if let Some(editing) = &mut self.editing {
                    let kind = if editing.tile.toggles() {
                        "button"
                    } else {
                        "toggle"
                    };
                    kind.clone_into(&mut editing.tile.kind);
                }
            }
            Message::Save => {
                if self
                    .editing
                    .as_ref()
                    .is_some_and(|editing| can_save(&editing.tile))
                {
                    self.save();
                }
            }
            Message::Remove(id) => {
                let mut tiles = Self::tiles(settings);
                tiles.retain(|tile| tile.id != *id);
                write(settings, TILES, &tiles.to_variant());
                let placed = format!("{PREFIX}{id}");
                let mut layout = Self::layout(settings);
                layout.retain(|(kept, _)| *kept != placed);
                write(settings, LAYOUT, &layout.to_variant());
            }
            Message::Cancel => self.editing = None,
        }
    }

    fn view(&self, _ui: &Ui, style: &Style) -> View<Shown> {
        let description = label(gettext(
            "The Control Center's own pencil button lays its controls out: their order, their \
             sizes and which are on it.",
        ))
        .wrap()
        .centred()
        .opacity(DIM)
        .key("description");
        let Some(settings) = &self.settings else {
            return preferences_page([description]);
        };
        let rows: Vec<View<Shown>> = Self::tiles(settings)
            .into_iter()
            .map(|tile| {
                let edit = Shown::ControlCenter(Message::Edit(Some(tile.id.clone())));
                action_row(
                    style,
                    tile.title.clone(),
                    tile.command.clone(),
                    [icon(tile.icon(), 16.0)],
                    [
                        row_button("document-edit-symbolic", &gettext("Edit"), edit.clone()),
                        row_button(
                            "user-trash-symbolic",
                            &gettext("Remove"),
                            Shown::ControlCenter(Message::Remove(tile.id.clone())),
                        ),
                    ],
                    Some(edit),
                )
                .key(tile.id)
            })
            .collect();
        let add = flat_button(
            Some("list-add-symbolic"),
            None,
            &gettext("Add Tile"),
            Shown::ControlCenter(Message::Edit(None)),
        )
        .key("add");
        preferences_page([
            description,
            self.look(style, settings),
            preferences_group(
                gettext("Tiles of Your Own"),
                gettext(
                    "Buttons that run a command, and switches that run one to turn on and \
                     another to turn off",
                ),
                Some(add),
                (!rows.is_empty()).then(|| boxed_list(style, false, None, rows)),
            )
            .key("tiles"),
        ])
    }

    fn dialog(&self, ui: &Ui, style: &Style) -> Option<View<Shown>> {
        let editing = self.editing.as_ref()?;
        let tile = &editing.tile;
        let field = |field: Field, title: String, text: &str, suffix: Option<View<Shown>>| {
            let focused = editing.focused == Some(field);
            let typed = entry(text)
                .on_input(move |text| Shown::ControlCenter(Message::Typed(field, text)))
                .on_submit(Shown::ControlCenter(Message::Save))
                .on_focus(move |focused| Shown::ControlCenter(Message::Focused(field, focused)))
                .align(Align::Fill, Align::Center);
            let typed = if field == Field::Title {
                typed.take_focus("title")
            } else {
                typed
            };
            entry_row(style, title, focused, text.is_empty(), typed, suffix)
                .key(format!("{field:?}"))
        };
        let mut groups = vec![
            preferences_group(
                "",
                "",
                None,
                [boxed_list(
                    style,
                    false,
                    None,
                    [
                        field(Field::Title, gettext("Title"), &tile.title, None),
                        field(Field::Command, gettext("Command"), &tile.command, None),
                        field(
                            Field::Icon,
                            gettext("Icon Name"),
                            &tile.icon,
                            Some(icon(tile.icon(), 16.0).align(Align::Center, Align::Center)),
                        ),
                    ],
                )],
            )
            .key("tile"),
        ];
        let mut toggle = vec![
            switch_row(
                style,
                gettext("Switches On and Off"),
                gettext("The command turns it on"),
                tile.toggles(),
                Shown::ControlCenter(Message::Toggles),
            )
            .key("toggles"),
        ];
        if tile.toggles() {
            toggle.push(field(
                Field::OffCommand,
                gettext("Command to Turn It Off"),
                &tile.off_command,
                None,
            ));
            toggle.push(field(
                Field::Check,
                gettext("Command Telling Whether It Is On"),
                &tile.check,
                None,
            ));
        }
        groups.push(
            preferences_group("", "", None, [boxed_list(style, false, None, toggle)]).key("toggle"),
        );
        if tile.toggles() {
            groups.push(
                label(gettext(
                    "It shows as on while that command exits with 0, and the first line it \
                     prints shows under the title.",
                ))
                .font(meridian_toolkit::SMALL_FONT)
                .wrap()
                .opacity(DIM)
                .align(Align::Start, Align::Start)
                .key("note"),
            );
        }
        let (heading, confirm) = if editing.new {
            (gettext("Add Tile"), gettext("Add"))
        } else {
            (gettext("Edit Tile"), gettext("Save"))
        };
        Some(form_dialog(
            style,
            heading,
            DIALOG_WIDTH,
            (gettext("Cancel"), Shown::ControlCenter(Message::Cancel)),
            (
                confirm,
                can_save(tile).then_some(Shown::ControlCenter(Message::Save)),
            ),
            preferences_page(groups)
                .grows_to(ui.dialog_room())
                .margin(Sides::default()),
        ))
    }
}

fn can_save(tile: &Tile) -> bool {
    !tile.title.trim().is_empty() && !tile.command.trim().is_empty()
}
