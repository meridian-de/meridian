//! The controls on the card, each where the layout the user keeps puts it.
//! A control whose service is missing takes no room, and the ones after it
//! close up. While the layout is edited, a click on a control steps it
//! through its sizes, a drag moves it, and its badge takes it off.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use adw::prelude::*;
use meridian_i18n::gettext;

use super::layout::{self, COLUMNS, SPACING, Size};
use crate::{
    motion::{self, Spring},
    slide::{Pose, Slide},
};

const SCHEMA: &str = "org.meridian.control-center";
const DEFAULT_LAYOUT: &[(&str, Size)] = &[
    ("network", Size::Medium),
    ("media", Size::Large),
    ("bluetooth", Size::Medium),
    ("do-not-disturb", Size::Medium),
    ("night-light", Size::Medium),
    ("dark-style", Size::Medium),
    ("keep-awake", Size::Small),
    ("power-mode", Size::Small),
    ("display", Size::Wide),
    ("sound", Size::Wide),
];

/// A control the card can show.
pub struct Item {
    pub id: String,
    /// What it is called where controls are added.
    pub title: String,
    pub icon: String,
    /// The sizes it can take, the one it takes when kept at another first.
    pub sizes: &'static [Size],
    /// It takes its place while this is visible.
    pub widget: gtk::Widget,
    pub resize: Box<dyn Fn(Size)>,
}

impl Item {
    pub fn new(
        id: &str,
        (title, icon): (&str, &str),
        sizes: &'static [Size],
        widget: &impl IsA<gtk::Widget>,
        resize: impl Fn(Size) + 'static,
    ) -> Self {
        Self {
            id: id.to_owned(),
            title: title.to_owned(),
            icon: icon.to_owned(),
            sizes,
            widget: widget.clone().upcast(),
            resize: Box::new(resize),
        }
    }

    fn size_for(&self, kept: Size) -> Size {
        if self.sizes.contains(&kept) {
            kept
        } else {
            self.sizes[0]
        }
    }
}

struct Slot {
    item: Item,
    widget: Slide,
    shield: gtk::Box,
    badge: gtk::Button,
    badge_shown: Slide,
}

struct Moving {
    id: String,
    from: (f64, f64),
    went: (f64, f64),
    layout: Vec<(String, Size)>,
    moved: bool,
}

pub struct Grid {
    pub widget: gtk::Grid,
    slots: RefCell<Vec<Rc<Slot>>>,
    settings: Option<gio::Settings>,
    editing: Cell<bool>,
    moving: RefCell<Option<Moving>>,
    arranged: Box<dyn Fn(&gtk::Widget)>,
}

impl Grid {
    pub fn new(arranged: impl Fn(&gtk::Widget) + 'static) -> Rc<Self> {
        let grid = Rc::new(Self {
            widget: gtk::Grid::builder()
                .column_spacing(SPACING)
                .row_spacing(SPACING)
                .column_homogeneous(true)
                .build(),
            slots: RefCell::default(),
            settings: motion::settings_if_installed(SCHEMA),
            editing: Cell::new(false),
            moving: RefCell::default(),
            arranged: Box::new(arranged),
        });
        // Every column there, however few controls are, for each to be a
        // quarter of the card.
        for column in 0..COLUMNS {
            grid.widget.attach(
                &gtk::Box::builder().can_target(false).build(),
                line(column),
                0,
                1,
                1,
            );
        }
        if let Some(settings) = &grid.settings {
            let weak = Rc::downgrade(&grid);
            settings.connect_changed(Some("layout"), move |_, _| {
                if let Some(grid) = weak.upgrade() {
                    grid.arrange();
                }
            });
        }
        grid.follow_drags();
        grid
    }

    /// Whether the user can lay the controls out: there is a layout to keep.
    pub fn editable(&self) -> bool {
        self.settings.is_some()
    }

