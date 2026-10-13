//! The keys of Show Apps: Escape closes, the arrows move a highlight among
//! the icons in use, those of the open folder's page shown, of what was
//! found or of the page shown, and Enter opens the one it is on. Page Up and
//! Page Down turn the pages, or the folder's.

use std::rc::Rc;

use adw::prelude::*;
use gtk::gdk;

use super::{AppGrid, Placed, drags::Board};

impl AppGrid {
    pub(super) fn key(self: &Rc<Self>, key: gdk::Key) -> glib::Propagation {
        // A menu a long press left open holds no keys of its own.
        if self.menu_open.get() && key == gdk::Key::Escape {
            self.close_menu();
            return glib::Propagation::Stop;
        }
        if self.folder_title.is_editing() || self.menu_open.get() {
            return glib::Propagation::Proceed;
        }
        match key {
            gdk::Key::Escape if self.folder_shown.get() => self.close_folder(),
            gdk::Key::Escape => self.close(),
            gdk::Key::Return | gdk::Key::KP_Enter => self.open_chosen(),
            gdk::Key::Left | gdk::Key::Right | gdk::Key::Up | gdk::Key::Down => self.step(key),
            gdk::Key::Page_Up | gdk::Key::Page_Down => {
                if let Some(board) = self.paged() {
                    self.turn_page(board, key == gdk::Key::Page_Down);
                }
            }
            _ => return glib::Propagation::Proceed,
        }
        glib::Propagation::Stop
    }

    pub(super) fn on_pages(&self) -> bool {
        !self.folder_shown.get() && self.search.text().is_empty()
    }

    fn paged(&self) -> Option<Board> {
        if self.folder_shown.get() {
            Some(Board::Folder)
        } else {
            self.on_pages().then_some(Board::Pages)
        }
    }

    fn in_use(&self) -> (Vec<Placed>, usize) {
        let Some(board) = self.paged() else {
            return (self.found.borrow().clone(), self.size.get().0);
        };
        let page = self.placed_on(board).get(self.shown_page(board)).cloned();
        (page.unwrap_or_default(), self.size_of(board).0)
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
        let paged = self.paged();
        let next = match (key, paged) {
            (gdk::Key::Left, Some(board)) if column == 0 => {
                return self.turn_page_on_row(board, false, row);
            }
            (gdk::Key::Right, Some(board)) if column == columns - 1 || at == last => {
                return self.turn_page_on_row(board, true, row);
            }
            (gdk::Key::Left, _) => at.saturating_sub(1),
            (gdk::Key::Right, _) => (at + 1).min(last),
            (gdk::Key::Up, _) if row > 0 => at - columns,
            // Under the end of a row shorter than the one above it, the
            // last tile.
            (gdk::Key::Down, _) if row < last / columns => (at + columns).min(last),
            _ => at,
        };
        self.choose(Some(&tiles[next].button));
    }

    fn turn_page_on_row(&self, board: Board, forward: bool, row: usize) {
        let columns = self.size_of(board).0;
        let page = self.shown_page(board);
        let Some(next) = (if forward {
            page.checked_add(1)
        } else {
            page.checked_sub(1)
        }) else {
            return;
        };
        let tile = self.placed_on(board).get(next).and_then(|tiles| {
            let wanted = row * columns + if forward { 0 } else { columns - 1 };
            tiles
                .get(wanted.min(tiles.len().saturating_sub(1)))
                .map(|placed| placed.button.clone())
        });
        if let Some(tile) = tile {
            self.show_page_of(board, next, true);
            self.choose(Some(&tile));
        }
    }

    fn turn_page(&self, board: Board, forward: bool) {
        let pages = self.placed_on(board);
        let page = self.shown_page(board);
        let at = self.chosen.borrow().as_ref().and_then(|chosen| {
            pages
                .get(page)?
                .iter()
                .position(|placed| placed.button == *chosen)
        });
        let next = if forward {
            (page + 1).min(pages.len().saturating_sub(1))
        } else {
            page.saturating_sub(1)
        };
        if next == page {
            return;
        }
        let tile = at.and_then(|at| {
            let tiles = pages.get(next)?;
            tiles
                .get(at.min(tiles.len().saturating_sub(1)))
                .map(|placed| placed.button.clone())
        });
        self.show_page_of(board, next, true);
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
