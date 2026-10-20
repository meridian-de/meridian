//! The keys of Show Apps: Escape closes, the arrows move a highlight among
//! the icons in use, those of the open folder's page shown, of what was
//! found or of the page shown, and Enter opens the one it is on. Page Up and
//! Page Down turn the pages, or the folder's.

use meridian_toolkit::{Keystroke, Keysym};

use super::{Grid, Message, Tile, drags::Board};

pub(super) fn struck(keystroke: &Keystroke) -> Option<Message> {
    let taken = matches!(
        keystroke.keysym,
        Keysym::Escape
            | Keysym::Return
            | Keysym::KP_Enter
            | Keysym::Left
            | Keysym::Right
            | Keysym::Up
            | Keysym::Down
            | Keysym::Page_Up
            | Keysym::Page_Down
    );
    (keystroke.pressed && taken).then_some(Message::Key(keystroke.keysym))
}

impl Grid {
    pub(super) fn key(&mut self, keysym: Keysym) {
        // A menu a long press left open holds no keys of its own.
        if self.menu.is_some() {
            if keysym == Keysym::Escape {
                self.menu = None;
            }
            return;
        }
        match keysym {
            Keysym::Escape if self.folder_shown => self.close_folder(),
            Keysym::Escape => self.close(),
            Keysym::Return | Keysym::KP_Enter => self.open_chosen(),
            Keysym::Page_Up | Keysym::Page_Down => {
                if let Some(board) = self.in_use() {
                    self.turn_page(board, keysym == Keysym::Page_Down);
                }
            }
            _ => self.step(keysym),
        }
    }

    pub(super) fn in_use(&self) -> Option<Board> {
        if self.folder_shown {
            Some(Board::Folder)
        } else {
            self.on_pages().then_some(Board::Pages)
        }
    }

    fn tiles_in_use(&self) -> (Vec<String>, usize) {
        let Some(board) = self.in_use() else {
            return (self.found.iter().map(Tile::key).collect(), self.size.0);
        };
        (
            self.keys_of_page(board, self.shown_page(board)),
            self.size_of(board).0,
        )
    }

    fn keys_of_page(&self, board: Board, page: usize) -> Vec<String> {
        let (columns, rows) = self.size_of(board);
        let tiles = match board {
            Board::Pages => self.pages.get(page).map(Vec::as_slice),
            Board::Folder => self.in_folder.chunks((columns * rows).max(1)).nth(page),
        };
        tiles.unwrap_or_default().iter().map(Tile::key).collect()
    }

    fn step(&mut self, keysym: Keysym) {
        let (tiles, columns) = self.tiles_in_use();
        let Some(last) = tiles.len().checked_sub(1) else {
            return;
        };
        let at = self
            .chosen
            .as_ref()
            .and_then(|chosen| tiles.iter().position(|key| key == chosen));
        let Some(at) = at else {
            self.chosen = Some(tiles[0].clone());
            return;
        };
        let (row, column) = (at / columns, at % columns);
        let next = match (keysym, self.in_use()) {
            (Keysym::Left, Some(board)) if column == 0 => {
                return self.turn_page_on_row(board, false, row);
            }
            (Keysym::Right, Some(board)) if column == columns - 1 || at == last => {
                return self.turn_page_on_row(board, true, row);
            }
            (Keysym::Left, _) => at.saturating_sub(1),
            (Keysym::Right, _) => (at + 1).min(last),
            (Keysym::Up, _) if row > 0 => at - columns,
            // Under the end of a row shorter than the one above it, the
            // last tile.
            (Keysym::Down, _) if row < last / columns => (at + columns).min(last),
            _ => at,
        };
        self.chosen = Some(tiles[next].clone());
    }

    fn turn_page_on_row(&mut self, board: Board, forward: bool, row: usize) {
        let columns = self.size_of(board).0;
        let page = self.shown_page(board);
        let Some(next) = (if forward {
            page.checked_add(1)
        } else {
            page.checked_sub(1)
        }) else {
            return;
        };
        let tiles = self.keys_of_page(board, next);
        let wanted = row * columns + if forward { 0 } else { columns - 1 };
        if let Some(tile) = tiles.get(wanted.min(tiles.len().saturating_sub(1))) {
            self.chosen = Some(tile.clone());
            self.show_page(board, next);
        }
    }

    fn turn_page(&mut self, board: Board, forward: bool) {
        let page = self.shown_page(board);
        let at = self.chosen.as_ref().and_then(|chosen| {
            self.keys_of_page(board, page)
                .iter()
                .position(|key| key == chosen)
        });
        let next = if forward {
            page + 1
        } else {
            page.saturating_sub(1)
        };
        self.show_page(board, next);
        let next = self.shown_page(board);
        if next == page {
            return;
        }
        let tiles = self.keys_of_page(board, next);
        self.chosen = at.and_then(|at| tiles.get(at.min(tiles.len().saturating_sub(1))).cloned());
    }

    fn open_chosen(&mut self) {
        let Some(chosen) = self.chosen.clone() else {
            return;
        };
        let in_folder = self.folder_shown;
        self.open_tile(&chosen);
        if !in_folder && self.folder_shown {
            self.chosen = self.in_folder.first().map(Tile::key);
        }
    }
}
