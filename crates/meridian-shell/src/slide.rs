//! A widget holding one child, drawn moved by an offset from where it is
//! laid out: moving it is only allocating it again, never measuring it, and
//! it can move by less than a pixel.

use std::cell::{Cell, OnceCell};

use gtk::{glib, graphene, gsk, prelude::*, subclass::prelude::*};

use crate::motion::{Spring, Sprung};

mod imp {
    use super::{Cell, OnceCell, Sprung, glib, graphene, gsk};
    use gtk::{prelude::*, subclass::prelude::*};

    #[derive(Default)]
    pub struct Slide {
        pub offset: Cell<(f64, f64)>,
        /// How much the child shows, from 0 to 1, and how far aside of its
        /// place it is when it does not.
        pub shown: OnceCell<Sprung>,
        pub aside: Cell<(f64, f64)>,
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

    /// Shows the child in its place, or clears it, at once.
    pub fn set_shown(&self, shown: bool) {
        self.shown().set(if shown { 1.0 } else { 0.0 });
    }

    /// Fades the child in as it comes to its place from `aside` of it, or
    /// out as it goes there, from wherever it is; then runs `done`.
    pub fn show(
        &self,
        shown: bool,
        aside: (f64, f64),
        spring: Spring,
        done: impl FnOnce() + 'static,
    ) {
        self.imp().aside.set(aside);
        self.shown().to(if shown { 1.0 } else { 0.0 }, spring, done);
    }

    fn shown(&self) -> &Sprung {
        self.imp().shown.get_or_init(|| {
            let slide = self.downgrade();
            Sprung::new(self, self.opacity(), move |shown| {
                if let Some(slide) = slide.upgrade() {
                    let (x, y) = slide.imp().aside.get();
                    slide.set_offset(x * (1.0 - shown), y * (1.0 - shown));
                    slide.set_opacity(shown.clamp(0.0, 1.0));
                }
            })
        })
    }
}
