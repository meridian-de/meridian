//! A widget holding one child, drawn moved by an offset from where it is
//! laid out: moving it is only allocating it again, never measuring it, and
//! it can move by less than a pixel.

use std::cell::Cell;

use gtk::{glib, graphene, gsk, prelude::*, subclass::prelude::*};

mod imp {
    use super::{Cell, glib, graphene, gsk};
    use gtk::{prelude::*, subclass::prelude::*};

    #[derive(Default)]
    pub struct Slide {
        pub offset: Cell<(f64, f64)>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Slide {
        const NAME: &'static str = "MeridianSlide";
        type Type = super::Slide;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Slide {
        fn dispose(&self) {
            while let Some(child) = self.obj().first_child() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for Slide {
        // Otherwise taken as of a constant size, and measured for no width,
        // where wrapping labels are at their tallest.
        fn request_mode(&self) -> gtk::SizeRequestMode {
            self.obj()
                .first_child()
                .map_or(gtk::SizeRequestMode::ConstantSize, |child| {
                    child.request_mode()
                })
        }

        fn measure(&self, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            self.obj()
                .first_child()
                .map_or((0, 0, -1, -1), |child| child.measure(orientation, for_size))
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            if let Some(child) = self.obj().first_child() {
                let (x, y) = self.offset.get();
                let moved =
                    gsk::Transform::new().translate(&graphene::Point::new(x as f32, y as f32));
                child.allocate(width, height, baseline, Some(moved));
            }
        }
    }
}

glib::wrapper! {
    pub struct Slide(ObjectSubclass<imp::Slide>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Slide {
    pub fn new(child: &impl IsA<gtk::Widget>) -> Self {
        let slide: Self = glib::Object::new();
        child.set_parent(&slide);
        slide
    }

    /// Draws the child `x` right and `y` down from where it is laid out.
    pub fn set_offset(&self, x: f64, y: f64) {
        // Asked for less motion, the child only fades where it is.
        let (x, y) = if crate::motion::reduced() {
            (0.0, 0.0)
        } else {
            (x, y)
        };
        let (was_x, was_y) = self.imp().offset.replace((x, y));
        if (was_x - x).abs() > f64::EPSILON || (was_y - y).abs() > f64::EPSILON {
            self.queue_allocate();
        }
    }
}
