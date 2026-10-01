//! The menus of Show Apps: a secondary click on a tile opens the tile's own,
//! with what its app's desktop entry offers, pinning to the dock, and
//! leaving the folder it is in; one on nothing, a menu to sort the tiles by
//! name again.

use std::rc::Rc;

use adw::prelude::*;
use gtk::gdk;

use super::{AppGrid, Tile};
use crate::{
    apps,
    menu::{self, Opens},
    search::remember_started,
};

/// Where the dock keeps its pinned apps, in `org.meridian.dock`.
const PINNED: &str = "favorite-apps";

impl AppGrid {
    pub(super) fn add_actions(self: &Rc<Self>) {
        let actions = gio::SimpleActionGroup::new();
        for name in ["open", "new-window", "pin", "unpin", "take-out"] {
            let action = gio::SimpleAction::new(name, Some(glib::VariantTy::STRING));
            let weak = Rc::downgrade(self);
            action.connect_activate(move |action, key| {
                if let (Some(grid), Some(key)) =
                    (weak.upgrade(), key.and_then(glib::Variant::get::<String>))
                {
                    grid.run_action(&action.name(), &key);
                }
            });
            actions.add_action(&action);
        }
        let run = gio::SimpleAction::new("run", glib::VariantTy::new("(ss)").ok());
        let weak = Rc::downgrade(self);
        run.connect_activate(move |_, parameter| {
            let chosen = parameter.and_then(glib::Variant::get::<(String, String)>);
            if let (Some(grid), Some((key, action))) = (weak.upgrade(), chosen)
                && let Some(app) = grid.app(&key)
            {
                app.launch_action(
                    &action,
                    Some(&apps::launch_context(&WidgetExt::display(&grid.window))),
                );
                grid.started(&app);
            }
        });
        actions.add_action(&run);
        let sort = gio::SimpleAction::new("sort", None);
        let weak = Rc::downgrade(self);
        sort.connect_activate(move |_, _| {
            if let Some(grid) = weak.upgrade() {
                grid.sort_by_name();
            }
        });
        actions.add_action(&sort);
        self.window.insert_action_group("grid", Some(&actions));
        self.folder_window
            .insert_action_group("grid", Some(&actions));
    }

    fn run_action(self: &Rc<Self>, action: &str, key: &str) {
        match action {
            "open" => {
                let folder = self
                    .shown_folders
                    .borrow()
                    .iter()
                    .find(|folder| Tile::Folder(Rc::clone(folder)).key() == key)
                    .cloned();
                if let Some(folder) = folder {
                    self.open_folder(&folder);
                } else if let Some(app) = self.app(key) {
                    self.start(&app);
                }
            }
            "new-window" => {
                if let Some(app) = self.app(key) {
                    apps::launch(&app, true, &WidgetExt::display(&self.window));
                    self.started(&app);
                }
            }
            "pin" | "unpin" => {
                let mut pinned = self.pinned();
                pinned.retain(|kept| kept != key);
                if action == "pin" {
                    pinned.push(key.to_owned());
                }
                if let Some(settings) = &self.settings {
                    let pinned: Vec<&str> = pinned.iter().map(String::as_str).collect();
                    if let Err(error) = settings.set_strv(PINNED, pinned) {
                        glib::g_warning!(crate::LOG_DOMAIN, "cannot pin {key}: {error}");
                    }
                }
            }
            "take-out" => {
                let folder = self.open_folder.borrow().clone();
                if let (Some(folders), Some(folder)) = (&self.folders, folder) {
                    folder.take_out(folders, key);
                    self.refresh();
                }
            }
            _ => {}
        }
    }

    fn app(&self, id: &str) -> Option<gio_unix::DesktopAppInfo> {
        self.apps
            .borrow()
            .iter()
            .map(|(app, _)| app)
            .find(|app| gio::prelude::AppInfoExt::id(*app).is_some_and(|kept| kept == id))
            .cloned()
    }

