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

use super::layout::{self, COLUMNS, Size};
use crate::motion;

const SCHEMA: &str = "org.meridian.control-center";
const DEFAULT_LAYOUT: &[(&str, Size)] = &[
    ("network", Size::Medium),
    ("media", Size::Large),
    ("bluetooth", Size::Medium),
    ("dark-style", Size::Small),
    ("keep-awake", Size::Small),
    ("power-mode", Size::Small),
    ("do-not-disturb", Size::Small),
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
    pub widget: gtk::Widget,
    /// It takes its place while this is visible.
    pub present: gtk::Widget,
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
            present: widget.clone().upcast(),
            resize: Box::new(resize),
        }
    }

    /// Present while `present` is visible rather than its own widget.
    pub fn present_with(mut self, present: &impl IsA<gtk::Widget>) -> Self {
        self.present = present.clone().upcast();
        self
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
    widget: gtk::Overlay,
    shield: gtk::Box,
    badge: gtk::Button,
}

struct Moving {
    id: String,
    start: (f64, f64),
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
                .column_spacing(12)
                .row_spacing(12)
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
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Start)
            .visible(false)
            .build();
        let widget = gtk::Overlay::builder().child(&item.widget).build();
        widget.add_overlay(&shield);
        widget.add_overlay(&badge);
        let id = item.id.clone();
        let weak = Rc::downgrade(self);
        badge.connect_clicked(move |_| {
            if let Some(grid) = weak.upgrade() {
                grid.take_off(&id);
            }
        });
        let weak = Rc::downgrade(self);
        item.present.connect_visible_notify(move |_| {
            if let Some(grid) = weak.upgrade() {
                grid.arrange();
            }
        });
        self.slots.borrow_mut().push(Rc::new(Slot {
            item,
            widget,
            shield,
            badge,
        }));
        self.arrange();
    }

    /// While on, the controls take clicks and drags for laying them out
    /// rather than doing what they do.
    pub fn set_editing(&self, editing: bool) {
        self.editing.set(editing);
        for slot in self.slots.borrow().iter() {
            slot.shield.set_visible(editing);
            slot.badge.set_visible(editing);
        }
        super::parts::set_class(&self.widget, "editing", editing);
    }

    /// The controls not on the card: each one's id, title and icon.
    pub fn left_out(&self) -> Vec<(String, String, String)> {
        let layout = self.layout();
        self.slots
            .borrow()
            .iter()
            .filter(|slot| !layout.iter().any(|(id, _)| *id == slot.item.id))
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
        let slots = self.slots.borrow();
        let shown: Vec<(&Rc<Slot>, Size)> = layout
            .into_iter()
            .filter_map(|(id, size)| {
                let slot = slots.iter().find(|slot| slot.item.id == id)?;
                slot.item
                    .present
                    .get_visible()
                    .then(|| (slot, slot.item.size_for(size)))
            })
            .collect();
        for slot in slots.iter() {
            if slot.widget.parent().is_some()
                && !shown.iter().any(|(kept, _)| Rc::ptr_eq(kept, slot))
            {
                self.widget.remove(&slot.widget);
            }
        }
        let sizes: Vec<Size> = shown.iter().map(|&(_, size)| size).collect();
        for (&(slot, size), cell) in shown.iter().zip(layout::pack(&sizes)) {
            (slot.item.resize)(size);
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
        self.widget.set_visible(!shown.is_empty());
        (self.arranged)(self.widget.upcast_ref());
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
            grid.moving.replace(Some(Moving {
                id: slot.item.id.clone(),
                start: (x, y),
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
                grid.moving.take();
                grid.arrange();
            }
        });
        self.widget.add_controller(drag);
    }

    fn drag_to(&self, dx: f64, dy: f64) {
        let (start, id) = {
            let mut moving = self.moving.borrow_mut();
            let Some(moving) = moving.as_mut() else {
                return;
            };
            let threshold = f64::from(self.widget.settings().gtk_dnd_drag_threshold());
            moving.moved |= dx.hypot(dy) >= threshold;
            if !moving.moved {
                return;
            }
            (moving.start, moving.id.clone())
        };
        let Some(under) = self.slot_at(start.0 + dx, start.1 + dy) else {
            return;
        };
        if under.item.id == id {
            return;
        }
        if let Some(moving) = self.moving.borrow_mut().as_mut() {
            let layout = &mut moving.layout;
            let (Some(from), Some(to)) = (
                layout.iter().position(|(kept, _)| *kept == id),
                layout.iter().position(|(kept, _)| *kept == under.item.id),
            ) else {
                return;
            };
            let dragged = layout.remove(from);
            layout.insert(to, dragged);
        }
        self.arrange();
    }

    fn drop_moving(&self) {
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
