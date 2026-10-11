//! A line too long for its room, sliding to its end and back, waiting a
//! while at each; one that fits stays still.

use std::cell::{Cell, RefCell};

use gtk::{glib, graphene, gsk, prelude::*, subclass::prelude::*};

const FADE: f32 = 12.0;
/// How fast it slides, in pixels a second, and how long it waits at each
/// end.
const SPEED: f64 = 30.0;
const WAIT: f64 = 2.0;

mod imp {
    use super::{Cell, RefCell, glib};
    use gtk::{prelude::*, subclass::prelude::*};

    #[derive(Default)]
    pub struct Marquee {
        pub child: RefCell<Option<gtk::Widget>>,
        /// The widest it asks to be.
        pub widest: Cell<i32>,
        /// How far the child is slid to the left.
        pub offset: Cell<f64>,
        pub tick: RefCell<Option<gtk::TickCallbackId>>,
        /// When the slide began, in microseconds.
        pub began: Cell<i64>,
        /// When it last moved.
        pub moved: Cell<i64>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Marquee {
        const NAME: &'static str = "MeridianMarquee";
        type Type = super::Marquee;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Marquee {
        fn dispose(&self) {
            if let Some(child) = self.child.take() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for Marquee {
        fn measure(&self, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            let Some(child) = self.child.borrow().clone() else {
                return (0, 0, -1, -1);
            };
            if orientation == gtk::Orientation::Vertical {
                return child.measure(orientation, -1);
            }
            let (_, natural, _, _) = child.measure(orientation, for_size);
            (0, natural.min(self.widest.get()), -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            self.obj().slid(width, height, baseline);
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let widget = self.obj();
            let Some(child) = self.child.borrow().clone() else {
                return;
            };
            if child.width() <= widget.width() {
                widget.snapshot_child(&child, snapshot);
                return;
            }
            // Faded at the ends it runs past.
            super::fade_ends(&widget, snapshot, self.offset.get(), child.width());
            widget.snapshot_child(&child, snapshot);
            snapshot.pop();
        }

        fn unmap(&self) {
            self.obj().stop();
            self.parent_unmap();
        }
    }
}

fn fade_ends(marquee: &Marquee, snapshot: &gtk::Snapshot, offset: f64, wide: i32) {
    let width = marquee.width() as f32;
    let height = marquee.height() as f32;
    snapshot.push_mask(gsk::MaskMode::Alpha);
    let left = if offset > 0.5 { FADE } else { 0.0 };
    let right = if f64::from(wide) - offset > f64::from(marquee.width()) + 0.5 {
        FADE
    } else {
        0.0
    };
    let clear = gtk::gdk::RGBA::new(0.0, 0.0, 0.0, 0.0);
    let solid = gtk::gdk::RGBA::BLACK;
    let stops = [
        gsk::ColorStop::new(0.0, if left > 0.0 { clear } else { solid }),
        gsk::ColorStop::new(left / width, solid),
        gsk::ColorStop::new(1.0 - right / width, solid),
        gsk::ColorStop::new(1.0, if right > 0.0 { clear } else { solid }),
    ];
    snapshot.append_linear_gradient(
        &graphene::Rect::new(0.0, 0.0, width, height),
        &graphene::Point::new(0.0, 0.0),
        &graphene::Point::new(width, 0.0),
        &stops,
    );
    snapshot.pop();
}

glib::wrapper! {
    pub struct Marquee(ObjectSubclass<imp::Marquee>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Marquee {
    /// Holds `child`, asking to be `widest` pixels wide at most.
    pub fn new(child: &impl IsA<gtk::Widget>, widest: i32) -> Self {
        let marquee: Self = glib::Object::new();
        marquee.set_overflow(gtk::Overflow::Hidden);
        child.set_parent(&marquee);
        let imp = marquee.imp();
        imp.child.replace(Some(child.clone().upcast()));
        imp.widest.set(widest);
        marquee
    }

    fn slid(&self, width: i32, height: i32, baseline: i32) {
        let imp = self.imp();
        let Some(child) = imp.child.borrow().clone() else {
            return;
        };
        let (_, natural, _, _) = child.measure(gtk::Orientation::Horizontal, height);
        let room = f64::from((natural - width).max(0));
        if room > 0.0 {
            self.start();
        } else {
            self.stop();
        }
        let offset = imp.offset.get().min(room) as f32;
        let transform = gsk::Transform::new().translate(&graphene::Point::new(-offset, 0.0));
        child.allocate(natural.max(width), height, baseline, Some(transform));
    }

    fn start(&self) {
        let imp = self.imp();
        if imp.tick.borrow().is_some() || !self.is_mapped() || !crate::motion::may_move(self) {
            return;
        }
        imp.began.set(-1);
        imp.tick
            .replace(Some(self.add_tick_callback(|marquee, clock| {
                marquee.move_on(clock.frame_time());
                glib::ControlFlow::Continue
            })));
    }

    fn stop(&self) {
        let imp = self.imp();
        if let Some(tick) = imp.tick.take() {
            tick.remove();
        }
        imp.offset.set(0.0);
    }

    fn move_on(&self, now: i64) {
        let imp = self.imp();
        if imp.began.get() < 0 {
            imp.began.set(now);
        }
        if now - imp.moved.get() < crate::motion::IDLE_FRAME {
            return;
        }
        imp.moved.set(now);
        let Some(child) = imp.child.borrow().clone() else {
            return;
        };
        let (_, natural, _, _) = child.measure(gtk::Orientation::Horizontal, self.height());
        let room = f64::from((natural - self.width()).max(0));
        let travel = room / SPEED;
        let cycle = 2.0 * (WAIT + travel);
        let into = ((now - imp.began.get()) as f64 / 1e6) % cycle;
        let share = if into < WAIT {
            0.0
        } else if into < WAIT + travel {
            (into - WAIT) / travel
        } else if into < 2.0 * WAIT + travel {
            1.0
        } else {
            1.0 - (into - 2.0 * WAIT - travel) / travel
        };
        // Eased at each end.
        let eased = 0.5 - 0.5 * (share * std::f64::consts::PI).cos();
        imp.offset.set(eased * room);
        self.queue_allocate();
    }
}
