//! A widget as tall as its child, getting there on a spring rather than at
//! once: the child is laid out whole from the top, and as much of it shows
//! as the height so far uncovers. Growing or shrinking, only it and what is
//! around it are laid out again, never what is in it. While a room in it
//! opens or closes on a spring of its own, it is as tall as its child as
//! that goes, rather than chasing it on a second spring and lagging behind.

use std::cell::{Cell, OnceCell, RefCell};

use gtk::{glib, prelude::*, subclass::prelude::*};

use crate::motion::{self, Spring, Sprung};

mod imp {
    use super::{Cell, OnceCell, Sprung, glib};
    use gtk::{prelude::*, subclass::prelude::*};

    #[derive(Default)]
    pub struct Uncovering {
        pub height: OnceCell<Sprung>,
        /// The height it goes to: its child's, unless held at another.
        pub target: Cell<Option<i32>>,
        pub held: Cell<bool>,
        /// Shown and not laid out since, which it is as tall as its child
        /// at once for.
        pub fresh: Cell<bool>,
        /// The spring is to be sent on at the next turn of the main loop.
        pub sending: Cell<bool>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Uncovering {
        const NAME: &'static str = "MeridianUncovering";
        type Type = super::Uncovering;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Uncovering {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            obj.set_overflow(gtk::Overflow::Hidden);
            self.fresh.set(true);
            let weak = obj.downgrade();
            let _ = self.height.set(Sprung::new(&*obj, 0.0, move |_| {
                if let Some(uncovering) = weak.upgrade() {
                    uncovering.queue_resize();
                }
            }));
            obj.connect_map(|uncovering| uncovering.imp().fresh.set(true));
        }

        fn dispose(&self) {
            while let Some(child) = self.obj().first_child() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for Uncovering {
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
            if orientation == gtk::Orientation::Horizontal {
                let (least, natural, _, _) = child.measure(orientation, -1);
                return (least, natural, -1, -1);
            }
            let tall = if self.fresh.get() || (!self.held.get() && self.obj().room_moving()) {
                let width = if for_size >= 0 {
                    for_size
                } else {
                    child.measure(gtk::Orientation::Horizontal, -1).1
                };
                child.measure(orientation, width).1
            } else {
                self.height
                    .get()
                    .map_or(0, |height| height.value().round() as i32)
            };
            (0, tall, -1, -1)
        }

        fn size_allocate(&self, width: i32, _height: i32, _baseline: i32) {
            let Some(child) = self.obj().first_child() else {
                return;
            };
            let (least, natural, _, _) = child.measure(gtk::Orientation::Vertical, width);
            child.allocate(width, natural.max(least), -1, None);
            if !self.held.get() && (self.fresh.get() || self.target.get() != Some(natural)) {
                self.target.set(Some(natural));
                self.obj().send();
            }
        }
    }
}

thread_local! {
    static MAKING_ROOM: RefCell<Vec<glib::WeakRef<gtk::Widget>>> = const { RefCell::new(Vec::new()) };
}

/// Tells whether `room`, which makes room in what is around it on a spring
/// of its own, is moving.
pub fn making_room(room: &impl IsA<gtk::Widget>, moving: bool) {
    let room = room.upcast_ref::<gtk::Widget>();
    MAKING_ROOM.with_borrow_mut(|rooms| {
        rooms.retain(|kept| kept.upgrade().is_some_and(|kept| &kept != room));
        if moving {
            rooms.push(room.downgrade());
        }
    });
}

glib::wrapper! {
    pub struct Uncovering(ObjectSubclass<imp::Uncovering>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Uncovering {
    pub fn new(child: &impl IsA<gtk::Widget>) -> Self {
        let uncovering: Self = glib::Object::new();
        child.set_parent(&uncovering);
        uncovering
    }

    /// Goes to `height` now, and stays there rather than following its
    /// child until told to again.
    pub fn hold_at(&self, height: i32) {
        let imp = self.imp();
        imp.held.set(true);
        imp.target.set(Some(height));
        self.go(height);
    }

    /// Follows its child's height again.
    pub fn follow(&self) {
        self.imp().held.set(false);
        self.queue_allocate();
    }

    fn room_moving(&self) -> bool {
        MAKING_ROOM.with_borrow(|rooms| {
            rooms
                .iter()
                .filter_map(glib::WeakRef::upgrade)
                .any(|room| room.is_ancestor(self))
        })
    }

    fn send(&self) {
        let imp = self.imp();
        if imp.sending.replace(true) {
            return;
        }
        let weak = self.downgrade();
        glib::idle_add_local_once(move || {
            let Some(uncovering) = weak.upgrade() else {
                return;
            };
            let imp = uncovering.imp();
            imp.sending.set(false);
            let Some(target) = imp.target.get() else {
                return;
            };
            if imp.fresh.replace(false) || uncovering.room_moving() {
                if let Some(height) = imp.height.get() {
                    height.set(f64::from(target));
                }
            } else {
                uncovering.go(target);
            }
        });
    }

    fn go(&self, height: i32) {
        if let Some(sprung) = self.imp().height.get() {
            sprung.to(f64::from(height), motion::travelling(Spring::SWIFT), || ());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        probe::{in_session, show, spin_until},
        reveal::Reveal,
    };

    #[test]
    fn a_room_closing_in_it_is_followed_rather_than_chased() {
        in_session(|| {
            let room = Reveal::new(gtk::Orientation::Vertical);
            room.set_child(&gtk::Box::builder().height_request(100).build());
            room.set_open(true);
            let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
            content.append(&gtk::Box::builder().height_request(50).build());
            content.append(&room);
            let uncovering = Uncovering::new(&content);
            let holder = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .valign(gtk::Align::Start)
                .build();
            holder.append(&uncovering);
            let _window = show(&holder);
            spin_until("it as tall as its child", || uncovering.height() == 150);
            room.open_to(false, || ());
            let mut most_behind = 0;
            spin_until("it closed up", || {
                let behind = uncovering.height() - content.height();
                most_behind = most_behind.max(behind);
                uncovering.height() == 50
            });
            assert!(most_behind <= 12, "it lagged {most_behind} behind the room");
        });
    }
}
