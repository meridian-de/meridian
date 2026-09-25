//! A minimized window's picture in a square as large as an icon: scaled to
//! fit and rounded as it is drawn, so the texture goes to the renderer as
//! it came and the scaling and clipping happen there.

use std::cell::{Cell, RefCell};

use gtk::{gdk, glib, graphene, prelude::*, subclass::prelude::*};

const FILL: f32 = 0.9;
const ROUNDING: f32 = 0.08;

mod imp {
    use super::{Cell, RefCell};
    use gtk::{gdk, glib, graphene, gsk, prelude::*, subclass::prelude::*};

    #[derive(Default)]
    pub struct Preview {
        pub size: Cell<i32>,
        pub texture: RefCell<Option<gdk::Texture>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Preview {
        const NAME: &'static str = "MeridianDockPreview";
        type Type = super::Preview;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Preview {}

    impl WidgetImpl for Preview {
        fn measure(&self, _orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            let size = self.size.get();
            (size, size, -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let Some(texture) = self.texture.borrow().clone() else {
                return;
            };
            let Some(bounds) = self.obj().picture() else {
                return;
            };
            let corner = graphene::Size::new(
                bounds.width() * super::ROUNDING,
                bounds.height() * super::ROUNDING,
            );
            snapshot.push_rounded_clip(&gsk::RoundedRect::new(
                bounds, corner, corner, corner, corner,
            ));
            snapshot.append_scaled_texture(&texture, gsk::ScalingFilter::Trilinear, &bounds);
            snapshot.pop();
        }
    }
}

glib::wrapper! {
    pub struct Preview(ObjectSubclass<imp::Preview>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Preview {
    pub fn new() -> Self {
        glib::Object::new()
    }

    pub fn set_size(&self, size: i32) {
        if self.imp().size.replace(size) != size {
            self.queue_resize();
        }
    }

    /// Where the picture is drawn in the square.
    pub fn picture(&self) -> Option<graphene::Rect> {
        let texture = self.imp().texture.borrow();
        let texture = texture.as_ref()?;
        let (width, height) = (self.width() as f32, self.height() as f32);
        let fit = FILL * width.min(height) / texture.width().max(texture.height()).max(1) as f32;
        let (shown_width, shown_height) =
            (texture.width() as f32 * fit, texture.height() as f32 * fit);
        Some(graphene::Rect::new(
            (width - shown_width) / 2.0,
            (height - shown_height) / 2.0,
            shown_width,
            shown_height,
        ))
    }

    pub fn set_texture(&self, texture: Option<&gdk::Texture>) {
        if self.imp().texture.borrow().as_ref() != texture {
            self.imp().texture.replace(texture.cloned());
            self.queue_draw();
        }
    }
}
