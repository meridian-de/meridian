//! A page of Show Apps: its tiles in rows from the top left, in the middle
//! of the room it is given. Each tile has a place by number and goes to
//! another on a spring, which only allocates the page again, never
//! measures it.

use std::cell::{Cell, RefCell};

use gtk::{glib, graphene, gsk, prelude::*, subclass::prelude::*};

use super::{TILE_HEIGHT, TILE_WIDTH, int};
use crate::motion::{self, Fade, Spring, Sprung};

const ICON_MIDDLE: f64 = 63.0;

mod imp {
    use super::{Cell, Fade, RefCell, Sprung, TILE_HEIGHT, TILE_WIDTH, glib, graphene, gsk, int};
    use gtk::{prelude::*, subclass::prelude::*};

    /// A tile and where it is drawn, in columns and rows from the top left.
    pub struct Place {
        pub tile: gtk::Widget,
        pub column: Sprung,
        pub row: Sprung,
        pub shown: Fade,
    }

    #[derive(Default)]
    pub struct TilePage {
        /// The columns and rows of tiles it has room for.
        pub size: Cell<(usize, usize)>,
        pub places: RefCell<Vec<Place>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for TilePage {
        const NAME: &'static str = "MeridianTilePage";
        type Type = super::TilePage;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for TilePage {
        fn dispose(&self) {
            self.places.take();
            while let Some(child) = self.obj().first_child() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for TilePage {
        fn measure(&self, orientation: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            let (columns, rows) = self.size.get();
            let size = if orientation == gtk::Orientation::Horizontal {
                int(columns) * TILE_WIDTH
            } else {
                int(rows) * TILE_HEIGHT
            };
            (size, size, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, _: i32) {
            let (left, top) = self.obj().corner(width, height);
            for place in self.places.borrow().iter() {
                // Asked of each, as GTK wants before giving it room.
                place.tile.measure(gtk::Orientation::Horizontal, -1);
                let at = graphene::Point::new(
                    (left + place.column.value() * f64::from(TILE_WIDTH)) as f32,
                    (top + place.row.value() * f64::from(TILE_HEIGHT)) as f32,
                );
                place.tile.allocate(
                    TILE_WIDTH,
                    TILE_HEIGHT,
                    -1,
                    Some(gsk::Transform::new().translate(&at)),
                );
            }
        }
    }
}

glib::wrapper! {
    pub struct TilePage(ObjectSubclass<imp::TilePage>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl TilePage {
    /// With room for `columns` by `rows` tiles, whether or not it is full.
    pub fn new(columns: usize, rows: usize) -> Self {
        let page: Self = glib::Object::new();
        page.imp().size.set((columns, rows));
        page
    }

    fn corner(&self, width: i32, height: i32) -> (f64, f64) {
        let (columns, rows) = self.imp().size.get();
        (
            f64::from(width - int(columns) * TILE_WIDTH) / 2.0,
            f64::from(height - int(rows) * TILE_HEIGHT) / 2.0,
        )
    }

    fn cell(&self, slot: usize) -> (f64, f64) {
        let columns = self.imp().size.get().0.max(1);
        ((slot % columns) as f64, (slot / columns) as f64)
    }

    /// Adds `tile` at the place numbered `slot`, row by row.
    pub fn add(&self, tile: &impl IsA<gtk::Widget>, slot: usize) {
        let tile = tile.clone().upcast::<gtk::Widget>();
        tile.set_parent(self);
        let (column, row) = self.cell(slot);
        let moved = || {
            let page = self.downgrade();
            move |_| {
                if let Some(page) = page.upgrade() {
                    page.queue_allocate();
                }
            }
        };
        self.imp().places.borrow_mut().push(imp::Place {
            column: Sprung::new(self, column, moved()),
            row: Sprung::new(self, row, moved()),
            shown: Fade::new(&tile),
            tile,
        });
    }

    /// Sends `tile` to the place numbered `slot`; with none on this page,
    /// it fades where it is.
    pub fn put(&self, tile: &impl IsA<gtk::Widget>, slot: Option<usize>) {
        let places = self.imp().places.borrow();
        let Some(place) = places.iter().find(|place| place.tile == *tile.as_ref()) else {
            return;
        };
        place.shown.to(slot.is_some(), Spring::QUICK, || ());
        if let Some(slot) = slot {
            let (column, row) = self.cell(slot);
            let spring = motion::travelling(Spring::SWIFT);
            place.column.to(column, spring, || ());
            place.row.to(row, spring, || ());
        }
    }

    /// Where a tile whose icon's middle is at a point of the page would be,
    /// in columns and rows from the top left.
    pub fn spot_at(&self, x: f64, y: f64) -> (f64, f64) {
        let (left, top) = self.corner(self.width(), self.height());
        (
            (x - left) / f64::from(TILE_WIDTH) - 0.5,
            (y - top - ICON_MIDDLE) / f64::from(TILE_HEIGHT),
        )
    }

    /// Has `tile` go to its place from `spot`, in columns and rows.
    pub fn bring_from(&self, tile: &impl IsA<gtk::Widget>, (column, row): (f64, f64)) {
        let places = self.imp().places.borrow();
        let Some(place) = places.iter().find(|place| place.tile == *tile.as_ref()) else {
            return;
        };
        let spring = motion::travelling(Spring::SWIFT);
        for (sprung, from) in [(&place.column, column), (&place.row, row)] {
            let to = sprung.target();
            sprung.set(from);
            sprung.to(to, spring, || ());
        }
    }

    /// The place at a point of the page, the nearest for a point beside
    /// them all, and how far across it the point is, from 0 to 1.
    pub fn slot_at(&self, x: f64, y: f64) -> (usize, f64) {
        let (columns, rows) = self.imp().size.get();
        let (left, top) = self.corner(self.width(), self.height());
        let across = ((x - left) / f64::from(TILE_WIDTH)).clamp(0.0, columns as f64);
        let column = (across as usize).min(columns.saturating_sub(1));
        let row =
            (((y - top) / f64::from(TILE_HEIGHT)).max(0.0) as usize).min(rows.saturating_sub(1));
        (row * columns + column, across - column as f64)
    }
}
