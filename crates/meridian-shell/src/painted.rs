//! A widget drawn by a function of its own into its snapshot, which the GPU
//! draws: for pictures and what is painted over them.

use std::cell::RefCell;

use gtk::{glib, prelude::*, subclass::prelude::*};

type Draw = Box<dyn Fn(&Painted, &gtk::Snapshot, f32, f32)>;

mod imp {
    use super::{Draw, RefCell, glib};
    use gtk::{prelude::*, subclass::prelude::*};

    #[derive(Default)]
    pub struct Painted {
        pub draw: RefCell<Option<Draw>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Painted {
        const NAME: &'static str = "MeridianPainted";
        type Type = super::Painted;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Painted {}

    impl WidgetImpl for Painted {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let widget = self.obj();
            if let Some(draw) = self.draw.borrow().as_ref() {
                draw(
                    &widget,
                    snapshot,
                    widget.width() as f32,
                    widget.height() as f32,
                );
            }
        }
    }
}

glib::wrapper! {
    pub struct Painted(ObjectSubclass<imp::Painted>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Painted {
    /// Drawn by `draw`, given the widget, the snapshot and the widget's
    /// width and height.
    pub fn new(draw: impl Fn(&Self, &gtk::Snapshot, f32, f32) + 'static) -> Self {
        let painted: Self = glib::Object::new();
        painted.imp().draw.replace(Some(Box::new(draw)));
        painted
    }

    /// Drawn by `draw` from now on.
    pub fn set_draw(&self, draw: impl Fn(&Self, &gtk::Snapshot, f32, f32) + 'static) {
        self.imp().draw.replace(Some(Box::new(draw)));
        self.queue_draw();
    }
}