    pub fn add(self: &Rc<Self>, item: Item) {
        let shield = gtk::Box::builder().visible(false).build();
        let badge = gtk::Button::builder()
            .icon_name("list-remove-symbolic")
            .tooltip_text(gettext("Remove"))
            .css_classes(["badge"])
            .build();
        let badge_shown = Slide::new(&badge);
        badge_shown.set_halign(gtk::Align::Start);
        badge_shown.set_valign(gtk::Align::Start);
        // Kept laid out and faded, so that editing begins without every
        // badge to lay out in one frame.
        badge_shown.set_shown(false);
        badge_shown.set_can_target(false);
        let overlay = gtk::Overlay::builder().child(&item.widget).build();
        overlay.add_overlay(&shield);
        overlay.add_overlay(&badge_shown);
        let widget = Slide::new(&overlay);
        widget.set_glides();
        let id = item.id.clone();
        let weak = Rc::downgrade(self);
        badge.connect_clicked(move |_| {
            // Not while it fades out.
            if let Some(grid) = weak.upgrade().filter(|grid| grid.editing.get()) {
                grid.take_off(&id);
            }
        });
        let weak = Rc::downgrade(self);
        item.widget.connect_visible_notify(move |_| {
            if let Some(grid) = weak.upgrade() {
                grid.arrange();
            }
        });
        self.slots.borrow_mut().push(Rc::new(Slot {
            item,
            widget,
            shield,
            badge,
            badge_shown,
        }));
        self.arrange();
    }

    /// While on, the controls take clicks and drags for laying them out
    /// rather than doing what they do.
    pub fn set_editing(&self, editing: bool) {
        self.editing.set(editing);
        for slot in self.slots.borrow().iter() {
            slot.shield.set_visible(editing);
            slot.badge_shown.set_can_target(editing);
            slot.badge_shown
                .show(editing, Pose::scaled(0.5), Spring::QUICK, || ());
        }
    }

    /// The controls not on the card that it could show: each one's id,
    /// title and icon.
    pub fn left_out(&self) -> Vec<(String, String, String)> {
        let layout = self.layout();
        self.slots
            .borrow()
            .iter()
            .filter(|slot| {
                slot.item.widget.get_visible() && !layout.iter().any(|(id, _)| *id == slot.item.id)
            })
            .map(|slot| {
                (
                    slot.item.id.clone(),
                    slot.item.title.clone(),
                    slot.item.icon.clone(),
                )
            })
            .collect()
    }

    /// Puts the control `id` back on the card, at its end.
    pub fn put_back(&self, id: &str) {
        let size = self
            .slots
            .borrow()
            .iter()
            .find(|slot| slot.item.id == id)
            .map(|slot| slot.item.sizes[0]);
        if let Some(size) = size {
            let mut layout = self.layout();
            layout.push((id.to_owned(), size));
            self.keep(&layout);
        }
    }

    /// Takes the control `id` off the card, and forgets it.
    pub fn forget(&self, id: &str) {
        let slot = {
            let mut slots = self.slots.borrow_mut();
            let at = slots.iter().position(|slot| slot.item.id == id);
            at.map(|at| slots.remove(at))
        };
        if let Some(slot) = slot
            && slot.widget.parent().is_some()
        {
            self.widget.remove(&slot.widget);
        }
    }

    /// Puts the default layout back: its controls, order and sizes.
    pub fn reset(&self) {
        if let Some(settings) = &self.settings {
            settings.reset("layout");
        }
    }

    /// Takes the control `id` off the card.
    pub fn take_off(&self, id: &str) {
        let mut layout = self.layout();
        layout.retain(|(kept, _)| kept != id);
        self.keep(&layout);
    }

    fn layout(&self) -> Vec<(String, Size)> {
        self.settings.as_ref().map_or_else(
            || {
                DEFAULT_LAYOUT
                    .iter()
                    .map(|&(id, size)| (id.to_owned(), size))
                    .collect()
            },
            |settings| layout::read(settings.get("layout")),
        )
    }

    fn keep(&self, layout: &[(String, Size)]) {
        if let Some(settings) = &self.settings
            && let Err(error) = settings.set("layout", layout::written(layout))
        {
            tracing::warn!("cannot keep the Control Center's layout: {error}");
        }
    }

