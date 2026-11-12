//! Dragging the tiles of Show Apps. One taken up gives up its place, the
//! others make room where it would go, and let go it stays there: on the
//! pages in an order kept from then on, in a folder in the folder's. On the
//! pages, an app let go on the middle of another goes into that folder, or
//! makes one with that app; held there, the folder opens to take it among
//! its apps. Carried off an open folder's card, an app leaves the folder for
//! the pages. Held at a side, a tile turns the page, past the last page to a
//! new one; let go on a page, it stays on it.
//!
//! On home a tile goes into the cell it is let go on, the others staying
//! where they are: one in that cell moves to the nearest free one on the
//! page, and with none free the tile goes back where it was.

use std::{collections::HashMap, rc::Rc, time::Duration};

use gio::prelude::*;

use super::{
    FOLDER, Grid, Message, Tile, cells, float, folder_key,
    folders::Folder,
    order::{self, Aim},
};
use crate::motion;

/// How near a side of the display a tile held there turns the page at
/// least, all the room beside the tiles doing so; and how long it is held
/// there before each, or on a folder before it opens.
const EDGE: f32 = 48.0;
const EDGE_WAIT: Duration = meridian_motion::SPRING_LOADING;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Board {
    Pages,
    Folder,
}

pub(super) struct Lifted {
    pub(super) key: String,
    pub(super) board: Option<Board>,
    pub(super) let_go: bool,
}

pub(super) struct Carried {
    pub(super) key: String,
    from: Option<Rc<Folder>>,
    pub(super) board: Board,
    others: Vec<Vec<String>>,
    hole: (usize, usize),
    pub(super) onto: Option<String>,
    at: (f32, f32),
    spread: Option<Spread>,
}

struct Spread {
    cells: HashMap<String, (usize, usize)>,
    from: (usize, usize),
    aside: Option<(String, usize)>,
}

pub(super) struct Landing {
    pub(super) key: String,
    pub(super) board: Board,
    pub(super) at: (f32, f32),
    pub(super) count: u64,
}

impl Grid {
    pub(super) fn lift(&mut self, key: &str, board: Option<Board>) {
        if self.lifted.is_some() {
            return;
        }
        self.menu = None;
        self.lifted = Some(Lifted {
            key: key.to_owned(),
            board,
            let_go: false,
        });
        if let Some(board) = board {
            self.take_up(key, board);
        }
    }

    fn take_up(&mut self, key: &str, board: Board) {
        let mut others = self.keys_on(board);
        let Some(hole) = others.iter().enumerate().find_map(|(page, keys)| {
            keys.iter()
                .position(|other| other == key)
                .map(|place| (page, place))
        }) else {
            return;
        };
        others[hole.0].remove(hole.1);
        let others = self.closed_up(board, others);
        let from = match board {
            Board::Folder => self.folder.clone(),
            Board::Pages => None,
        };
        let spread = self.spread_without(key).filter(|_| board == Board::Pages);
        let hole = spread.as_ref().map_or(hole, |spread| spread.from);
        self.carried = Some(Carried {
            key: key.to_owned(),
            from,
            board,
            others,
            hole,
            onto: None,
            at: (0.0, 0.0),
            spread,
        });
    }

    pub(super) fn put_down(&mut self) {
        self.turn_at_edge(None);
        self.open_when_held(None);
        self.carried = None;
        self.lifted = None;
        self.onto_found = None;
    }

    fn spread_without(&self, key: &str) -> Option<Spread> {
        self.home.as_ref()?;
        let mut cells = self.spread();
        let own = cells.remove(key);
        let folder = self.folder.as_ref().map(|folder| folder_key(&folder.id));
        let from = own
            .or_else(|| {
                let (page, slot) = *cells.get(folder.as_ref()?)?;
                self.free_after(&cells, (page, slot))
            })
            .unwrap_or_else(|| self.free_after(&cells, (0, 0)).unwrap_or((0, 0)));
        Some(Spread {
            cells,
            from,
            aside: None,
        })
    }

