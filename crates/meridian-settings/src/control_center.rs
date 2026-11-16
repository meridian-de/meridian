//! The Control Center's settings: how it looks, and its tiles of one's own, which run commands. The shell shows them; this
//! makes, changes and removes them. A new one goes at the end of the card, and
//! one removed leaves it.

use meridian_config::groups::{self, CustomTile};
use meridian_i18n::gettext;
use meridian_toolkit::{
    Align, Insets, Sender, Steps, View, Widget, WidgetInput, WidgetLayout, WidgetLook, card_list,
    entry, entry_row, form_dialog, icon, label, list_row, section, sections, spin_row, style::DIM,
    switch_row,
};

use crate::{
    applets::flat_button,
    config,
    rows::row_button,
    window::{Message as Shown, Page, Ui},
};

/// How a tile of one's own is named in the layout, before its id.
const PREFIX: &str = "custom:";
const DEFAULT_ICON: &str = "utilities-terminal-symbolic";
const DIALOG_WIDTH: f32 = 460.0;

fn icon_of(tile: &CustomTile) -> &str {
    if tile.icon.trim().is_empty() {
        DEFAULT_ICON
    } else {
        tile.icon.trim()
    }
}

fn toggles(tile: &CustomTile) -> bool {
    tile.kind == "toggle"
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
    /// The rows of a page set.
    Rows(f64),
    /// A switch of its look flipped.
    Flip(fn(&mut groups::ControlCenter) -> &mut bool),
    Edit(Option<String>),
    Typed(Field, String),
    Toggles,
    Save,
    Remove(String),
    Cancel,
}

struct Editing {
    tile: CustomTile,
    new: bool,
}

struct ControlCenter {
    editing: Option<Editing>,
}

pub fn page(_: &Sender<Shown>) -> Box<dyn Page> {
    Box::new(ControlCenter { editing: None })
}

