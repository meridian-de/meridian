//! Dragging the tiles of Show Apps. One taken up gives up its place, the
//! others make room where it would go, and let go it stays there: on the
//! pages in an order kept from then on, in a folder in the folder's. On the
//! pages, an app let go on the middle of another goes into that folder, or
//! makes one with that app; held there, the folder opens to take it among
//! its apps. Carried off an open folder's card, an app leaves the folder for
//! the pages. Held at a side, a tile turns the page.

use std::{collections::HashMap, rc::Rc, time::Duration};

use adw::prelude::*;
use gtk::{gdk, graphene};

use super::{
    AppGrid, FOLDER, ICON_SIZE, Placed, TILE_WIDTH, Tile, folder_key,
    folders::Folder,
    order::{self, Aim},
    page::TilePage,
};
use crate::motion;

/// How near a side of the display a tile held there turns the page at
/// least, all the room beside the tiles doing so; and how long it is held
/// there before each, or on a folder before it opens.
const EDGE: f64 = 48.0;
const EDGE_WAIT: Duration = Duration::from_millis(700);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Board {
    Pages,
    Folder,
}

pub(super) struct Carried {
    key: String,
    from: Option<Rc<Folder>>,
    board: Board,
    others: Vec<String>,
    hole: usize,
    onto: Option<String>,
    at: (f64, f64),
}

impl AppGrid {
    pub(super) fn lets_drag(
        self: &Rc<Self>,
        button: &gtk::Button,
        tile: &Tile,
        board: Option<Board>,
    ) {
        let key = tile.key();
        if key.is_empty() {
            return;
        }
        let source = gtk::DragSource::new();
        source.set_actions(gdk::DragAction::MOVE);
        let dragged = key.clone();
        // A finger picks a tile up only once held long on it; moved at once,
        // it turns the pages.
        let weak = Rc::downgrade(self);
        source.connect_prepare(move |source, _, _| {
            let touch = source
                .current_event_device()
                .is_some_and(|device| device.source() == gdk::InputSource::Touchscreen);
            let held = weak.upgrade().is_some_and(|grid| grid.held.get());
            (!touch || held).then(|| gdk::ContentProvider::for_value(&dragged.to_value()))
        });
        let weak = Rc::downgrade(self);
        source.connect_drag_begin(move |source, _| {
            let Some(button) = source.widget() else {
                return;
            };
            // Its icon as it is drawn, before the tile is cleared.
            let icon = button
                .first_child()
                .and_then(|content| content.first_child());
            if let Some(icon) = icon {
                let drawn = gtk::WidgetPaintable::new(Some(&icon)).current_image();
                source.set_icon(Some(&drawn), ICON_SIZE / 2, ICON_SIZE / 2);
            }
            button.add_css_class("dragged");
            let Some(grid) = weak.upgrade() else {
                return;
            };
            grid.close_menu();
            if let Some(board) = board {
                grid.take_up(&key, board);
            }
        });
        let weak = Rc::downgrade(self);
        source.connect_drag_end(move |source, _, _| {
            if let Some(button) = source.widget() {
                button.remove_css_class("dragged");
            }
            if let Some(grid) = weak.upgrade() {
                grid.put_down();
            }
        });
        button.add_controller(source);
        if let Some(board) = board {
            self.holds_still(button, board);
        }
    }

    fn holds_still(self: &Rc<Self>, button: &gtk::Button, board: Board) {
        let press = gtk::GestureDrag::builder()
            .button(gdk::BUTTON_PRIMARY)
            .build();
        let weak = Rc::downgrade(self);
        press.connect_drag_begin(move |_, _, _| {
            if let Some(grid) = weak.upgrade() {
                grid.carousel_of(board).set_allow_mouse_drag(false);
            }
        });
        let weak = Rc::downgrade(self);
        press.connect_drag_end(move |_, _, _| {
            if let Some(grid) = weak.upgrade() {
                grid.carousel_of(board).set_allow_mouse_drag(true);
            }
        });
        button.add_controller(press);
    }