    pub(super) fn pinned(&self) -> Vec<String> {
        self.settings.as_ref().map_or_else(Vec::new, |settings| {
            settings
                .strv(PINNED)
                .iter()
                .map(ToString::to_string)
                .collect()
        })
    }

    fn started(self: &Rc<Self>, app: &gio_unix::DesktopAppInfo) {
        if let Some(settings) = &self.settings {
            remember_started(settings, app);
        }
        self.close();
    }

    pub(super) fn offers_menu(self: &Rc<Self>, button: &gtk::Button, tile: &Tile, in_folder: bool) {
        let click = gtk::GestureClick::builder()
            .button(gdk::BUTTON_SECONDARY)
            .build();
        let (weak, tile) = (Rc::downgrade(self), tile.clone());
        click.connect_pressed(move |click, _, _, _| {
            if let (Some(grid), Some(button)) = (weak.upgrade(), click.widget()) {
                click.set_state(gtk::EventSequenceState::Claimed);
                let popover = gtk::PopoverMenu::from_model(Some(&grid.menu_of(&tile, in_folder)));
                popover.set_parent(&button);
                popover.set_position(gtk::PositionType::Bottom);
                grid.show_menu(popover.upcast_ref());
            }
        });
        button.add_controller(click);
    }

    fn menu_of(&self, tile: &Tile, in_folder: bool) -> gio::Menu {
        let menu = gio::Menu::new();
        let key = tile.key();
        let item = |label: &str, action: &str| {
            let item = gio::MenuItem::new(Some(label), None);
            item.set_action_and_target_value(
                Some(&format!("grid.{action}")),
                Some(&key.to_variant()),
            );
            item
        };
        let opening = gio::Menu::new();
        opening.append_item(&item("Open", "open"));
        menu.append_section(None, &opening);
        let Tile::App(app) = tile else {
            return menu;
        };
        if apps::opens_more_windows(app) {
            opening.append_item(&item("New Window", "new-window"));
        }
        let own = gio::Menu::new();
        for action in app.list_actions() {
            if action != "new-window" {
                let item = gio::MenuItem::new(Some(&app.action_name(&action)), None);
                item.set_action_and_target_value(
                    Some("grid.run"),
                    Some(&(key.as_str(), action.as_str()).to_variant()),
                );
                own.append_item(&item);
            }
        }
        if own.n_items() > 0 {
            menu.append_section(None, &own);
        }
        let keeping = gio::Menu::new();
        if self.pinned().contains(&key) {
            keeping.append_item(&item("Unpin from Dock", "unpin"));
        } else if self.settings.is_some() {
            keeping.append_item(&item("Pin to Dock", "pin"));
        }
        if in_folder {
            keeping.append_item(&item("Remove from Folder", "take-out"));
        }
        menu.append_section(None, &keeping);
        menu
    }

    pub(super) fn offer_sorting(self: &Rc<Self>, x: f64, y: f64) {
        let menu = gio::Menu::new();
        menu.append(Some("Sort by Name"), Some("grid.sort"));
        let popover = gtk::PopoverMenu::from_model(Some(&menu));
        popover.set_parent(&self.root);
        popover.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
        popover.set_position(gtk::PositionType::Bottom);
        popover.set_halign(gtk::Align::Start);
        self.show_menu(popover.upcast_ref());
    }

    fn show_menu(self: &Rc<Self>, popover: &gtk::Popover) {
        let weak = Rc::downgrade(self);
        // Unparented once closed, after the item it chose has run.
        popover.connect_closed(move |popover| {
            if let Some(grid) = weak.upgrade() {
                grid.menu_open.set(false);
            }
            let popover = popover.clone();
            glib::idle_add_local_once(move || {
                if popover.parent().is_some() {
                    popover.unparent();
                }
            });
        });
        self.menu_open.set(true);
        menu::dress(&self.shell, popover, Opens::Downward);
        popover.popup();
    }
}