    fn arrange(&self) {
        let layout = self
            .moving
            .borrow()
            .as_ref()
            .map_or_else(|| self.layout(), |moving| moving.layout.clone());
        let shown = self.shown(&layout);
        for slot in self.slots.borrow().iter() {
            if slot.widget.parent().is_some()
                && !shown.iter().any(|(kept, _)| Rc::ptr_eq(kept, slot))
            {
                self.widget.remove(&slot.widget);
            }
        }
        let sizes: Vec<Size> = shown.iter().map(|&(_, size)| size).collect();
        for ((slot, size), cell) in shown.iter().zip(layout::pack(&sizes)) {
            (slot.item.resize)(*size);
            // Small, a control is round, in the middle of its column.
            slot.widget.set_halign(if *size == Size::Small {
                gtk::Align::Center
            } else {
                gtk::Align::Fill
            });
            // Taken out and put back, a control would lose a drag of it.
            if slot.widget.parent().is_some() {
                let place = self
                    .widget
                    .layout_manager()
                    .map(|manager| manager.layout_child(&slot.widget))
                    .and_downcast::<gtk::GridLayoutChild>();
                if let Some(place) = place {
                    place.set_column(line(cell.column));
                    place.set_row(line(cell.row));
                    place.set_column_span(line(cell.width));
                    place.set_row_span(line(cell.height));
                }
            } else {
                self.widget.attach(
                    &slot.widget,
                    line(cell.column),
                    line(cell.row),
                    line(cell.width),
                    line(cell.height),
                );
            }
        }
        // Moved alone, a control is not allocated again, and would not see
        // that it is to glide.
        for (slot, _) in &shown {
            slot.widget.queue_allocate();
        }
        self.widget.set_visible(!shown.is_empty());
        (self.arranged)(self.widget.upcast_ref());
    }

    fn slot(&self, id: &str) -> Option<Rc<Slot>> {
        self.slots
            .borrow()
            .iter()
            .find(|slot| slot.item.id == id)
            .cloned()
    }

    fn let_go(&self) {
        let id = self
            .moving
            .borrow()
            .as_ref()
            .map(|moving| moving.id.clone());
        if let Some(dragged) = id.and_then(|id| self.slot(&id)) {
            dragged.widget.set_can_target(true);
            dragged.widget.hold_at(None);
        }
    }

    fn slot_at(&self, x: f64, y: f64) -> Option<Rc<Slot>> {
        let picked = self.widget.pick(x, y, gtk::PickFlags::DEFAULT)?;
        let within = |widget: &gtk::Widget| picked == *widget || picked.is_ancestor(widget);
        self.slots
            .borrow()
            .iter()
            .find(|slot| within(slot.widget.upcast_ref()))
            .filter(|slot| !within(slot.badge.upcast_ref()))
            .cloned()
    }

    fn follow_drags(self: &Rc<Self>) {
        let drag = gtk::GestureDrag::new();
        let weak = Rc::downgrade(self);
        drag.connect_drag_begin(move |gesture, x, y| {
            let Some(grid) = weak.upgrade() else {
                return;
            };
            let slot = grid.slot_at(x, y).filter(|_| grid.editing.get());
            let Some(slot) = slot else {
                gesture.set_state(gtk::EventSequenceState::Denied);
                return;
            };
            gesture.set_state(gtk::EventSequenceState::Claimed);
            let from = slot.widget.drawn_at().unwrap_or_default();
            grid.moving.replace(Some(Moving {
                id: slot.item.id.clone(),
                from,
                went: (0.0, 0.0),
                layout: grid.layout(),
                moved: false,
            }));
        });
        let weak = Rc::downgrade(self);
        drag.connect_drag_update(move |_, dx, dy| {
            if let Some(grid) = weak.upgrade() {
                grid.drag_to(dx, dy);
            }
        });
        let weak = Rc::downgrade(self);
        drag.connect_drag_end(move |_, _, _| {
            if let Some(grid) = weak.upgrade() {
                grid.drop_moving();
            }
        });
        let weak = Rc::downgrade(self);
        drag.connect_cancel(move |_, _| {
            if let Some(grid) = weak.upgrade() {
                grid.let_go();
                grid.moving.take();
                grid.arrange();
            }
        });
        self.widget.add_controller(drag);
    }