    pub(super) fn takes_carried(self: &Rc<Self>) {
        let target = gtk::DropTarget::new(glib::Type::STRING, gdk::DragAction::MOVE);
        let weak = Rc::downgrade(self);
        target.connect_motion(move |_, x, y| match weak.upgrade() {
            Some(grid) if grid.aim(Board::Pages, x, y) => gdk::DragAction::MOVE,
            _ => gdk::DragAction::empty(),
        });
        let weak = Rc::downgrade(self);
        target.connect_leave(move |_| {
            if let Some(grid) = weak.upgrade() {
                grid.turn_at_edge(None);
                grid.open_when_held(None);
            }
        });
        let weak = Rc::downgrade(self);
        target.connect_drop(move |_, _, x, y| {
            weak.upgrade()
                .is_some_and(|grid| grid.aim(Board::Pages, x, y) && grid.let_go())
        });
        self.root.add_controller(target);
    }

    pub(super) fn takes_carried_in_folder(self: &Rc<Self>) {
        let target = gtk::DropTarget::new(glib::Type::STRING, gdk::DragAction::MOVE);
        let weak = Rc::downgrade(self);
        target.connect_motion(move |_, x, y| match weak.upgrade() {
            Some(grid) if grid.aim_in_folder(x, y) => gdk::DragAction::MOVE,
            _ => gdk::DragAction::empty(),
        });
        let weak = Rc::downgrade(self);
        target.connect_leave(move |_| {
            if let Some(grid) = weak.upgrade() {
                grid.turn_at_edge(None);
            }
        });
        let weak = Rc::downgrade(self);
        target.connect_drop(move |_, _, x, y| {
            weak.upgrade()
                .is_some_and(|grid| grid.aim_in_folder(x, y) && grid.let_go())
        });
        self.folder_layer.add_controller(target);
    }

    fn take_up(&self, key: &str, board: Board) {
        let mut others = self.keys_on(board);
        let Some(hole) = others.iter().position(|other| other == key) else {
            return;
        };
        others.remove(hole);
        let from = match board {
            Board::Folder => self.open_folder.borrow().clone(),
            Board::Pages => None,
        };
        self.carried.replace(Some(Carried {
            key: key.to_owned(),
            from,
            board,
            others,
            hole,
            onto: None,
            at: (0.0, 0.0),
        }));
    }

    fn put_down(self: &Rc<Self>) {
        for board in [Board::Pages, Board::Folder] {
            self.carousel_of(board).set_allow_mouse_drag(true);
        }
        self.turn_at_edge(None);
        self.open_when_held(None);
        if self.carried.take().is_some() {
            self.make_room();
        }
        // Kept while the drag it began went on.
        if !self.folder_shown.get() {
            self.folder_window.set_visible(false);
        }
    }

    pub(super) fn carousel_of(&self, board: Board) -> &adw::Carousel {
        match board {
            Board::Pages => &self.carousel,
            Board::Folder => &self.folder_pages,
        }
    }

    /// What fills the window `board` is in, whose points are those of the
    /// window. Both windows cover the same display, so a point is the same
    /// in either.
    fn window_of(&self, board: Board) -> &gtk::Widget {
        match board {
            Board::Pages => self.root.upcast_ref(),
            Board::Folder => self.folder_layer.upcast_ref(),
        }
    }

    pub(super) fn placed_on(&self, board: Board) -> Vec<Vec<Placed>> {
        match board {
            Board::Pages => self.pages.borrow().clone(),
            Board::Folder => {
                let (columns, rows) = self.folder_room.get();
                self.in_folder
                    .borrow()
                    .chunks(columns * rows)
                    .map(<[_]>::to_vec)
                    .collect()
            }
        }
    }

    fn keys_on(&self, board: Board) -> Vec<String> {
        self.placed_on(board)
            .iter()
            .flatten()
            .map(|placed| placed.tile.key())
            .collect()
    }

    pub(super) fn size_of(&self, board: Board) -> (usize, usize) {
        match board {
            Board::Pages => self.size.get(),
            Board::Folder => self.folder_room.get(),
        }
    }

    pub(super) fn shown_page(&self, board: Board) -> usize {
        match board {
            Board::Pages => self.page.get(),
            Board::Folder => self.folder_page.get(),
        }
    }

