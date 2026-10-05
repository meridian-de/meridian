//! One of several widgets in one place, the one put in another's place
//! fading in as that one fades out, on a spring: as a stack crossfades,
//! sent back half way from where it is.

use std::cell::RefCell;

use gtk::{glib, prelude::*, subclass::prelude::*};

use crate::{Spring, widget::Fade};

mod imp {
    use super::{Fade, RefCell, glib};
    use gtk::{prelude::*, subclass::prelude::*};

    #[derive(Default)]
    pub struct Crossfade {
        /// Its children, each with its fade.
        pub children: RefCell<Vec<(gtk::Widget, Fade)>>,
        pub shown: RefCell<Option<gtk::Widget>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Crossfade {
        const NAME: &'static str = "MeridianCrossfade";
        type Type = super::Crossfade;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Crossfade {
        fn dispose(&self) {
            self.children.take();
            while let Some(child) = self.obj().first_child() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for Crossfade {
        fn request_mode(&self) -> gtk::SizeRequestMode {
            self.shown
                .borrow()
                .as_ref()
                .map_or(gtk::SizeRequestMode::ConstantSize, |shown| {
                    shown.request_mode()
                })
        }

        fn measure(&self, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            self.shown
                .borrow()
                .as_ref()
                .map_or((0, 0, -1, -1), |shown| shown.measure(orientation, for_size))
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            let mut child = self.obj().first_child();
            while let Some(current) = child {
                if current.is_child_visible() {
                    // One fading out may need more than the one shown.
                    let least = current.measure(gtk::Orientation::Vertical, width).0;
                    current.allocate(width, height.max(least), baseline, None);
                }
                child = current.next_sibling();
            }
        }
    }
}

glib::wrapper! {
    pub struct Crossfade(ObjectSubclass<imp::Crossfade>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for Crossfade {
    fn default() -> Self {
        glib::Object::new()
    }
}

impl Crossfade {
    /// `child` among the others, shown if it is the first.
    pub fn add(&self, child: &impl IsA<gtk::Widget>) {
        let child = child.upcast_ref::<gtk::Widget>();
        child.set_parent(self);
        let first = self.imp().children.borrow().is_empty();
        if !first {
            child.set_child_visible(false);
            child.set_opacity(0.0);
        }
        self.imp()
            .children
            .borrow_mut()
            .push((child.clone(), Fade::new(child)));
        if first {
            self.set_shown(child);
        }
    }

    pub fn shown(&self) -> Option<gtk::Widget> {
        self.imp().shown.borrow().clone()
    }

    /// Shows `child` at once, the others gone.
    pub fn set_shown(&self, child: &impl IsA<gtk::Widget>) {
        self.turn_to(child.upcast_ref(), None);
    }

    /// Fades `child` in on `spring` as the one shown fades out.
    pub fn show(&self, child: &impl IsA<gtk::Widget>, spring: Spring) {
        self.turn_to(child.upcast_ref(), Some(spring));
    }

    fn turn_to(&self, shown: &gtk::Widget, spring: Option<Spring>) {
        if spring.is_some() && self.shown().as_ref() == Some(shown) {
            return;
        }
        self.imp().shown.replace(Some(shown.clone()));
        for (child, fade) in self.imp().children.borrow().iter() {
            let showing = child == shown;
            child.set_can_target(showing);
            if showing {
                child.set_child_visible(true);
            }
            let Some(spring) = spring else {
                fade.set(showing);
                child.set_child_visible(showing);
                continue;
            };
            let gone = (!showing).then(|| child.downgrade());
            fade.to(showing, spring, move || {
                if let Some(child) = gone.and_then(|gone| gone.upgrade()) {
                    child.set_child_visible(false);
                }
            });
        }
        self.queue_resize();
    }
}