    fn free_after(
        &self,
        cells: &HashMap<String, (usize, usize)>,
        (page, slot): (usize, usize),
    ) -> Option<(usize, usize)> {
        let room = self.room_on(Board::Pages);
        let taken = |at: (usize, usize)| cells.values().any(|&cell| cell == at);
        let start = page * room + slot;
        (start..=start + cells.len())
            .map(|place| (place / room, place % room))
            .find(|&at| !taken(at))
    }

    fn tiles_on(&self, board: Board) -> Vec<&[Tile]> {
        match board {
            Board::Pages => self.pages.iter().map(Vec::as_slice).collect(),
            Board::Folder => {
                let (columns, rows) = self.folder_room;
                self.in_folder.chunks((columns * rows).max(1)).collect()
            }
        }
    }

    fn keys_on(&self, board: Board) -> Vec<Vec<String>> {
        self.tiles_on(board)
            .into_iter()
            .map(|page| page.iter().map(Tile::key).collect())
            .collect()
    }

    fn closed_up(&self, board: Board, pages: Vec<Vec<String>>) -> Vec<Vec<String>> {
        match board {
            Board::Pages => pages,
            Board::Folder => pages
                .concat()
                .chunks(self.room_on(board))
                .map(<[String]>::to_vec)
                .collect(),
        }
    }

    fn room_on(&self, board: Board) -> usize {
        let (columns, rows) = self.size_of(board);
        (columns * rows).max(1)
    }

    pub(super) fn page_count(&self, board: Board) -> usize {
        let carried = self
            .carried
            .as_ref()
            .is_some_and(|carried| carried.board == board && board == Board::Pages);
        self.tiles_on(board).len() + usize::from(carried)
    }

    pub(super) fn shown_page(&self, board: Board) -> usize {
        match board {
            Board::Pages => self.page,
            Board::Folder => self.folder_page,
        }
    }

    pub(super) fn show_page(&mut self, board: Board, index: usize) {
        let last = self.page_count(board).saturating_sub(1);
        match board {
            Board::Pages => self.page = index.min(last),
            Board::Folder => self.folder_page = index.min(last),
        }
    }