    pub(super) fn show_page_of(&self, board: Board, index: usize, moving: bool) {
        match board {
            Board::Pages => self.show_page(index, moving),
            Board::Folder => self.show_folder_page(index, moving),
        }
    }

    fn page_at(&self, board: Board, index: usize) -> Option<TilePage> {
        let carousel = self.carousel_of(board);
        let index = u32::try_from(index).ok()?;
        (index < carousel.n_pages())
            .then(|| carousel.nth_page(index).downcast().ok())
            .flatten()
    }

    fn aim(self: &Rc<Self>, board: Board, x: f64, y: f64) -> bool {
        let on = self.carried.borrow().as_ref().map(|carried| carried.board);
        match on {
            None => return false,
            // The folder closed under it some other way, as by Escape.
            Some(Board::Folder) if board == Board::Pages => self.carry_out_of_folder(),
            Some(on) if on != board => return true,
            Some(_) => {}
        }
        let shown = self.shown_page(board);
        let point = graphene::Point::new(x as f32, y as f32);
        let (Some(page), Some(point)) = (
            self.page_at(board, shown),
            self.window_of(board)
                .compute_point(self.carousel_of(board), &point),
        ) else {
            return false;
        };
        let (slot, across) = page.slot_at(f64::from(point.x()), f64::from(point.y()));
        let (columns, rows) = self.size_of(board);
        let first = shown * columns * rows;
        let (changed, onto) = {
            let mut carried = self.carried.borrow_mut();
            let Some(carried) = carried.as_mut() else {
                return false;
            };
            carried.at = (x, y);
            let count = carried.others.len();
            // The gap is on the page shown, its last tile going on to the
            // next or its first back to the one before.
            let on_page =
                |hole: usize| hole.max(first).min((first + columns * rows - 1).min(count));
            let joins =
                board == Board::Pages && self.folders.is_some() && !carried.key.starts_with(FOLDER);
            let was = (carried.hole, carried.onto.take());
            carried.hole = on_page(carried.hole);
            match order::aimed(first + slot, across, carried.hole, count, joins) {
                Aim::Before(hole) => carried.hole = on_page(hole),
                Aim::Onto(other) => carried.onto = Some(carried.others[other].clone()),
            }
            (
                was != (carried.hole, carried.onto.clone()),
                carried.onto.clone(),
            )
        };
        if changed {
            self.make_room();
        }
        self.turn_at_edge(Some(x));
        self.open_when_held(onto.filter(|onto| onto.starts_with(FOLDER)));
        true
    }

    fn aim_in_folder(self: &Rc<Self>, x: f64, y: f64) -> bool {
        let on_card = self
            .folder_card
            .compute_bounds(&self.folder_layer)
            .is_some_and(|card| card.contains_point(&graphene::Point::new(x as f32, y as f32)));
        if on_card {
            return self.aim(Board::Folder, x, y);
        }
        self.carry_out_of_folder();
        self.aim(Board::Pages, x, y)
    }

    fn carry_out_of_folder(self: &Rc<Self>) {
        let mut others = self.keys_on(Board::Pages);
        let folder = self
            .open_folder
            .borrow()
            .as_ref()
            .map(|folder| folder_key(&folder.id));
        {
            let mut carried = self.carried.borrow_mut();
            let Some(carried) = carried
                .as_mut()
                .filter(|carried| carried.board == Board::Folder)
            else {
                return;
            };
            // Taken up on the pages, it is still among them.
            others.retain(|other| *other != carried.key);
            carried.hole = others
                .iter()
                .position(|other| Some(other) == folder.as_ref())
                .map_or(others.len(), |at| at + 1);
            carried.others = others;
            carried.board = Board::Pages;
            carried.onto = None;
        }
        self.turn_at_edge(None);
        if self.folder_shown.get() {
            self.close_folder();
        }
        self.make_room();
    }

