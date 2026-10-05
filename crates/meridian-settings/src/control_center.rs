//! The Control Center's tiles of one's own, which run commands. The shell
//! shows them; this makes, changes and removes them. A new one goes at the
//! end of the card, and one removed leaves it.

use std::{cell::RefCell, rc::Rc};

use adw::prelude::*;
use meridian_i18n::gettext;

use crate::rows::{builder, installed_settings, object, row_button, write};

const TILES: &str = "custom-tiles";
const LAYOUT: &str = "layout";
/// How a tile of one's own is named in the layout, before its id.
const PREFIX: &str = "custom:";
const DEFAULT_ICON: &str = "utilities-terminal-symbolic";

#[derive(Clone, Default, glib::Variant)]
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
        if self.icon.is_empty() {
            DEFAULT_ICON
        } else {
            &self.icon
        }
    }
}

struct Tiles {
    page: gtk::Widget,
    group: adw::PreferencesGroup,
    settings: gio::Settings,
    rows: RefCell<Vec<adw::ActionRow>>,
}

pub fn page() -> gtk::Widget {
    let builder = builder("control-center");
    let page: gtk::Widget = object(&builder, "page");
    let group: adw::PreferencesGroup = object(&builder, "tiles");
    let Some(settings) = installed_settings("org.meridian.control-center") else {
        group.set_visible(false);
        return page;
    };
    let tiles = Rc::new(Tiles {
        page: page.clone(),
        group,
        settings,
        rows: RefCell::default(),
    });
    let weak = Rc::downgrade(&tiles);
    tiles.settings.connect_changed(Some(TILES), move |_, _| {
        if let Some(tiles) = weak.upgrade() {
            tiles.show();
        }
    });
    tiles.show();
    // The button keeps the rest for as long as the page is shown.
    object::<gtk::Button>(&builder, "add").connect_clicked(move |_| tiles.edit(None));
    page
}

impl Tiles {
    fn tiles(&self) -> Vec<Tile> {
        self.settings.get(TILES)
    }

    fn set_tiles(&self, tiles: &[Tile]) {
        write(&self.settings, TILES, &tiles.to_variant());
    }

    fn layout(&self) -> Vec<(String, String)> {
        self.settings.get(LAYOUT)
    }

    fn set_layout(&self, layout: &[(String, String)]) {
        write(&self.settings, LAYOUT, &layout.to_variant());
    }

    fn show(self: &Rc<Self>) {
        for row in self.rows.take() {
            self.group.remove(&row);
        }
        let mut rows = Vec::new();
        for tile in self.tiles() {
            let row = adw::ActionRow::builder()
                .use_markup(false)
                .title(&tile.title)
                .subtitle(&tile.command)
                .activatable(true)
                .build();
            row.add_prefix(&gtk::Image::from_icon_name(tile.icon()));
            let edit = row_button("document-edit-symbolic", &gettext("Edit"));
            let remove = row_button("user-trash-symbolic", &gettext("Remove"));
            row.add_suffix(&edit);
            row.add_suffix(&remove);
            let (weak, id) = (Rc::downgrade(self), tile.id.clone());
            row.connect_activated(move |_| {
                if let Some(tiles) = weak.upgrade() {
                    tiles.edit(Some(&id));
                }
            });
            let (weak, id) = (Rc::downgrade(self), tile.id.clone());
            edit.connect_clicked(move |_| {
                if let Some(tiles) = weak.upgrade() {
                    tiles.edit(Some(&id));
                }
            });
            let (weak, id) = (Rc::downgrade(self), tile.id.clone());
            remove.connect_clicked(move |_| {
                if let Some(tiles) = weak.upgrade() {
                    tiles.remove(&id);
                }
            });
            self.group.add(&row);
            rows.push(row);
        }
        self.rows.replace(rows);
    }

    fn remove(&self, id: &str) {
        let mut tiles = self.tiles();
        tiles.retain(|tile| tile.id != id);
        self.set_tiles(&tiles);
        let placed = format!("{PREFIX}{id}");
        let mut layout = self.layout();
        layout.retain(|(kept, _)| *kept != placed);
        self.set_layout(&layout);
    }