    pub(super) fn places(&self, board: Board) -> Option<HashMap<String, usize>> {
        let carried = self
            .carried
            .as_ref()
            .filter(|carried| carried.board == board)?;
        let room = self.room_on(board);
        if let Some(cells) = carried.cells_let_go() {
            return Some(
                cells
                    .into_iter()
                    .map(|(key, (page, slot))| (key, page * room + slot))
                    .collect(),
            );
        }
        let mut places = HashMap::new();
        for (page, keys) in carried.let_go_at(room).into_iter().enumerate() {
            for (place, key) in keys.into_iter().enumerate() {
                places.insert(key, page * room + place);
            }
        }
        Some(places)
    }

    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a few whole columns and rows, clamped"
    )]
    fn slot_at(&self, board: Board, x: f32, y: f32) -> (usize, f32) {
        let (columns, rows) = self.size_of(board);
        let (left, top) = self.corner_of(board);
        let across = ((x - left) / self.tiles.width()).clamp(0.0, float(columns));
        let column = (across as usize).min(columns.saturating_sub(1));
        let row = (((y - top) / self.tiles.height()).max(0.0) as usize).min(rows.saturating_sub(1));
        (row * columns + column, across - float(column))
    }

    pub(super) fn aim(&mut self, board: Board, x: f32, y: f32) {
        if board == Board::Folder {
            return self.aim_in_folder(x, y);
        }
        match self.carried.as_ref().map(|carried| carried.board) {
            None => return,
            // The folder closed under it some other way, as by Escape.
            Some(Board::Folder) => self.carry_out_of_folder(),
            Some(Board::Pages) => {}
        }
        self.aim_on(Board::Pages, x, y);
    }

    fn aim_on(&mut self, board: Board, x: f32, y: f32) {
        if board == Board::Pages
            && self
                .carried
                .as_ref()
                .is_some_and(|carried| carried.spread.is_some())
        {
            return self.aim_at_cell(x, y);
        }
        let shown = self.shown_page(board);
        let (slot, across) = self.slot_at(board, x, y);
        let room = self.room_on(board);
        let joins = self.folders.is_some();
        let Some(carried) = self.carried.as_mut() else {
            return;
        };
        carried.at = (x, y);
        let page: &[String] = carried.others.get(shown).map_or(&[], Vec::as_slice);
        let count = page.len();
        // The gap is on the page shown, a full page's last tile going on to
        // the next.
        let on_page = |place: usize| place.min(count).min(room - 1);
        let joins = joins && board == Board::Pages && !carried.key.starts_with(FOLDER);
        let hole = if carried.hole.0 == shown {
            on_page(carried.hole.1)
        } else {
            on_page(count)
        };
        carried.onto = None;
        carried.hole = (shown, hole);
        match order::aimed(slot, f64::from(across), hole, count, joins) {
            Aim::Before(place) => carried.hole = (shown, on_page(place)),
            Aim::Onto(other) => carried.onto = Some(page[other].clone()),
        }
        let onto = carried.onto.clone();
        self.turn_at_edge(Some(x));
        self.open_when_held(onto.filter(|onto| onto.starts_with(FOLDER)));
    }

    fn aim_at_cell(&mut self, x: f32, y: f32) {
        let shown = self.page;
        let (slot, across) = self.slot_at(Board::Pages, x, y);
        let size = self.size;
        let joins = self.folders.is_some();
        let Some(carried) = self.carried.as_mut() else {
            return;
        };
        let joins = joins && !carried.key.starts_with(FOLDER);
        let Some(spread) = carried.spread.as_mut() else {
            return;
        };
        carried.at = (x, y);
        carried.onto = None;
        spread.aside = None;
        let there = spread
            .cells
            .iter()
            .find(|(_, cell)| **cell == (shown, slot))
            .map(|(key, _)| key.clone());
        carried.hole = match there {
            None => (shown, slot),
            Some(other) if joins && (0.25..0.75).contains(&across) => {
                carried.onto = Some(other);
                spread.from
            }
            Some(other) => {
                let taken = |free: usize| {
                    free == slot || spread.cells.values().any(|&cell| cell == (shown, free))
                };
                match cells::nearest_free(slot, taken, size) {
                    Some(free) => {
                        spread.aside = Some((other, free));
                        (shown, slot)
                    }
                    None => spread.from,
                }
            }
        };
        let onto = carried.onto.clone();
        self.turn_at_edge(Some(x));
        self.open_when_held(onto.filter(|onto| onto.starts_with(FOLDER)));
    }

    fn aim_in_folder(&mut self, x: f32, y: f32) {
        if self.carried.is_none() {
            return;
        }
        let (left, top, width, height) = self.folder_card_bounds();
        let on_card = self.folder_shown
            && (left..left + width).contains(&x)
            && (top..top + height).contains(&y);
        if on_card
            && self
                .carried
                .as_ref()
                .is_some_and(|carried| carried.board == Board::Folder)
        {
            return self.aim_on(Board::Folder, x, y);
        }
        self.carry_out_of_folder();
        self.aim_on(Board::Pages, x, y);
    }

    fn carry_out_of_folder(&mut self) {
        let mut others = self.keys_on(Board::Pages);
        let folder = self.folder.as_ref().map(|folder| folder_key(&folder.id));
        let Some(carried) = self
            .carried
            .as_mut()
            .filter(|carried| carried.board == Board::Folder)
        else {
            return;
        };
        // Taken up on the pages, it is still among them.
        for page in &mut others {
            page.retain(|other| *other != carried.key);
        }
        carried.hole = others
            .iter()
            .enumerate()
            .find_map(|(page, keys)| {
                keys.iter()
                    .position(|other| Some(other) == folder.as_ref())
                    .map(|at| (page, at + 1))
            })
            .unwrap_or_else(|| end_of(&others));
        carried.others = others;
        carried.board = Board::Pages;
        carried.onto = None;
        let key = carried.key.clone();
        let spread = self.spread_without(&key);
        if let Some(carried) = self.carried.as_mut() {
            if let Some(spread) = &spread {
                carried.hole = spread.from;
            }
            carried.spread = spread;
        }
        self.turn_at_edge(None);
        if self.folder_shown {
            self.close_folder();
        }
    }

    pub(super) fn open_when_held(&mut self, folder: Option<String>) {
        if self.opening.as_ref().map(|(key, _)| key) == folder.as_ref() {
            return;
        }
        self.opening = folder.map(|folder| {
            let waiting = self
                .sender
                .after(EDGE_WAIT, Message::OpenHeld(folder.clone()));
            (folder, waiting)
        });
    }

    pub(super) fn carry_into_folder(&mut self, key: &str) {
        let folder = self
            .shown_folders
            .iter()
            .find(|folder| folder_key(&folder.id) == key)
            .cloned();
        let carried = self
            .carried
            .as_ref()
            .filter(|carried| carried.board == Board::Pages)
            .map(|carried| carried.key.clone());
        let (Some(folder), Some(carried)) = (folder, carried) else {
            return;
        };
        self.turn_at_edge(None);
        // With room for it, unless it is back in its own.
        let more = usize::from(!folder.holds(&carried));
        self.open_folder(&folder, more);
        let mut others = self.keys_on(Board::Folder);
        // Back in the folder it was taken out of, it is still there.
        for page in &mut others {
            page.retain(|other| *other != carried);
        }
        let others = self.closed_up(Board::Folder, others);
        if let Some(carried) = self.carried.as_mut() {
            carried.hole = end_of(&others);
            carried.others = others;
            carried.board = Board::Folder;
            carried.onto = None;
            carried.spread = None;
        }
    }

    pub(super) fn turn_at_edge(&mut self, x: Option<f32>) {
        let board = self.carried.as_ref().map(|carried| carried.board);
        let (left, right) = if board == Some(Board::Folder) {
            let (left, _, width, _) = self.folder_card_bounds();
            (left + EDGE, left + width - EDGE)
        } else {
            let (width, _) = self.display_size();
            let (left, _) = self.corner_in_page(Board::Pages);
            let right = left + float(self.size.0) * self.tiles.width();
            (left.max(EDGE), right.min(width - EDGE))
        };
        let forward = x.and_then(|x| {
            if x < left {
                Some(false)
            } else if x > right {
                Some(true)
            } else {
                None
            }
        });
        if self.turning.as_ref().map(|(way, _)| *way) == forward {
            return;
        }
        self.turning = forward
            .filter(|_| board.is_some())
            .map(|forward| (forward, self.sender.every(EDGE_WAIT, Message::EdgeTurn)));
    }

    pub(super) fn edge_turn(&mut self) {
        let (Some((forward, _)), Some(carried)) = (&self.turning, &self.carried) else {
            return;
        };
        let (forward, board, (x, y)) = (*forward, carried.board, carried.at);
        let page = self.shown_page(board);
        let next = if forward {
            page + 1
        } else {
            page.saturating_sub(1)
        };
        self.show_page(board, next);
        if self.shown_page(board) != page {
            self.aim_on(board, x, y);
        }
    }

    pub(super) fn drop_at(&mut self, board: Board, x: f32, y: f32) {
        self.aim(board, x, y);
        self.turn_at_edge(None);
        self.open_when_held(None);
        if let Some(lifted) = self.lifted.as_mut() {
            lifted.let_go = true;
        }
        let Some(carried) = self.carried.take() else {
            return;
        };
        // Into a folder on the pages, it has no place of its own to go to.
        let landing = carried
            .onto
            .is_none()
            .then(|| (carried.key.clone(), carried.board, carried.at));
        let left = match carried.board {
            Board::Folder => self.let_go_in_folder(carried),
            Board::Pages => self.let_go_on_pages(&carried),
        };
        if left {
            self.refresh();
            if let Some((key, board, at)) = landing {
                let count = self.landing.as_ref().map_or(0, |landing| landing.count + 1);
                self.landing = Some(Landing {
                    key,
                    board,
                    at,
                    count,
                });
            }
        }
    }

    fn let_go_in_folder(&mut self, carried: Carried) -> bool {
        let (Some(folders), Some(folder)) = (self.folders.clone(), self.folder.clone()) else {
            return false;
        };
        let apps: Vec<String> = carried.let_go_at(self.room_on(Board::Folder)).concat();
        let Carried { key, from, .. } = carried;
        let mut emptied = None;
        if let Some(from) = from.filter(|from| from.id != folder.id)
            && from.take_out(&folders, &key)
        {
            emptied = Some(folder_key(&from.id));
        }
        if !folder.holds(&key) {
            folder.add(&key);
            if self.home.is_some() {
                let mut cells = self.spread();
                cells.retain(|other, _| *other != key && Some(other) != emptied.as_ref());
                self.keep_cells(&cells);
            } else {
                let mut pages = self.keys_on(Board::Pages);
                for page in &mut pages {
                    page.retain(|other| *other != key && Some(other) != emptied.as_ref());
                }
                self.keep_pages(pages);
            }
        }
        folder.set_order(&apps);
        true
    }

    fn let_go_on_pages(&mut self, carried: &Carried) -> bool {
        let room = self.room_on(Board::Pages);
        let from_key = carried.from.as_ref().map(|from| folder_key(&from.id));
        if carried.onto.is_some() && carried.onto == from_key {
            // Back onto the folder it is in.
            return true;
        }
        if carried.spread.is_some() {
            return self.let_go_in_cell(carried);
        }
        let mut pages = match &carried.onto {
            Some(onto) => {
                let tile = self
                    .pages
                    .iter()
                    .flatten()
                    .find(|tile| tile.key() == *onto)
                    .cloned();
                let Some(folder) = tile.and_then(|tile| self.put_into_folder(&tile, &carried.key))
                else {
                    return false;
                };
                let mut pages = carried.others.clone();
                for page in &mut pages {
                    order::folded(page, onto, &folder, &carried.key);
                }
                pages
            }
            None => carried.let_go_at(room),
        };
        if let (Some(folders), Some(from)) = (&self.folders, &carried.from)
            && from.take_out(folders, &carried.key)
        {
            for page in &mut pages {
                page.retain(|other| Some(other) != from_key.as_ref());
            }
        }
        self.keep_pages(pages);
        true
    }

    fn let_go_in_cell(&mut self, carried: &Carried) -> bool {
        let Some(mut cells) = carried.cells_let_go() else {
            return false;
        };
        if let Some(onto) = &carried.onto {
            let tile = self
                .pages
                .iter()
                .flatten()
                .find(|tile| tile.key() == *onto)
                .cloned();
            let Some(folder) = tile.and_then(|tile| self.put_into_folder(&tile, &carried.key))
            else {
                return false;
            };
            cells.remove(&carried.key);
            if let Some(cell) = cells.remove(onto) {
                cells.insert(folder, cell);
            }
        }
        if let (Some(folders), Some(from)) = (&self.folders, &carried.from)
            && from.take_out(folders, &carried.key)
        {
            cells.remove(&folder_key(&from.id));
        }
        self.keep_cells(&cells);
        true
    }

    pub(super) fn dropped_on_found(&mut self, key: &str, dropped: &str) {
        self.onto_found = None;
        if let Some(lifted) = self.lifted.as_mut() {
            lifted.let_go = true;
        }
        let Some(tile) = self.found.iter().find(|tile| tile.key() == key).cloned() else {
            return;
        };
        if let Some(folder) = self.put_into_folder(&tile, dropped) {
            self.keep_folded(key, &folder, dropped);
            self.refresh();
        }
    }

    fn put_into_folder(&self, tile: &Tile, dropped: &str) -> Option<String> {
        let folders = self.folders.as_ref()?;
        match tile {
            Tile::App(app) => {
                let id = gio::prelude::AppInfoExt::id(app)?;
                if id == dropped {
                    return None;
                }
                let searchable = |wanted: &str| {
                    self.apps
                        .iter()
                        .find(|(app, _)| {
                            gio::prelude::AppInfoExt::id(app).is_some_and(|id| id == wanted)
                        })
                        .map(|(_, searchable)| searchable)
                };
                let name = searchable(&id)
                    .zip(searchable(dropped))
                    .and_then(|(first, second)| super::folders::shared_name(first, second));
                Some(folder_key(&super::folders::make(
                    folders, &id, dropped, name,
                )))
            }
            Tile::Folder(folder) => {
                if folder.holds(dropped) {
                    return None;
                }
                folder.add(dropped);
                Some(folder_key(&folder.id))
            }
        }
    }

    fn orders(&self) -> Option<&gio::Settings> {
        self.settings
            .as_ref()
            .filter(|settings| motion::has_key(settings, order::KEY))
    }

    pub(super) fn kept_order(&self) -> Vec<String> {
        self.orders().map_or_else(Vec::new, |settings| {
            settings
                .strv(order::KEY)
                .iter()
                .map(ToString::to_string)
                .collect()
        })
    }

    fn keep_order(&self, order: &[String]) -> bool {
        let order: Vec<&str> = order.iter().map(String::as_str).collect();
        self.orders()
            .is_some_and(|settings| settings.set_strv(order::KEY, order).is_ok())
    }

    fn keep_pages(&self, pages: Vec<Vec<String>>) -> bool {
        self.keep_order(&order::kept(&order::flowed(
            pages,
            self.room_on(Board::Pages),
        )))
    }

    fn keep_folded(&self, onto: &str, folder: &str, dropped: &str) {
        let mut order = self.kept_order();
        if !order.is_empty() {
            order::folded(&mut order, onto, folder, dropped);
            self.keep_order(&order);
        }
    }

    pub(super) fn keep_taken_out(&self, id: &str, app: &str, gone: bool) {
        if self.home.is_some() {
            let mut cells = self.spread();
            let folder = folder_key(id);
            let Some(&at) = cells.get(&folder) else {
                return;
            };
            let to = if gone {
                cells.remove(&folder);
                Some(at)
            } else {
                self.free_after(&cells, at)
            };
            if let Some(to) = to {
                cells.insert(app.to_owned(), to);
                self.keep_cells(&cells);
            }
            return;
        }
        let mut order = self.kept_order();
        if !order.is_empty() {
            order::taken_out(&mut order, &folder_key(id), app, gone);
            self.keep_order(&order);
        }
    }

    pub(super) fn sort_by_name(&mut self) {
        self.menu = None;
        if self.home.is_some() {
            if let Some(mobile) = self
                .mobile()
                .filter(|mobile| motion::has_key(mobile, cells::KEY))
            {
                mobile.reset(cells::KEY);
            }
        } else if let Some(settings) = self.orders() {
            settings.reset(order::KEY);
        }
        self.refresh();
    }
}

