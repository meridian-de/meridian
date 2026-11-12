//! The menus of the dock's icons, opened by a secondary click: an app's
//! newest notification while its icon has a dot, its windows, what its
//! desktop entry offers, pinning and quitting; a picture's Restore and
//! Close; a folder's, a drive's and the Trash's own.

use meridian_i18n::gettext;
use meridian_toolkit::{Keystroke, Keysym, MenuItem, View, headed_menu, menu, style::Style};

use super::{
    Message, Row, devices,
    items::{Item, Kind},
    trash,
};
use crate::{
    apps::{self, AppChoice},
    notice,
};

/// How wide an item of a menu gets, a long window title say, before the
/// rest is cut off.
const MENU_ITEM_WIDTH: f32 = 280.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Choice {
    Focus(u32),
    Close(u32),
    App(AppChoice),
    Quit,
    Open,
    OpenFile(String),
    EmptyTrash,
    Remove,
    Eject,
}

impl Row {
    pub(super) fn open_menu(&mut self, key: String) {
        let Some(item) = self.item(&key) else {
            return;
        };
        match item.kind {
            Kind::Launcher | Kind::Line | Kind::Space => return,
            Kind::Program => {
                self.press_program(&key, 3);
                return;
            }
            Kind::Minimized if item.windows.is_empty() => return,
            _ => {}
        }
        self.card_shown(&key, true);
        self.hold_for(key);
        self.grid_open = false;
    }

    pub(super) fn hold_for(&mut self, key: String) {
        self.hovered = None;
        self.menu = Some(key);
        self.zoom_to(false);
    }

    pub(super) fn menu_closed(&mut self) {
        self.head_dragged = None;
        if let Some(key) = self.menu.take() {
            self.card_shown(&key, false);
            self.program_closed(&key);
        }
        self.grid_open = false;
        let inside = self.pointer_inside;
        self.zoom_to(inside);
        self.hide_soon();
    }

    pub(super) fn notice_heard(&mut self, heard: notice::Heard) {
        if notice::menu_head_heard(&self.shell, heard, &mut self.head_dragged) {
            self.menu_closed();
        }
    }

    pub(super) fn chose(&mut self, key: &str, choice: Choice) {
        self.menu_closed();
        let wayland = &self.shell.wayland;
        match choice {
            Choice::Focus(id) => wayland.activate(id),
            Choice::Close(id) => wayland.close(id),
            Choice::Quit => {
                if let Some(item) = self.item(key) {
                    for window in self.windows_of(item) {
                        self.shell.wayland.close(window.id);
                    }
                }
            }
            Choice::App(AppChoice::NewWindow) => self.launch(key, true),
            Choice::App(AppChoice::Run(action)) => {
                if let Some(app) = self.item(key).and_then(|item| item.app.clone()) {
                    apps::run_action(&app, &action);
                }
            }
            Choice::App(AppChoice::Pin(true)) => {
                let mut ids = self.pinned();
                if !ids.iter().any(|id| id == key) {
                    ids.push(key.to_owned());
                    self.set_pinned(&ids);
                }
            }
            Choice::App(AppChoice::Pin(false)) => self.unpin(key),
            Choice::Open => match self.item(key).map(|item| item.kind) {
                Some(Kind::Device) => self.open_device(key),
                Some(Kind::Stack) => {
                    apps::open_uri(key.strip_prefix(super::STACK_KEY).unwrap_or(key));
                }
                Some(Kind::Trash) => self.pressed(key),
                _ => {}
            },
            Choice::OpenFile(uri) => apps::open_uri(&uri),
            Choice::EmptyTrash => trash::empty_trash(&self.shell),
            Choice::Remove => self.remove_folder(key),
            Choice::Eject => devices::eject(&self.shell, key),
        }
    }

    pub(super) fn menu_of(&self, style: &Style, item: &Item) -> Option<View<Message>> {
        if self.menu.as_ref() != Some(&item.key) {
            return None;
        }
        let escaped = |keystroke: &Keystroke| {
            (keystroke.pressed && keystroke.keysym == Keysym::Escape).then_some(Message::MenuClosed)
        };
        match item.kind {
            Kind::Applet => {
                return self
                    .applet_card(style, item)
                    .map(|card| card.on_key(escaped));
            }
            Kind::Program => {
                return self
                    .program_popup(style, item)
                    .map(|popup| popup.on_key(escaped));
            }
            Kind::Stack if self.grid_open => {
                return self
                    .folder_grid(style, item)
                    .map(|grid| grid.on_key(escaped));
            }
            _ => {}
        }
        let key = item.key.clone();
        let chosen = move |choice| Message::Chose(key.clone(), choice);
        let entry = |label: String, choice| MenuItem::new(label, chosen(choice));
        let sections = match item.kind {
            Kind::Trash => vec![vec![
                entry(gettext("Open"), Choice::Open),
                entry(gettext("Empty Trash…"), Choice::EmptyTrash),
            ]],
            Kind::Stack => vec![vec![
                entry(gettext("Open"), Choice::Open),
                entry(gettext("Remove from Dock"), Choice::Remove),
            ]],
            Kind::Device => {
                let mut items = vec![entry(gettext("Open"), Choice::Open)];
                match devices::ejects(&item.key) {
                    Some(true) => items.push(entry(gettext("Eject"), Choice::Eject)),
                    Some(false) => items.push(entry(gettext("Unmount"), Choice::Eject)),
                    None => {}
                }
                vec![items]
            }
            Kind::Minimized => {
                let id = *item.windows.first()?;
                vec![vec![
                    entry(gettext("Restore"), Choice::Focus(id)),
                    entry(gettext("Close"), Choice::Close(id)),
                ]]
            }
            Kind::App => self.app_menu(item),
            Kind::Launcher | Kind::Line | Kind::Space | Kind::Program | Kind::Applet => {
                return None;
            }
        };
        let head = (item.kind == Kind::App)
            .then(|| {
                notice::menu_head(
                    style,
                    &self.shell,
                    &item.key,
                    self.head_dragged,
                    Message::Notice,
                )
            })
            .flatten();
        let menu = match head {
            Some(head) => headed_menu(style, head, sections),
            None => menu(style, sections),
        };
        Some(menu.on_key(escaped))
    }

    fn app_menu(&self, item: &Item) -> Vec<Vec<MenuItem<Message>>> {
        let windows = self.windows_of(item);
        let key = item.key.clone();
        let chose = move |choice| Message::Chose(key.clone(), choice);
        let focusing: Vec<MenuItem<Message>> = windows
            .iter()
            .map(|window| {
                let title = if window.title.is_empty() {
                    &window.app_id
                } else {
                    &window.title
                };
                MenuItem::new(title.clone(), chose(Choice::Focus(window.id)))
                    .cut_short(MENU_ITEM_WIDTH)
            })
            .collect();
        let quit = if windows.len() > 1 {
            gettext("Quit All Windows")
        } else {
            gettext("Quit")
        };
        let quitting: Vec<MenuItem<Message>> = (!windows.is_empty())
            .then(|| MenuItem::new(quit, chose(Choice::Quit)))
            .into_iter()
            .collect();
        let Some(app) = &item.app else {
            return vec![focusing, quitting];
        };
        let pinned = if item.pinned {
            Some(true)
        } else {
            self.settings.as_ref().map(|_| false)
        };
        apps::app_menu_items(app, focusing, pinned, quitting, move |choice| {
            chose(Choice::App(choice))
        })
    }
}
