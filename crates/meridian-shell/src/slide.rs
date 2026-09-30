//! A widget holding one child, drawn moved and scaled from where it is
//! laid out: moving it is only allocating it again, never measuring it, and
//! it can move by less than a pixel.

use std::cell::{Cell, OnceCell};

use gtk::{glib, graphene, gsk, prelude::*, subclass::prelude::*};

use crate::motion::{Spring, Sprung};

/// How a slide's child is drawn, from how it is laid out.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pose {
    /// Right and down of its place.
    pub x: f64,
    pub y: f64,
    /// About the middle of the slide.
    pub scale: f64,
}

impl Default for Pose {
    fn default() -> Self {
        Self::moved(0.0, 0.0)
    }
}

impl Pose {
    pub const fn moved(x: f64, y: f64) -> Self {
        Self { x, y, scale: 1.0 }
    }

    pub const fn scaled(scale: f64) -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            scale,
        }
    }

    /// Scaled about `anchor`, a point of a slide of this `size`.
    pub fn scaled_about(scale: f64, anchor: (f64, f64), size: (f64, f64)) -> Self {
        Self {
            x: (anchor.0 - size.0 / 2.0) * (1.0 - scale),
            y: (anchor.1 - size.1 / 2.0) * (1.0 - scale),
            scale,
        }
    }

    /// This `away` of the way from the child in its place.
    #[must_use]
    pub fn by(self, away: f64) -> Self {
        Self {
            x: self.x * away,
            y: self.y * away,
            scale: 1.0 + (self.scale - 1.0) * away,
        }
    }
}

mod imp {
    use super::{Cell, OnceCell, Pose, Sprung, glib, graphene, gsk};
    use gtk::{prelude::*, subclass::prelude::*};

    #[derive(Default)]
    pub struct Slide {
        pub pose: Cell<Pose>,
        /// How much the child shows, from 0 to 1, and how it is drawn when
        /// it does not.
        pub shown: OnceCell<Sprung>,
        pub aside: Cell<Pose>,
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
                let pose = self.pose.get();
                let middle = graphene::Point::new(width as f32 / 2.0, height as f32 / 2.0);
                let drawn = gsk::Transform::new()
                    .translate(&graphene::Point::new(
                        pose.x as f32 + middle.x(),
                        pose.y as f32 + middle.y(),
                    ))
                    .scale(pose.scale as f32, pose.scale as f32)
                    .translate(&graphene::Point::new(-middle.x(), -middle.y()));
                child.allocate(width, height, baseline, Some(drawn));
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
        self.set_pose(Pose::moved(x, y));
    }

    pub fn set_pose(&self, pose: Pose) {
        // Asked for less motion, the child only fades where it is.
        let pose = if crate::motion::reduced() {
            Pose::default()
        } else {
            pose
        };
        if self.imp().pose.replace(pose) != pose {
            self.queue_allocate();
        }
    }

    /// Shows the child in its place, or clears it, at once.
    pub fn set_shown(&self, shown: bool) {
        self.shown().set(if shown { 1.0 } else { 0.0 });
    }

    /// Fades the child in as it comes to its place from how `aside` has
    /// it, or out as it goes there, from wherever it is; then runs `done`.
    pub fn show(&self, shown: bool, aside: Pose, spring: Spring, done: impl FnOnce() + 'static) {
        self.imp().aside.set(aside);
        self.shown().to(if shown { 1.0 } else { 0.0 }, spring, done);
    }

    fn shown(&self) -> &Sprung {
        self.imp().shown.get_or_init(|| {
            let slide = self.downgrade();
            Sprung::new(self, self.opacity(), move |shown| {
                if let Some(slide) = slide.upgrade() {
                    slide.set_pose(slide.imp().aside.get().by(1.0 - shown));
                    slide.set_opacity(shown.clamp(0.0, 1.0));
                }
            })
        })
    }
}
