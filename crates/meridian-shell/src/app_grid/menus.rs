//! The menus of Show Apps: a secondary click or a long press on a tile opens
//! the tile's own, with what its app's desktop entry offers, pinning to the
//! dock, and leaving the folder it is in; one on nothing, a menu to sort the
//! tiles by name again.

use std::rc::Rc;

use adw::prelude::*;
use gtk::gdk;
use meridian_i18n::gettext;

use super::{AppGrid, Tile};
use crate::{
    apps,
    menu::{self, Opens},
    search::remember_started,
};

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
                    self.open_folder(&folder, 0);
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
                if let Some(settings) = &self.settings {
                    apps::pin_to_dock(settings, key, action == "pin");
                }
            }
            "take-out" => {
                let folder = self.open_folder.borrow().clone();
                if let (Some(folders), Some(folder)) = (&self.folders, folder) {
                    let gone = folder.take_out(folders, key);
                    self.keep_taken_out(&folder.id, key, gone);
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
        self.settings.as_ref().map_or_else(Vec::new, apps::pinned)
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
        let (weak, menu_tile) = (Rc::downgrade(self), tile.clone());
        click.connect_pressed(move |click, _, _, _| {
            if let (Some(grid), Some(button)) = (weak.upgrade(), click.widget()) {
                click.set_state(gtk::EventSequenceState::Claimed);
                grid.open_menu(&button, &menu_tile, in_folder, true);
            }
        });
        button.add_controller(click);

        let press = gtk::GestureLongPress::builder().touch_only(true).build();
        let (weak, tile) = (Rc::downgrade(self), tile.clone());
        press.connect_pressed(move |press, _, _| {
            if let (Some(grid), Some(button)) = (weak.upgrade(), press.widget()) {
                grid.held.set(true);
                grid.long_pressed.set(true);
                grid.pages_of(in_folder).set_interactive(false);
                grid.open_menu(&button, &tile, in_folder, false);
            }
        });
        let weak = Rc::downgrade(self);
        press.connect_end(move |_, _| {
            if let Some(grid) = weak.upgrade()
                && grid.held.replace(false)
            {
                grid.pages_of(in_folder).set_interactive(true);
                // Once the click of the finger lifting would have come.
                let weak = Rc::downgrade(&grid);
                glib::idle_add_local_once(move || {
                    if let Some(grid) = weak.upgrade() {
                        grid.long_pressed.set(false);
                    }
                });
            }
        });
        button.add_controller(press);
    }

    fn pages_of(&self, in_folder: bool) -> &adw::Carousel {
        if in_folder {
            &self.folder_pages
        } else {
            &self.carousel
        }
    }

    fn open_menu(self: &Rc<Self>, button: &gtk::Widget, tile: &Tile, in_folder: bool, grabs: bool) {
        let popover = gtk::PopoverMenu::from_model(Some(&self.menu_of(tile, in_folder)));
        popover.set_autohide(grabs);
        popover.set_parent(button);
        popover.set_position(gtk::PositionType::Bottom);
        self.show_menu(popover.upcast_ref());
    }

    pub(super) fn tile_clicked(&self) -> bool {
        if self.long_pressed.replace(false) {
            return false;
        }
        if self.menu_open.get() {
            self.close_menu();
            return false;
        }
        true
    }

    pub(super) fn close_menu(&self) {
        if let Some(popover) = self.menu.take() {
            popover.popdown();
        }
    }

    fn menu_of(&self, tile: &Tile, in_folder: bool) -> gio::Menu {
        let key = tile.key();
        let item = |label: &str, action: &str| {
            let item = gio::MenuItem::new(Some(label), None);
            item.set_action_and_target_value(
                Some(&format!("grid.{action}")),
                Some(&key.to_variant()),
            );
            item
        };
        let open = item(&gettext("Open"), "open");
        let Tile::App(app) = tile else {
            let menu = gio::Menu::new();
            menu.append_item(&open);
            return menu;
        };
        let leaving: &[gio::MenuItem] = if in_folder {
            &[item(&gettext("Remove from Folder"), "take-out")]
        } else {
            &[]
        };
        let pinned = self.settings.as_ref().map(|_| self.pinned().contains(&key));
        apps::app_menu(app, &key, "grid", &[open], pinned, leaving)
    }

    pub(super) fn offer_sorting(self: &Rc<Self>, x: f64, y: f64) {
        let menu = gio::Menu::new();
        menu.append(Some(&gettext("Sort by Name")), Some("grid.sort"));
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
                grid.menu.take();
            }
            let popover = popover.clone();
            glib::idle_add_local_once(move || {
                if popover.parent().is_some() {
                    popover.unparent();
                }
            });
        });
        self.menu_open.set(true);
        self.menu.replace(Some(popover.clone()));
        menu::dress(&self.shell, popover, Opens::Downward);
        popover.popup();
    }
}
