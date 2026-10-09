//! Room made for a widget, or taken back, on a spring rather than on GTK's
//! own curve: the child is laid out whole from the start, and as much of it
//! shows as the room so far uncovers. Turned back half way, it goes back
//! from where it is.

use std::cell::{Cell, OnceCell};

use gtk::{glib, prelude::*, subclass::prelude::*};

use crate::motion::{self, Spring, Sprung};

mod imp {
    use super::{Cell, OnceCell, Sprung, glib};
    use gtk::{prelude::*, subclass::prelude::*};

    #[derive(Default)]
    pub struct Reveal {
        /// How much of the room there is, from none to all of it.
        pub open: OnceCell<Sprung>,
        /// Along which the room opens.
        pub vertical: Cell<bool>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Reveal {
        const NAME: &'static str = "MeridianReveal";
        type Type = super::Reveal;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Reveal {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            obj.set_overflow(gtk::Overflow::Hidden);
            let weak = obj.downgrade();
            let _ = self.open.set(Sprung::new(&*obj, 0.0, move |open| {
                if let Some(reveal) = weak.upgrade() {
                    let moving = (open - reveal.open().target()).abs() > f64::EPSILON;
                    crate::uncovering::making_room(&reveal, moving);
                    reveal.show_child();
                    reveal.queue_resize();
                }
            }));
        }

        fn dispose(&self) {
            while let Some(child) = self.obj().first_child() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for Reveal {
        fn request_mode(&self) -> gtk::SizeRequestMode {
            self.obj()
                .first_child()
                .map_or(gtk::SizeRequestMode::ConstantSize, |child| {
                    child.request_mode()
                })
        }

        fn measure(&self, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            let obj = self.obj();
            let Some(child) = obj.first_child() else {
                return (0, 0, -1, -1);
            };
            if orientation != obj.along() {
                // The child is laid out whole, never in the part of it shown:
                // measured for all of it.
                let whole = if for_size < 0 {
                    -1
                } else {
                    let (least, natural, _, _) = child.measure(obj.along(), -1);
                    natural.max(least)
                };
                let (least, natural, _, _) = child.measure(orientation, whole);
                return (least, natural, -1, -1);
            }
            let (least, natural, _, _) = child.measure(orientation, for_size);
            let open = self.open.get().map_or(0.0, Sprung::value).clamp(0.0, 1.0);
            let shown = |size: i32| (f64::from(size) * open).round() as i32;
            let whole = shown(natural.max(least));
            // Measured for no width, wrapping text is at its tallest, which
            // GTK takes for the least it ever needs: a window over it would
            // be told it is too short for its own height.
            let traded_first = if orientation == gtk::Orientation::Vertical {
                gtk::SizeRequestMode::HeightForWidth
            } else {
                gtk::SizeRequestMode::WidthForHeight
            };
            if for_size < 0 && child.request_mode() == traded_first {
                return (shown(least), whole, -1, -1);
            }
            (whole, whole, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, _baseline: i32) {
            let obj = self.obj();
            let Some(child) = obj.first_child() else {
                return;
            };
            let along = obj.along();
            let across = if along == gtk::Orientation::Vertical {
                width
            } else {
                height
            };
            let (least, natural, _, _) = child.measure(along, across);
            let whole = natural.max(least);
            if along == gtk::Orientation::Vertical {
                child.allocate(width, whole, -1, None);
            } else {
                child.allocate(whole, height, -1, None);
            }
        }
    }
}

glib::wrapper! {
    pub struct Reveal(ObjectSubclass<imp::Reveal>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Reveal {
    /// Closed, opening along `orientation`.
    pub fn new(orientation: gtk::Orientation) -> Self {
        let reveal: Self = glib::Object::new();
        reveal
            .imp()
            .vertical
            .set(orientation == gtk::Orientation::Vertical);
        reveal
    }

    pub fn set_child(&self, child: &impl IsA<gtk::Widget>) {
        while let Some(old) = self.first_child() {
            old.unparent();
        }
        child.set_parent(self);
        self.show_child();
    }

    /// Whether it is open, or opening.
    pub fn opens(&self) -> bool {
        self.open().target() > 0.5
    }

    /// Open or closed at once.
    pub fn set_open(&self, open: bool) {
        self.open().set(f64::from(u8::from(open)));
    }

    /// Opens or closes from where it is, then runs `done`; turned back
    /// first, `done` is not run.
    pub fn open_to(&self, open: bool, done: impl FnOnce() + 'static) {
        self.open().to(
            f64::from(u8::from(open)),
            motion::travelling(Spring::SWIFT),
            done,
        );
        self.show_child();
    }

    fn open(&self) -> &Sprung {
        self.imp().open.get().expect("made with its spring")
    }

    fn along(&self) -> gtk::Orientation {
        if self.imp().vertical.get() {
            gtk::Orientation::Vertical
        } else {
            gtk::Orientation::Horizontal
        }
    }

    fn show_child(&self) {
        let open = self.open();
        let any = open.value() > 0.0 || open.target() > 0.0;
        if let Some(child) = self.first_child() {
            child.set_child_visible(any);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc, time::Duration};

    use super::*;
    use crate::probe::{in_session, show, spin, spin_until};

    fn tall(reveal: &Reveal) -> i32 {
        reveal.measure(gtk::Orientation::Vertical, 100).1
    }

    #[test]
    fn a_room_turned_back_closes_from_where_it_got_to() {
        in_session(|| {
            let child = gtk::Box::builder().height_request(100).build();
            let reveal = Reveal::new(gtk::Orientation::Vertical);
            reveal.set_child(&child);
            let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
            holder.append(&reveal);
            let _window = show(&holder);
            assert_eq!(tall(&reveal), 0);
            assert!(!child.is_child_visible());
            let opened = Rc::new(Cell::new(false));
            let seen = Rc::clone(&opened);
            reveal.open_to(true, move || seen.set(true));
            assert!(child.is_child_visible());
            spin_until("it half open", || tall(&reveal) > 30);
            let half = tall(&reveal);
            assert!(half < 100, "open at once");
            let closed = Rc::new(Cell::new(false));
            let seen = Rc::clone(&closed);
            reveal.open_to(false, move || seen.set(true));
            spin(Duration::from_millis(10));
            assert!(
                tall(&reveal) >= half - 20,
                "jumped back to {}",
                tall(&reveal)
            );
            spin_until("it closed", || closed.get());
            assert!(!opened.get(), "turned back, yet told it opened");
            assert_eq!(tall(&reveal), 0);
            assert!(!child.is_child_visible());
        });
    }

    #[test]
    fn wrapping_text_needs_no_more_room_for_no_width_than_for_some() {
        in_session(|| {
            let text = gtk::Label::builder()
                .label("a few words that wrap onto more lines the narrower they are")
                .wrap(true)
                .lines(4)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .max_width_chars(1)
                .build();
            let reveal = Reveal::new(gtk::Orientation::Vertical);
            reveal.set_child(&text);
            reveal.set_open(true);
            let unbounded = reveal.measure(gtk::Orientation::Vertical, -1).0;
            let wide = reveal.measure(gtk::Orientation::Vertical, 400).1;
            assert!(unbounded <= wide, "{unbounded} for no width, {wide} at 400");
        });
    }
}