    fn edit(self: &Rc<Self>, id: Option<&str>) {
        let builder = builder("tile");
        let dialog: adw::Dialog = object(&builder, "dialog");
        let save: gtk::Button = object(&builder, "save");
        let title: adw::EntryRow = object(&builder, "title");
        let command: adw::EntryRow = object(&builder, "command");
        let icon: adw::EntryRow = object(&builder, "icon");
        let preview: gtk::Image = object(&builder, "preview");
        let toggle: adw::SwitchRow = object(&builder, "toggle");
        let off_command: adw::EntryRow = object(&builder, "off_command");
        let check: adw::EntryRow = object(&builder, "check");

        icon.connect_changed(move |icon| {
            let name = icon.text();
            preview.set_icon_name(Some(if name.trim().is_empty() {
                DEFAULT_ICON
            } else {
                name.trim()
            }));
        });
        let can_save = {
            let (save, title, command) = (save.downgrade(), title.downgrade(), command.downgrade());
            move || {
                if let (Some(save), Some(title), Some(command)) =
                    (save.upgrade(), title.upgrade(), command.upgrade())
                {
                    save.set_sensitive(
                        !title.text().trim().is_empty() && !command.text().trim().is_empty(),
                    );
                }
            }
        };
        let can_save = Rc::new(can_save);
        for entry in [&title, &command, &icon, &off_command, &check] {
            let can_save = Rc::clone(&can_save);
            entry.connect_changed(move |_| can_save());
            let button = save.downgrade();
            entry.connect_entry_activated(move |_| {
                if let Some(button) = button.upgrade()
                    && button.is_sensitive()
                {
                    button.activate();
                }
            });
        }

        let editing = id.and_then(|id| self.tiles().into_iter().find(|tile| tile.id == id));
        if let Some(tile) = &editing {
            dialog.set_title(&gettext("Edit Tile"));
            save.set_label(&gettext("Save"));
            title.set_text(&tile.title);
            command.set_text(&tile.command);
            icon.set_text(&tile.icon);
            toggle.set_active(tile.kind == "toggle");
            off_command.set_text(&tile.off_command);
            check.set_text(&tile.check);
        }

        let owner = dialog.downgrade();
        object::<gtk::Button>(&builder, "cancel").connect_clicked(move |_| {
            if let Some(dialog) = owner.upgrade() {
                dialog.close();
            }
        });
        let (weak, owner) = (Rc::downgrade(self), dialog.downgrade());
        save.connect_clicked(move |_| {
            let (Some(tiles), Some(dialog)) = (weak.upgrade(), owner.upgrade()) else {
                return;
            };
            let text = |entry: &adw::EntryRow| entry.text().trim().to_owned();
            let toggles = toggle.is_active();
            let made = Tile {
                id: editing.as_ref().map_or_else(
                    || glib::uuid_string_random().to_string(),
                    |tile| tile.id.clone(),
                ),
                title: text(&title),
                icon: text(&icon),
                kind: if toggles { "toggle" } else { "button" }.to_owned(),
                command: text(&command),
                off_command: if toggles {
                    text(&off_command)
                } else {
                    String::new()
                },
                check: if toggles { text(&check) } else { String::new() },
            };
            tiles.save(made, editing.is_none());
            dialog.close();
        });
        dialog.present(Some(&self.page));
    }

    fn save(&self, tile: Tile, new: bool) {
        let mut all = self.tiles();
        if new {
            let placed = format!("{PREFIX}{}", tile.id);
            all.push(tile);
            self.set_tiles(&all);
            let mut layout = self.layout();
            layout.push((placed, "small".to_owned()));
            self.set_layout(&layout);
        } else if let Some(kept) = all.iter_mut().find(|kept| kept.id == tile.id) {
            *kept = tile;
            self.set_tiles(&all);
        }
    }
}
