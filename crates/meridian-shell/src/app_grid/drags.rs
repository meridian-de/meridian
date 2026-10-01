//! Dragging the tiles of Show Apps. One taken up off the pages gives up its
//! place, the others make room where it would go, and let go it stays
//! there, in an order kept from then on. Let go on the middle of another,
//! an app goes into that folder, or makes one with that app. Held at a side
//! of the display, it turns the page.

use std::{collections::HashMap, rc::Rc, time::Duration};

use adw::prelude::*;
use gtk::{gdk, graphene};

use super::{
    AppGrid, FOLDER, ICON_SIZE, TILE_WIDTH, Tile,
    order::{self, Aim},
    page::TilePage,
};
use crate::motion;

/// How near a side of the display a tile held there turns the page at
/// least, all the room beside the tiles doing so; and how long it is held
/// there before each.
const EDGE: f64 = 48.0;
const EDGE_WAIT: Duration = Duration::from_millis(700);

pub(super) struct Carried {
    key: String,
    others: Vec<String>,
    hole: usize,
    onto: Option<String>,
    at: (f64, f64),
}

impl AppGrid {
    pub(super) fn lets_drag(self: &Rc<Self>, button: &gtk::Button, tile: &Tile, on_pages: bool) {
        let key = tile.key();
        if key.is_empty() {
            return;
        }
        let source = gtk::DragSource::new();
        source.set_actions(gdk::DragAction::MOVE);
        let dragged = key.clone();
        source.connect_prepare(move |_, _, _| {
            Some(gdk::ContentProvider::for_value(&dragged.to_value()))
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
            if on_pages && let Some(grid) = weak.upgrade() {
                grid.take_up(&key);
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
        if on_pages {
            self.holds_pages_still(button);
        }
    }

    fn holds_pages_still(self: &Rc<Self>, button: &gtk::Button) {
        let press = gtk::GestureDrag::builder()
            .button(gdk::BUTTON_PRIMARY)
            .build();
        let weak = Rc::downgrade(self);
        press.connect_drag_begin(move |_, _, _| {
            if let Some(grid) = weak.upgrade() {
                grid.carousel.set_allow_mouse_drag(false);
            }
        });
        let weak = Rc::downgrade(self);
        press.connect_drag_end(move |_, _, _| {
            if let Some(grid) = weak.upgrade() {
                grid.carousel.set_allow_mouse_drag(true);
            }
        });
        button.add_controller(press);
    }

    pub(super) fn takes_carried(self: &Rc<Self>) {
        let target = gtk::DropTarget::new(glib::Type::STRING, gdk::DragAction::MOVE);
        let weak = Rc::downgrade(self);
        target.connect_motion(move |_, x, y| match weak.upgrade() {
            Some(grid) if grid.aim(x, y) => gdk::DragAction::MOVE,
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
                .is_some_and(|grid| grid.aim(x, y) && grid.let_go())
        });
        self.root.add_controller(target);
    }

    pub(super) fn carries_folder(&self) -> bool {
        self.carried
            .borrow()
            .as_ref()
            .is_some_and(|carried| carried.key.starts_with(FOLDER))
    }

    fn take_up(&self, key: &str) {
        let mut others: Vec<String> = self
            .pages
            .borrow()
            .iter()
            .flatten()
            .map(|placed| placed.tile.key())
            .collect();
        let Some(hole) = others.iter().position(|other| other == key) else {
            return;
        };
        others.remove(hole);
        self.carried.replace(Some(Carried {
            key: key.to_owned(),
            others,
            hole,
            onto: None,
            at: (0.0, 0.0),
        }));
    }

    fn put_down(self: &Rc<Self>) {
        self.carousel.set_allow_mouse_drag(true);
        self.turn_at_edge(None);
        if self.carried.take().is_some() {
            self.make_room();
        }
    }

    fn page_at(&self, index: usize) -> Option<TilePage> {
        let index = u32::try_from(index).ok()?;
        (index < self.carousel.n_pages())
            .then(|| self.carousel.nth_page(index).downcast().ok())
            .flatten()
    }

    fn aim(self: &Rc<Self>, x: f64, y: f64) -> bool {
        let point = graphene::Point::new(x as f32, y as f32);
        let (Some(page), Some(point)) = (
            self.page_at(self.page.get()),
            self.root.compute_point(&self.carousel, &point),
        ) else {
            return false;
        };
        let (slot, across) = page.slot_at(f64::from(point.x()), f64::from(point.y()));
        let (columns, rows) = self.size.get();
        let first = self.page.get() * columns * rows;
        let changed = {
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
            let joins = self.folders.is_some() && !carried.key.starts_with(FOLDER);
            let was = (carried.hole, carried.onto.take());
            carried.hole = on_page(carried.hole);
            match order::aimed(first + slot, across, carried.hole, count, joins) {
                Aim::Before(hole) => carried.hole = on_page(hole),
                Aim::Onto(other) => carried.onto = Some(carried.others[other].clone()),
            }
            was != (carried.hole, carried.onto.clone())
        };
        if changed {
            self.make_room();
        }
        self.turn_at_edge(Some(x));
        true
    }

    fn make_room(&self) {
        let (columns, rows) = self.size.get();
        let room = (columns * rows).max(1);
        let carried = self.carried.borrow();
        let places: Option<HashMap<&str, usize>> = carried.as_ref().map(|carried| {
            carried
                .others
                .iter()
                .enumerate()
                .map(|(index, key)| (key.as_str(), index + usize::from(index >= carried.hole)))
                .chain(std::iter::once((carried.key.as_str(), carried.hole)))
                .collect()
        });
        let onto = carried.as_ref().and_then(|carried| carried.onto.as_deref());
        for (index, tiles) in self.pages.borrow().iter().enumerate() {
            let Some(page) = self.page_at(index) else {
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

    fn turn_at_edge(self: &Rc<Self>, x: Option<f64>) {
        let width = f64::from(self.root.width());
        let (columns, _) = self.size.get();
        let beside = ((width - columns as f64 * f64::from(TILE_WIDTH)) / 2.0).max(EDGE);
        let forward = x.and_then(|x| {
            if x < beside {
                Some(false)
            } else if x > width - beside {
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
        let Some(forward) = forward else {
            return;
        };
        let weak = Rc::downgrade(self);
        let waiting = glib::timeout_add_local(EDGE_WAIT, move || {
            let Some(grid) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let page = grid.page.get();
            grid.show_page(
                if forward {
                    page + 1
                } else {
                    page.saturating_sub(1)
                },
                true,
            );
            let at = grid.carried.borrow().as_ref().map(|carried| carried.at);
            if let Some((x, y)) = at
                && grid.page.get() != page
            {
                grid.aim(x, y);
            }
            glib::ControlFlow::Continue
        });
        self.turning.replace(Some((forward, waiting)));
    }

    fn let_go(self: &Rc<Self>) -> bool {
        let Some(carried) = self.carried.take() else {
            return false;
        };
        let left = if let Some(onto) = &carried.onto {
            let tile = self
                .pages
                .borrow()
                .iter()
                .flatten()
                .find(|placed| placed.tile.key() == *onto)
                .map(|placed| placed.tile.clone());
            tile.is_some_and(|tile| self.dropped_on(&tile, &carried.key))
        } else {
            let mut order = carried.others;
            order.insert(carried.hole.min(order.len()), carried.key);
            let kept = self.keep_order(&order);
            if kept {
                self.refresh();
            }
            kept
        };
        if !left {
            self.make_room();
        }
        left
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

    pub(super) fn takes_place(&self, old: &str, new: &str) {
        let mut order = self.kept_order();
        if let Some(place) = order.iter_mut().find(|key| *key == old) {
            new.clone_into(place);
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