    fn drag_to(&self, dx: f64, dy: f64) {
        let (from, id, lifted) = {
            let mut moving = self.moving.borrow_mut();
            let Some(moving) = moving.as_mut() else {
                return;
            };
            let threshold = f64::from(self.widget.settings().gtk_dnd_drag_threshold());
            let lifted = !moving.moved && dx.hypot(dy) >= threshold;
            moving.moved |= lifted;
            // Laid out again, GTK tells of the pointer as if it moved: only
            // a move of its own takes the control elsewhere.
            if !moving.moved || moving.went == (dx, dy) {
                return;
            }
            moving.went = (dx, dy);
            (moving.from, moving.id.clone(), lifted)
        };
        let Some(dragged) = self.slot(&id) else {
            return;
        };
        if lifted {
            // Over the others, and out of the way of their clicks.
            dragged
                .widget
                .insert_before(&self.widget, None::<&gtk::Widget>);
            dragged.widget.set_can_target(false);
        }
        // Kept within the grid, however far the pointer goes.
        let (width, height) = (
            f64::from(dragged.widget.width()),
            f64::from(dragged.widget.height()),
        );
        let at = (
            (from.0 + dx).clamp(0.0, (f64::from(self.widget.width()) - width).max(0.0)),
            (from.1 + dy).clamp(0.0, (f64::from(self.widget.height()) - height).max(0.0)),
        );
        dragged.widget.hold_at(Some(at));
        let middle = (at.0 + width / 2.0, at.1 + height / 2.0);
        if self.move_nearest(&id, middle) {
            self.arrange();
        }
    }

    fn move_nearest(&self, id: &str, middle: (f64, f64)) -> bool {
        let mut moving = self.moving.borrow_mut();
        let Some(layout) = moving.as_mut().map(|moving| &mut moving.layout) else {
            return false;
        };
        let width = f64::from(self.widget.width());
        let shown = self.shown(layout);
        let Some(from) = shown.iter().position(|(slot, _)| slot.item.id == id) else {
            return false;
        };
        let sizes: Vec<Size> = shown.iter().map(|&(_, size)| size).collect();
        let heights: Vec<f64> = shown
            .iter()
            .map(|(slot, size)| {
                let across = size.across(width).round() as i32;
                f64::from(slot.widget.measure(gtk::Orientation::Vertical, across).1)
            })
            .collect();
        let to = layout::nearest_place(&sizes, &heights, from, middle, width);
        if to == from {
            return false;
        }
        let others: Vec<String> = shown
            .iter()
            .filter(|(slot, _)| slot.item.id != id)
            .map(|(slot, _)| slot.item.id.clone())
            .collect();
        let Some(at) = layout.iter().position(|(kept, _)| kept == id) else {
            return false;
        };
        let dragged = layout.remove(at);
        // Before the one shown that it takes the place of, or after the last.
        let before = others.get(to).map_or_else(
            || {
                others
                    .last()
                    .and_then(|last| layout.iter().position(|(kept, _)| kept == last))
                    .map_or(layout.len(), |last| last + 1)
            },
            |next| {
                layout
                    .iter()
                    .position(|(kept, _)| kept == next)
                    .unwrap_or(layout.len())
            },
        );
        layout.insert(before, dragged);
        true
    }

    fn shown(&self, layout: &[(String, Size)]) -> Vec<(Rc<Slot>, Size)> {
        let slots = self.slots.borrow();
        layout
            .iter()
            .filter_map(|(id, size)| {
                let slot = slots.iter().find(|slot| slot.item.id == *id)?;
                slot.item
                    .widget
                    .get_visible()
                    .then(|| (Rc::clone(slot), slot.item.size_for(*size)))
            })
            .collect()
    }

    fn drop_moving(&self) {
        self.let_go();
        let Some(moving) = self.moving.take() else {
            return;
        };
        if moving.moved {
            self.keep(&moving.layout);
            return;
        }
        let mut layout = moving.layout;
        let sizes = self
            .slots
            .borrow()
            .iter()
            .find(|slot| slot.item.id == moving.id)
            .map(|slot| slot.item.sizes);
        if let (Some(sizes), Some((_, size))) = (
            sizes,
            layout.iter_mut().find(|(kept, _)| *kept == moving.id),
        ) {
            let at = sizes.iter().position(|kept| kept == size).unwrap_or(0);
            *size = sizes[(at + 1) % sizes.len()];
        }
        self.keep(&layout);
    }
}

fn line(count: u32) -> i32 {
    i32::try_from(count).unwrap_or(i32::MAX)
}