    fn open_when_held(self: &Rc<Self>, folder: Option<String>) {
        if self.opening.borrow().as_ref().map(|(key, _)| key) == folder.as_ref() {
            return;
        }
        if let Some((_, waiting)) = self.opening.take() {
            waiting.remove();
        }
        let Some(folder) = folder else {
            return;
        };
        let weak = Rc::downgrade(self);
        let key = folder.clone();
        let waiting = glib::timeout_add_local_once(EDGE_WAIT, move || {
            if let Some(grid) = weak.upgrade() {
                grid.opening.take();
                grid.carry_into_folder(&key);
            }
        });
        self.opening.replace(Some((folder, waiting)));
    }

    fn carry_into_folder(self: &Rc<Self>, key: &str) {
        let folder = self
            .shown_folders
            .borrow()
            .iter()
            .find(|folder| folder_key(&folder.id) == key)
            .cloned();
        let carried = self
            .carried
            .borrow()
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
        if let Some(carried) = self.carried.borrow_mut().as_mut() {
            // Back in the folder it was taken out of, it is still there.
            others.retain(|other| *other != carried.key);
            carried.hole = others.len();
            carried.others = others;
            carried.board = Board::Folder;
            carried.onto = None;
        }
        self.make_room();
    }

    fn make_room(&self) {
        let carried = self.carried.borrow();
        for board in [Board::Pages, Board::Folder] {
            let (columns, rows) = self.size_of(board);
            let room = (columns * rows).max(1);
            let carried = carried.as_ref().filter(|carried| carried.board == board);
            let places: Option<HashMap<&str, usize>> = carried.map(|carried| {
                carried
                    .others
                    .iter()
                    .enumerate()
                    .map(|(index, key)| (key.as_str(), index + usize::from(index >= carried.hole)))
                    .chain(std::iter::once((carried.key.as_str(), carried.hole)))
                    .collect()
            });
            let onto = carried.and_then(|carried| carried.onto.as_deref());
            for (index, tiles) in self.placed_on(board).iter().enumerate() {
                let Some(page) = self.page_at(board, index) else {
                    continue;
                };
                for (slot, placed) in tiles.iter().enumerate() {
                    let key = placed.tile.key();
                    let place = match &places {
                        Some(places) => places.get(key.as_str()).copied(),
                        None => Some(index * room + slot),
                    };
                    page.put(
                        &placed.button,
                        place
                            .filter(|place| place / room == index)
                            .map(|place| place % room),
                    );
                    if onto == Some(key.as_str()) {
                        placed.button.add_css_class("drop-target");
                    } else {
                        placed.button.remove_css_class("drop-target");
                    }
                }
            }
        }
    }

