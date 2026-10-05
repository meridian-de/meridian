//! The controls on the card, each where the layout the user keeps puts it.
//! A control whose service is missing takes no room, and the ones after it
//! close up.

use std::{cell::RefCell, rc::Rc};

use adw::prelude::*;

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
        sizes: &'static [Size],
        widget: &impl IsA<gtk::Widget>,
        resize: impl Fn(Size) + 'static,
    ) -> Self {
        Self {
            id: id.to_owned(),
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

pub struct Grid {
    pub widget: gtk::Grid,
    items: RefCell<Vec<Item>>,
    settings: Option<gio::Settings>,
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
            items: RefCell::default(),
            settings: motion::settings_if_installed(SCHEMA),
            arranged: Box::new(arranged),
        });
        if let Some(settings) = &grid.settings {
            let weak = Rc::downgrade(&grid);
            settings.connect_changed(Some("layout"), move |_, _| {
                if let Some(grid) = weak.upgrade() {
                    grid.arrange();
                }
            });
        }
        grid
    }

    pub fn add(self: &Rc<Self>, item: Item) {
        let weak = Rc::downgrade(self);
        item.present.connect_visible_notify(move |_| {
            if let Some(grid) = weak.upgrade() {
                grid.arrange();
            }
        });
        self.items.borrow_mut().push(item);
        self.arrange();
    }

    /// The controls on the card, in order, and their sizes.
    pub fn layout(&self) -> Vec<(String, Size)> {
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

    fn arrange(&self) {
        while let Some(child) = self.widget.first_child() {
            self.widget.remove(&child);
        }
        let items = self.items.borrow();
        let shown: Vec<(&Item, Size)> = self
            .layout()
            .into_iter()
            .filter_map(|(id, size)| {
                let item = items.iter().find(|item| item.id == id)?;
                item.present
                    .get_visible()
                    .then(|| (item, item.size_for(size)))
            })
            .collect();
        let sizes: Vec<Size> = shown.iter().map(|&(_, size)| size).collect();
        for (&(item, size), cell) in shown.iter().zip(layout::pack(&sizes)) {
            (item.resize)(size);
            self.widget.attach(
                &item.widget,
                line(cell.column),
                line(cell.row),
                line(cell.width),
                line(cell.height),
            );
        }
        // Every column there, however few controls are, for each to be a
        // quarter of the card.
        if !shown.is_empty() {
            for column in 0..COLUMNS {
                self.widget.attach(
                    &gtk::Box::builder().can_target(false).build(),
                    line(column),
                    0,
                    1,
                    1,
                );
            }
        }
        self.widget.set_visible(!shown.is_empty());
        (self.arranged)(self.widget.upcast_ref());
    }
}

fn line(count: u32) -> i32 {
    i32::try_from(count).unwrap_or(i32::MAX)
}
