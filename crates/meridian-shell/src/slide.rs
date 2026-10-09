//! A widget holding one child, drawn moved and scaled from where it is
//! laid out: moving it is only allocating it again, never measuring it, and
//! it can move by less than a pixel. One told to glide goes to a new place
//! in its parent, and grows or shrinks to a new size, from where and as it
//! was seen, rather than jumping there.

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
        /// While it glides: how far right and down of its place the child
        /// is drawn, and how much wider and taller than it; each going to
        /// none.
        pub glide: OnceCell<[Sprung; 4]>,
        /// Where in its parent it was last laid out, and its size, while it
        /// is shown.
        pub placed: Cell<Option<[f64; 4]>>,
        /// While it is laid out, when its springs moving need not lay it
        /// out again.
        pub allocating: Cell<bool>,
        /// Whether it takes only as much room down as its child shows, for
        /// what is under it to move up and down with its coming and going.
        pub makes_room: Cell<bool>,
        /// Where in its parent it is drawn whatever its place, while held.
        pub held: Cell<Option<(f64, f64)>>,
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
            let Some(child) = self.obj().first_child() else {
                return (0, 0, -1, -1);
            };
            let measured = child.measure(orientation, for_size);
            let Some(shown) = self
                .shown
                .get()
                .filter(|_| self.makes_room.get() && orientation == gtk::Orientation::Vertical)
            else {
                return measured;
            };
            let room =
                |height: i32| (f64::from(height) * shown.value().clamp(0.0, 1.0)).round() as i32;
            (room(measured.0), room(measured.1), -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            self.allocating.set(true);
            self.follow_place(width, height);
            self.allocating.set(false);
            let Some(child) = self.obj().first_child() else {
                return;
            };
            let [x, y, wider, taller] = self.glided();
            let width = (f64::from(width) + wider).round() as i32;
            let width = width.max(child.measure(gtk::Orientation::Horizontal, -1).0);
            let height = (f64::from(height) + taller).round() as i32;
            let height = height.max(child.measure(gtk::Orientation::Vertical, width).0);
            let pose = self.pose.get();
            let middle = graphene::Point::new(width as f32 / 2.0, height as f32 / 2.0);
            let drawn = gsk::Transform::new()
                .translate(&graphene::Point::new(
                    (pose.x + x) as f32 + middle.x(),
                    (pose.y + y) as f32 + middle.y(),
                ))
                .scale(pose.scale as f32, pose.scale as f32)
                .translate(&graphene::Point::new(-middle.x(), -middle.y()));
            child.allocate(width, height, baseline, Some(drawn));
        }
    }
}

impl imp::Slide {
    fn glided(&self) -> [f64; 4] {
        self.glide
            .get()
            .map_or([0.0; 4], |glide| glide.each_ref().map(Sprung::value))
    }

    fn follow_place(&self, width: i32, height: i32) {
        let Some(glide) = self.glide.get() else {
            return;
        };
        let slide = self.obj();
        let Some(origin) = slide
            .parent()
            .and_then(|parent| slide.compute_point(&parent, &graphene::Point::zero()))
        else {
            return;
        };
        let placed = [
            f64::from(origin.x()),
            f64::from(origin.y()),
            f64::from(width),
            f64::from(height),
        ];
        let before = self.placed.replace(Some(placed));
        if crate::motion::reduced() {
            return;
        }
        let held = self.held.get();
        if let Some((x, y)) = held {
            glide[0].set(x - placed[0]);
            glide[1].set(y - placed[1]);
        }
        let moved = |before: &[f64; 4]| {
            before
                .iter()
                .zip(placed)
                .any(|(before, placed)| (before - placed).abs() > f64::EPSILON)
        };
        let Some(before) = before.filter(moved) else {
            return;
        };
        for (along, (glide, (before, placed))) in
            glide.iter().zip(before.into_iter().zip(placed)).enumerate()
        {
            // Held, it is drawn where it is held, and only its size glides.
            if held.is_none() || along >= 2 {
                glide.shift(before - placed, Spring::QUICK);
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

    /// Puts the child `away` of the way to how `aside` has it, at once, and
    /// faded as far: where the fingers hold it on its way out.
    pub fn set_away(&self, aside: Pose, away: f64) {
        self.imp().aside.set(aside);
        self.shown().set(1.0 - away);
    }

    /// Has it take only as much room down as its child shows, clipped to
    /// it: what is under it moves along as it comes and goes.
    pub fn set_makes_room(&self) {
        self.imp().makes_room.set(true);
        self.set_overflow(gtk::Overflow::Hidden);
    }

    /// Shows it, fading in from how `aside` has it; or fades it out that
    /// way, then hides it.
    pub fn reveal(&self, shown: bool, aside: Pose, spring: Spring) {
        if shown {
            if !self.is_visible() {
                self.set_shown(false);
                self.set_visible(true);
            }
            self.show(true, aside, spring, || ());
        } else {
            let slide = self.downgrade();
            self.show(false, aside, spring, move || {
                if let Some(slide) = slide.upgrade() {
                    slide.set_visible(false);
                }
            });
        }
    }

    /// Has it glide to a new place in its parent and grow or shrink to a
    /// new size, rather than jump there.
    pub fn set_glides(&self) {
        let imp = self.imp();
        if imp.glide.get().is_some() {
            return;
        }
        let glide = [(); 4].map(|()| {
            let slide = self.downgrade();
            Sprung::new(self, 0.0, move |_| {
                if let Some(slide) = slide.upgrade()
                    && !slide.imp().allocating.get()
                {
                    slide.queue_allocate();
                }
            })
        });
        let _ = imp.glide.set(glide);
        let slide = self.downgrade();
        self.connect_unmap(move |_| {
            if let Some(slide) = slide.upgrade() {
                slide.imp().placed.set(None);
            }
        });
    }

    /// Draws it with its top left corner at `at` in its parent, wherever it
    /// is laid out; or, with none, sends it from there to its place.
    pub fn hold_at(&self, at: Option<(f64, f64)>) {
        let imp = self.imp();
        // Laid out again, GTK tells of the pointer as if it moved, and a
        // drag holding it here would do so again, each frame.
        if imp.held.replace(at) == at {
            return;
        }
        if let (Some(glide), None) = (imp.glide.get(), at) {
            for glide in &glide[..2] {
                glide.to(0.0, Spring::QUICK, || ());
            }
        }
        self.queue_allocate();
    }

    /// Where its top left corner is drawn in its parent.
    pub fn drawn_at(&self) -> Option<(f64, f64)> {
        let imp = self.imp();
        let [x, y, ..] = imp.placed.get()?;
        let pose = imp.pose.get();
        let [right, down, ..] = imp.glided();
        Some((x + pose.x + right, y + pose.y + down))
    }

    fn shown(&self) -> &Sprung {
        self.imp().shown.get_or_init(|| {
            let slide = self.downgrade();
            Sprung::new(self, self.opacity(), move |shown| {
                if let Some(slide) = slide.upgrade() {
                    slide.set_pose(slide.imp().aside.get().by(1.0 - shown));
                    slide.set_opacity(shown.clamp(0.0, 1.0));
                    if slide.imp().makes_room.get() {
                        let moving = (shown - slide.shown().target()).abs() > f64::EPSILON;
                        crate::uncovering::making_room(&slide, moving);
                        slide.queue_resize();
                    }
                }
            })
        })
    }
}
