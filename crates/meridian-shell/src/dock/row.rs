//! The row the dock's plate and icons are laid out in, which asks the dock
//! where each of them goes: icons grow under the pointer and leap while
//! their apps start, which no box lays out.

use std::{cell::RefCell, rc::Weak};

use gtk::{glib, prelude::*, subclass::prelude::*};

use super::Dock;

mod imp {
    use super::{Dock, RefCell, Weak};
    use gtk::{glib, prelude::*, subclass::prelude::*};

    #[derive(Default)]
    pub struct DockRow {
        pub dock: RefCell<Weak<Dock>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for DockRow {
        const NAME: &'static str = "MeridianDockRow";
        type Type = super::DockRow;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for DockRow {
        fn dispose(&self) {
            while let Some(child) = self.obj().first_child() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for DockRow {
        fn measure(&self, orientation: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            let (least, natural) = self
                .dock
                .borrow()
                .upgrade()
                .map_or((0, 0), |dock| dock.measure(orientation));
            (least, natural, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, _: i32) {
            if let Some(dock) = self.dock.borrow().upgrade() {
                dock.allocate(width, height);
            }
        }
    }
}

glib::wrapper! {
    pub struct DockRow(ObjectSubclass<imp::DockRow>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl DockRow {
    pub fn new() -> Self {
        let row: Self = glib::Object::new();
        row.add_css_class("dock-row");
        row
    }

    pub fn set_dock(&self, dock: Weak<Dock>) {
        self.imp().dock.replace(dock);
    }

    /// The children in the order they are drawn and laid out in.
    pub fn children(&self) -> Vec<gtk::Widget> {
        std::iter::successors(self.first_child(), gtk::Widget::next_sibling).collect()
    }

    /// Puts `child` right after `previous`, or first.
    pub fn place(&self, child: &impl IsA<gtk::Widget>, previous: Option<&gtk::Widget>) {
        let child = child.as_ref();
        if child.parent().as_ref() != Some(self.upcast_ref()) {
            child.set_parent(self);
        }
        child.insert_after(self, previous);
    }
}
