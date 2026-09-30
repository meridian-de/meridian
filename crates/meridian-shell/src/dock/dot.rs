//! The dot under a dock icon, long for the app in use: it lengthens on a
//! spring within the room of its longest, so that nothing is measured anew
//! as it does.

use std::cell::OnceCell;

use gtk::{glib, graphene, gsk, prelude::*, subclass::prelude::*};

use crate::motion::{self, Spring, Sprung};

mod imp {
    use super::{OnceCell, Sprung, glib, graphene, gsk};
    use gtk::{prelude::*, subclass::prelude::*};

    #[derive(Default)]
    pub struct Dot {
        /// How far it is the long one, from 0 to 1.
        pub long: OnceCell<Sprung>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Dot {
        const NAME: &'static str = "MeridianDockDot";
        type Type = super::Dot;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Dot {}

    impl WidgetImpl for Dot {
        // As wide as the style has the long one, and as tall as a dot is
        // across.
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let dot = self.obj();
            let (long, short) = (dot.width() as f32, dot.height() as f32);
            let width = short + (long - short) * self.long.get().map_or(0.0, Sprung::value) as f32;
            let bounds = graphene::Rect::new((long - width) / 2.0, 0.0, width, short);
            snapshot.push_rounded_clip(&gsk::RoundedRect::from_rect(bounds, short / 2.0));
            snapshot.append_color(&dot.color(), &bounds);
            snapshot.pop();
        }
    }
}

glib::wrapper! {
    pub struct Dot(ObjectSubclass<imp::Dot>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Dot {
    pub fn new() -> Self {
        let dot: Self = glib::Object::new();
        dot.add_css_class("dock-dot");
        dot.set_halign(gtk::Align::Center);
        dot
    }

    /// Long for the app in use, short for one that only runs.
    pub fn set_long(&self, long: bool) {
        let sprung = self.imp().long.get_or_init(|| {
            let dot = self.downgrade();
            Sprung::new(self, 0.0, move |_| {
                if let Some(dot) = dot.upgrade() {
                    dot.queue_draw();
                }
            })
        });
        sprung.to(
            f64::from(u8::from(long)),
            motion::travelling(Spring::QUICK),
            || (),
        );
    }
}