impl ControlCenter {
    fn save(&mut self) {
        let Some(editing) = self.editing.take() else {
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
        if !toggles(&tile) {
            tile.off_command.clear();
            tile.check.clear();
        }
        config::change::<groups::ControlCenter>(|center| {
            if editing.new {
                let placed = format!("{PREFIX}{}", tile.id);
                center.custom_tiles.push(tile);
                center.layout.push((placed, "small".to_owned()));
            } else if let Some(kept) =
                (center.custom_tiles.iter_mut()).find(|kept| kept.id == tile.id)
            {
                *kept = tile;
            }
        });
    }
}

impl ControlCenter {
    fn look() -> View<Shown> {
        let center = config::get::<groups::ControlCenter>();
        let flip = |key, on, flipped, title: String, subtitle: String| {
            switch_row(title, on, Shown::ControlCenter(Message::Flip(flipped)))
                .subtitle(subtitle)
                .key(key)
        };
        let look = [
            View::from(
                spin_row(
                    gettext("Rows of Tiles"),
                    f64::from(center.visible_rows),
                    Steps::new(
                        f64::from(groups::ControlCenter::FEWEST_ROWS),
                        f64::from(groups::ControlCenter::MOST_ROWS),
                        1.0,
                    ),
                    |rows| Shown::ControlCenter(Message::Rows(rows)),
                )
                .subtitle(gettext("Tiles that do not fit go on to the next page"))
                .key("visible-rows"),
            ),
            flip(
                "tint-tiles",
                center.tint_tiles,
                |center| &mut center.tint_tiles,
                gettext("Tint Tiles That Are On"),
                gettext("Otherwise only a tile's round icon lights up"),
            )
            .into(),
            flip(
                "top-row-glass",
                center.top_row_glass,
                |center| &mut center.top_row_glass,
                gettext("Top Row Background"),
                gettext("Behind its buttons and the battery"),
            )
            .into(),
        ];
        section(gettext("Look"))
            .contents(Some(card_list(look)))
            .key("look")
            .into()
    }
}

impl Page for ControlCenter {
    fn update(&mut self, _: &Ui, message: &Shown) {
        let message = match message {
            Shown::ControlCenter(message) => message,
            Shown::Escape if self.editing.is_some() => &Message::Cancel,
            _ => return,
        };
        match message {
            &Message::Rows(rows) => {
                #[expect(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    reason = "within its steps"
                )]
                let rows = rows.round() as u32;
                config::change::<groups::ControlCenter>(|center| center.visible_rows = rows);
            }
            &Message::Flip(flipped) => {
                config::change::<groups::ControlCenter>(|center| {
                    let on = flipped(center);
                    *on = !*on;
                });
            }
            Message::Edit(id) => {
                let kept = id.as_ref().and_then(|id| {
                    (config::get::<groups::ControlCenter>().custom_tiles)
                        .into_iter()
                        .find(|tile| tile.id == *id)
                });
                self.editing = Some(Editing {
                    new: kept.is_none(),
                    tile: kept.unwrap_or_else(|| CustomTile {
                        id: glib::uuid_string_random().to_string(),
                        kind: "button".to_owned(),
                        ..CustomTile::default()
                    }),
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
            Message::Toggles => {
                if let Some(editing) = &mut self.editing {
                    let kind = if toggles(&editing.tile) {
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
                let placed = format!("{PREFIX}{id}");
                config::change::<groups::ControlCenter>(|center| {
                    center.custom_tiles.retain(|tile| tile.id != *id);
                    center.layout.retain(|(kept, _)| *kept != placed);
                });
            }
            Message::Cancel => self.editing = None,
        }
    }

    fn view(&self, _ui: &Ui) -> View<Shown> {
        let description = label(gettext(
            "The Control Center's own pencil button lays its controls out: their order, their \
             sizes and which are on it.",
        ))
        .wrap()
        .centered()
        .opacity(DIM)
        .key("description");
        let rows: Vec<View<Shown>> = config::get::<groups::ControlCenter>()
            .custom_tiles
            .into_iter()
            .map(|tile| {
                let edit = Shown::ControlCenter(Message::Edit(Some(tile.id.clone())));
                list_row(tile.title.clone())
                    .subtitle(tile.command.clone())
                    .prefix(icon(icon_of(&tile), 16.0))
                    .suffix(row_button(
                        "document-edit-symbolic",
                        &gettext("Edit"),
                        edit.clone(),
                    ))
                    .suffix(row_button(
                        "user-trash-symbolic",
                        &gettext("Remove"),
                        Shown::ControlCenter(Message::Remove(tile.id.clone())),
                    ))
                    .on_press(edit)
                    .key(tile.id)
            })
            .map(Into::into)
            .collect();
        let add = flat_button(
            Some("list-add-symbolic"),
            None,
            &gettext("Add Tile"),
            Shown::ControlCenter(Message::Edit(None)),
        )
        .key("add");
        sections([
            description.into(),
            Self::look(),
            section(gettext("Tiles of Your Own"))
                .description(gettext(
                    "Buttons that run a command, and switches that run one to turn on and \
                     another to turn off",
                ))
                .suffix(add)
                .contents((!rows.is_empty()).then(|| card_list(rows)))
                .key("tiles")
                .into(),
        ])
        .into()
    }

    fn dialog(&self, ui: &Ui) -> Option<View<Shown>> {
        let editing = self.editing.as_ref()?;
        let tile = &editing.tile;
        let field = |field: Field, title: String, text: &str, suffix: Option<View<Shown>>| {
            let typed = entry(text)
                .on_input(move |text| Shown::ControlCenter(Message::Typed(field, text)))
                .on_submit(Shown::ControlCenter(Message::Save))
                .align(Align::Fill, Align::Center);
            let typed = if field == Field::Title {
                typed.focus_on_show("title")
            } else {
                typed
            };
            View::from(
                entry_row(title, typed)
                    .suffixes(suffix)
                    .key(format!("{field:?}")),
            )
        };
        let mut groups: Vec<View<_>> = vec![
            section("")
                .rows([
                    field(Field::Title, gettext("Title"), &tile.title, None),
                    field(Field::Command, gettext("Command"), &tile.command, None),
                    field(
                        Field::Icon,
                        gettext("Icon Name"),
                        &tile.icon,
                        Some(
                            icon(icon_of(tile), 16.0)
                                .align(Align::Center, Align::Center)
                                .into(),
                        ),
                    ),
                ])
                .key("tile")
                .into(),
        ];
        let mut toggle: Vec<View<_>> = vec![
            switch_row(
                gettext("Switches On and Off"),
                toggles(tile),
                Shown::ControlCenter(Message::Toggles),
            )
            .subtitle(gettext("The command turns it on"))
            .key("toggles")
            .into(),
        ];
        if toggles(tile) {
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
        groups.push(section("").rows(toggle).key("toggle").into());
        if toggles(tile) {
            groups.push(
                label(gettext(
                    "It shows as on while that command exits with 0, and the first line it \
                     prints shows under the title.",
                ))
                .font(meridian_toolkit::Font::SMALL)
                .wrap()
                .opacity(DIM)
                .align(Align::Start, Align::Start)
                .key("note")
                .into(),
            );
        }
        let (heading, confirm) = if editing.new {
            (gettext("Add Tile"), gettext("Add"))
        } else {
            (gettext("Edit Tile"), gettext("Save"))
        };
        Some(form_dialog(
            heading,
            DIALOG_WIDTH,
            (gettext("Cancel"), Shown::ControlCenter(Message::Cancel)),
            (
                confirm,
                can_save(tile).then_some(Shown::ControlCenter(Message::Save)),
            ),
            sections(groups)
                .scrolled()
                .max_content_size(ui.dialog_room())
                .margin(Insets::default()),
        ))
    }
}

fn can_save(tile: &CustomTile) -> bool {
    !tile.title.trim().is_empty() && !tile.command.trim().is_empty()
}
