//! The keys of Show Apps: Escape closes, the arrows move a highlight among
//! the icons in use, those of the open folder, of what was found or of the
//! page shown, and Enter opens the one it is on.

use std::rc::Rc;

use adw::prelude::*;
use gtk::gdk;

use super::{AppGrid, FOLDER_COLUMNS, Placed};

impl AppGrid {
    pub(super) fn key(self: &Rc<Self>, key: gdk::Key) -> glib::Propagation {
        if self.folder_title.is_editing() || self.menu_open.get() {
            return glib::Propagation::Proceed;
        }
        match key {
            gdk::Key::Escape if self.folder_shown.get() => self.close_folder(),
            gdk::Key::Escape => self.close(),
            gdk::Key::Return | gdk::Key::KP_Enter => self.open_chosen(),
            gdk::Key::Left | gdk::Key::Right | gdk::Key::Up | gdk::Key::Down => self.step(key),
            gdk::Key::Page_Up if self.on_pages() => self.turn_page(false),
            gdk::Key::Page_Down if self.on_pages() => self.turn_page(true),
            _ => return glib::Propagation::Proceed,
        }
        glib::Propagation::Stop
    }

    pub(super) fn on_pages(&self) -> bool {
        !self.folder_shown.get() && self.search.text().is_empty()
    }

    fn in_use(&self) -> (Vec<Placed>, usize) {
        let columns = self.size.get().0;
        if self.folder_shown.get() {
            let tiles = self.in_folder.borrow().clone();
            let across = tiles.len().clamp(1, FOLDER_COLUMNS);
            (tiles, across)
        } else if self.search.text().is_empty() {
            let page = self.pages.borrow().get(self.page.get()).cloned();
            (page.unwrap_or_default(), columns)
        } else {
            (self.found.borrow().clone(), columns)
        }
    }

    pub(super) fn choose(&self, tile: Option<&gtk::Button>) {
        if let Some(was) = self.chosen.replace(tile.cloned()) {
            was.remove_css_class("chosen");
        }
        if let Some(tile) = tile {
            tile.add_css_class("chosen");
        }
    }

    fn step(&self, key: gdk::Key) {
        let (tiles, columns) = self.in_use();
        let Some(last) = tiles.len().checked_sub(1) else {
            return;
        };
        let at = self
            .chosen
            .borrow()
            .as_ref()
            .and_then(|chosen| tiles.iter().position(|placed| placed.button == *chosen));
        let Some(at) = at else {
            self.choose(Some(&tiles[0].button));
            return;
        };
        let (row, column) = (at / columns, at % columns);
        let next = match key {
            gdk::Key::Left if column == 0 && self.on_pages() => {
                return self.turn_page_on_row(false, row);
            }
            gdk::Key::Right if (column == columns - 1 || at == last) && self.on_pages() => {
                return self.turn_page_on_row(true, row);
            }
            gdk::Key::Left => at.saturating_sub(1),
            gdk::Key::Right => (at + 1).min(last),
            gdk::Key::Up if row > 0 => at - columns,
            // Under the end of a row shorter than the one above it, the
            // last tile.
            gdk::Key::Down if row < last / columns => (at + columns).min(last),
            _ => at,
        };
        self.choose(Some(&tiles[next].button));
        if self.folder_shown.get() {
            self.show_chosen_in_folder();
        }
    }

    fn turn_page_on_row(&self, forward: bool, row: usize) {
        let columns = self.size.get().0;
        let page = self.page.get();
        let Some(next) = (if forward {
            page.checked_add(1)
        } else {
            page.checked_sub(1)
        }) else {
            return;
        };
        let tile = self.pages.borrow().get(next).and_then(|tiles| {
            let wanted = row * columns + if forward { 0 } else { columns - 1 };
            tiles
                .get(wanted.min(tiles.len().saturating_sub(1)))
                .map(|placed| placed.button.clone())
        });
        if let Some(tile) = tile {
            self.show_page(next, true);
            self.choose(Some(&tile));
        }
    }

    fn turn_page(&self, forward: bool) {
        let page = self.page.get();
        let at = self.chosen.borrow().as_ref().and_then(|chosen| {
            self.pages
                .borrow()
                .get(page)?
                .iter()
                .position(|placed| placed.button == *chosen)
        });
        let next = if forward {
            (page + 1).min(self.pages.borrow().len().saturating_sub(1))
        } else {
            page.saturating_sub(1)
        };
        if next == page {
            return;
        }
        let tile = at.and_then(|at| {
            let pages = self.pages.borrow();
            let tiles = pages.get(next)?;
            tiles
                .get(at.min(tiles.len().saturating_sub(1)))
                .map(|placed| placed.button.clone())
        });
        self.show_page(next, true);
        self.choose(tile.as_ref());
    }

    pub(super) fn show_page(&self, index: usize, moving: bool) {
        let Some(last) = self.carousel.n_pages().checked_sub(1) else {
            self.page.set(0);
            return;
        };
        let index = u32::try_from(index).unwrap_or(last).min(last);
        self.page.set(index as usize);
        self.carousel
            .scroll_to(&self.carousel.nth_page(index), moving);
    }

    fn open_chosen(&self) {
        let Some(chosen) = self.chosen.borrow().clone() else {
            return;
        };
        let in_folder = self.folder_shown.get();
        chosen.emit_clicked();
        if !in_folder && self.folder_shown.get() {
            let first = self
                .in_folder
                .borrow()
                .first()
                .map(|placed| placed.button.clone());
            self.choose(first.as_ref());
        }
    }
}