    fn turn_at_edge(self: &Rc<Self>, x: Option<f64>) {
        let board = self.carried.borrow().as_ref().map(|carried| carried.board);
        let (left, right) = if board == Some(Board::Folder) {
            self.folder_card
                .compute_bounds(&self.folder_layer)
                .map_or((0.0, 0.0), |card| {
                    let left = f64::from(card.x());
                    (left + EDGE, left + f64::from(card.width()) - EDGE)
                })
        } else {
            let width = f64::from(self.root.width());
            let (columns, _) = self.size.get();
            let beside = ((width - columns as f64 * f64::from(TILE_WIDTH)) / 2.0).max(EDGE);
            (beside, width - beside)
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
        if self.turning.borrow().as_ref().map(|(way, _)| *way) == forward {
            return;
        }
        if let Some((_, waiting)) = self.turning.take() {
            waiting.remove();
        }
        let (Some(forward), Some(board)) = (forward, board) else {
            return;
        };
        let weak = Rc::downgrade(self);
        let waiting = glib::timeout_add_local(EDGE_WAIT, move || {
            let Some(grid) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let page = grid.shown_page(board);
            let next = if forward {
                page + 1
            } else {
                page.saturating_sub(1)
            };
            grid.show_page_of(board, next, true);
            let at = grid.carried.borrow().as_ref().map(|carried| carried.at);
            if let Some((x, y)) = at
                && grid.shown_page(board) != page
            {
                grid.aim(board, x, y);
            }
            glib::ControlFlow::Continue
        });
        self.turning.replace(Some((forward, waiting)));
    }

    fn let_go(self: &Rc<Self>) -> bool {
        self.turn_at_edge(None);
        self.open_when_held(None);
        let Some(carried) = self.carried.take() else {
            return false;
        };
        // Into a folder on the pages, it has no place of its own to go to.
        let landing = carried
            .onto
            .is_none()
            .then(|| self.spot(carried.board, carried.at))
            .flatten()
            .map(|spot| (carried.key.clone(), carried.board, spot));
        let left = match carried.board {
            Board::Folder => self.let_go_in_folder(carried),
            Board::Pages => self.let_go_on_pages(carried),
        };
        if left {
            self.refresh();
            if let Some((key, board, spot)) = landing {
                self.land(&key, board, spot);
            }
        } else {
            self.make_room();
        }
        left
    }

    fn spot(&self, board: Board, (x, y): (f64, f64)) -> Option<(f64, f64)> {
        let point = self.window_of(board).compute_point(
            self.carousel_of(board),
            &graphene::Point::new(x as f32, y as f32),
        )?;
        let page = self.page_at(board, self.shown_page(board))?;
        Some(page.spot_at(f64::from(point.x()), f64::from(point.y())))
    }

    fn land(&self, key: &str, board: Board, spot: (f64, f64)) {
        let shown = self.shown_page(board);
        let tiles = self.placed_on(board);
        let placed = tiles
            .get(shown)
            .and_then(|tiles| tiles.iter().find(|placed| placed.tile.key() == key));
        if let (Some(placed), Some(page)) = (placed, self.page_at(board, shown)) {
            page.bring_from(&placed.button, spot);
        }
    }

    fn let_go_in_folder(&self, carried: Carried) -> bool {
        let folder = self.open_folder.borrow().clone();
        let (Some(folders), Some(folder)) = (&self.folders, folder) else {
            return false;
        };
        let Carried {
            key,
            from,
            mut others,
            hole,
            ..
        } = carried;
        let mut emptied = None;
        if let Some(from) = from.filter(|from| from.id != folder.id)
            && from.take_out(folders, &key)
        {
            emptied = Some(folder_key(&from.id));
        }
        if !folder.holds(&key) {
            folder.add(&key);
            let mut order = self.keys_on(Board::Pages);
            order.retain(|other| *other != key && Some(other) != emptied.as_ref());
            self.keep_order(&order);
        }
        others.insert(hole.min(others.len()), key);
        folder.set_order(&others);
        true
    }

    fn let_go_on_pages(&self, carried: Carried) -> bool {
        let Carried {
            key,
            from,
            mut others,
            hole,
            onto,
            ..
        } = carried;
        let from_key = from.as_ref().map(|from| folder_key(&from.id));
        if onto.is_some() && onto == from_key {
            // Back onto the folder it is in.
            return true;
        }
        if let Some(onto) = onto {
            let tile = self
                .pages
                .borrow()
                .iter()
                .flatten()
                .find(|placed| placed.tile.key() == onto)
                .map(|placed| placed.tile.clone());
            let Some(folder) = tile.and_then(|tile| self.put_into_folder(&tile, &key)) else {
                return false;
            };
            order::folded(&mut others, &onto, &folder, &key);
        } else {
            others.insert(hole.min(others.len()), key.clone());
        }
        if let (Some(folders), Some(from)) = (&self.folders, from)
            && from.take_out(folders, &key)
        {
            others.retain(|other| Some(other) != from_key.as_ref());
        }
        self.keep_order(&others);
        true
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

    pub(super) fn keep_folded(&self, onto: &str, folder: &str, dropped: &str) {
        let mut order = self.kept_order();
        if !order.is_empty() {
            order::folded(&mut order, onto, folder, dropped);
            self.keep_order(&order);
        }
    }

    pub(super) fn keep_taken_out(&self, id: &str, app: &str, gone: bool) {
        let mut order = self.kept_order();
        if !order.is_empty() {
            order::taken_out(&mut order, &folder_key(id), app, gone);
            self.keep_order(&order);
        }
    }

    pub(super) fn sort_by_name(self: &Rc<Self>) {
        if let Some(settings) = self.orders() {
            settings.reset(order::KEY);
        }
        self.refresh();
    }
}
