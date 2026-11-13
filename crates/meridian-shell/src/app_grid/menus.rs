//! The menus of Show Apps: a secondary click or a long press on a tile opens
//! the tile's own, with its app's newest notification while it has a dot,
//! what its app's desktop entry offers, pinning to the dock, leaving the
//! folder it is in, and its app's page in the software manager where one
//! can show it; one on nothing, a menu to sort the tiles by name again.

use meridian_i18n::gettext;
use meridian_toolkit::{Keysym, MenuItem, View, headed_menu, menu, menu_at, style::Style};

use super::{Grid, Message, Tile, drags::Board};
use crate::{
    apps::{self, AppChoice},
    notice,
};

pub(super) enum Menu {
    Tile {
        key: String,
        board: Option<Board>,
        grabs: bool,
    },
    Pages(f32, f32),
}

impl Grid {
    pub(super) fn open_menu(&mut self, key: String, board: Option<Board>, grabs: bool) {
        self.menu = Some(Menu::Tile { key, board, grabs });
    }

    pub(super) fn offer_sorting(&mut self, x: f32, y: f32) {
        if self.menu.take().is_some() {
            return;
        }
        if self.on_pages() {
            self.menu = Some(Menu::Pages(x, y));
        } else {
            self.close();
        }
    }

    pub(super) fn tile_menu(
        &self,
        style: &Style,
        key: &str,
        board: Option<Board>,
    ) -> Option<(View<Message>, bool)> {
        let Some(Menu::Tile {
            key: open,
            board: on,
            grabs,
        }) = &self.menu
        else {
            return None;
        };
        if open != key || *on != board {
            return None;
        }
        let open = MenuItem::new(gettext("Open"), Message::Opened(key.to_owned()));
        let sections = match self.tile_by_key(key)? {
            Tile::Folder(_) => vec![vec![open]],
            Tile::App(app) => {
                let mut last = Vec::new();
                if board == Some(Board::Folder) {
                    last.push(MenuItem::new(
                        gettext("Remove from Folder"),
                        Message::TakeOut(key.to_owned()),
                    ));
                }
                if apps::page_shown_by(&app).is_some() {
                    last.push(MenuItem::new(
                        gettext("App Details"),
                        Message::Details(key.to_owned()),
                    ));
                }
                let pinned = self
                    .settings
                    .as_ref()
                    .map(|_| self.pinned().iter().any(|pinned| pinned == key));
                let chosen = key.to_owned();
                apps::app_menu_items(&app, vec![open], pinned, last, move |choice| {
                    Message::AppChose(chosen.clone(), choice)
                })
            }
        };
        let head = board
            .filter(|_| matches!(self.tile_by_key(key), Some(Tile::App(_))))
            .and_then(|_| {
                notice::menu_head(style, &self.shell, key, self.head_dragged, Message::Notice)
            });
        let menu = match head {
            Some(head) => headed_menu(style, head, sections),
            None => menu(style, sections),
        };
        let menu = menu.on_key(|keystroke| {
            (keystroke.pressed && keystroke.keysym == Keysym::Escape).then_some(Message::MenuClosed)
        });
        Some((menu, *grabs))
    }

    pub(super) fn menu_closed(&mut self) {
        self.menu = None;
        self.head_dragged = None;
    }

    pub(super) fn notice_heard(&mut self, heard: notice::Heard) {
        if notice::menu_head_heard(&self.shell, heard, &mut self.head_dragged) {
            self.close();
        }
    }

    pub(super) fn pages_menu(&self, style: &Style) -> Option<View<Message>> {
        let Some(Menu::Pages(x, y)) = self.menu else {
            return None;
        };
        let sort = MenuItem::new(gettext("Sort by Name"), Message::SortByName);
        Some(menu_at(
            (x, y),
            true,
            menu(style, [vec![sort]]),
            Message::MenuClosed,
        ))
    }

    pub(super) fn app_chose(&mut self, key: &str, choice: &AppChoice) {
        self.menu = None;
        let Some(Tile::App(app)) = self.tile_by_key(key) else {
            return;
        };
        match choice {
            AppChoice::Pin(pinned) => self.pin(key, *pinned),
            AppChoice::NewWindow => {
                apps::launch(&app, true);
                self.started(&app);
            }
            AppChoice::Run(action) => {
                apps::run_action(&app, action);
                self.started(&app);
            }
        }
    }

    pub(super) fn show_details(&mut self, key: &str) {
        self.menu = None;
        if let Some(Tile::App(app)) = self.tile_by_key(key) {
            apps::show_page(&app);
            self.close();
        }
    }

    pub(super) fn take_out(&mut self, key: &str) {
        self.menu = None;
        if let (Some(folders), Some(folder)) = (&self.folders, self.folder.clone()) {
            let gone = folder.take_out(folders, key);
            self.keep_taken_out(&folder.id, key, gone);
            self.refresh();
        }
    }

    /// The apps pinned to the dock: home's the Mobile display's own few.
    pub(super) fn pinned(&self) -> Vec<String> {
        crate::mobile::docked(self.settings.as_ref(), self.home_mobile())
    }

    fn pin(&self, key: &str, pinned: bool) {
        crate::mobile::dock_app(self.settings.as_ref(), self.home_mobile(), key, pinned);
    }

    fn home_mobile(&self) -> Option<&gio::Settings> {
        self.home.as_ref().and_then(|home| home.mobile.as_ref())
    }
}