impl Carried {
    fn cells_let_go(&self) -> Option<HashMap<String, (usize, usize)>> {
        let spread = self.spread.as_ref()?;
        let mut cells = spread.cells.clone();
        if let Some((other, free)) = &spread.aside
            && let Some(cell) = cells.get_mut(other)
        {
            cell.1 = *free;
        }
        cells.insert(self.key.clone(), self.hole);
        Some(cells)
    }

    fn let_go_at(&self, room: usize) -> Vec<Vec<String>> {
        if self.board == Board::Folder {
            // A folder's apps are one list, the pages only cut from it.
            let mut keys = self.others.concat();
            let at = (self.hole.0 * room + self.hole.1).min(keys.len());
            keys.insert(at, self.key.clone());
            return keys.chunks(room.max(1)).map(<[String]>::to_vec).collect();
        }
        let mut pages = self.others.clone();
        let (page, place) = self.hole;
        if page >= pages.len() {
            pages.resize_with(page + 1, Vec::new);
        }
        let keys = &mut pages[page];
        keys.insert(place.min(keys.len()), self.key.clone());
        order::flowed(pages, room)
    }
}

fn end_of(pages: &[Vec<String>]) -> (usize, usize) {
    pages
        .len()
        .checked_sub(1)
        .map_or((0, 0), |last| (last, pages[last].len()))
}
