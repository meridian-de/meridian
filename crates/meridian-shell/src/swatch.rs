//! A patch of one color, ringed faintly so that it shows on a card of
//! much the same color.

use gtk::{gdk, graphene, gsk, prelude::*};

use crate::painted::Painted;

/// Paints `color()` with corners of `radius`, a circle or a pill when it
/// is half the short side or more.
pub fn new(radius: f32, color: impl Fn() -> gdk::RGBA + 'static) -> Painted {
    Painted::new(move |_, snapshot, width, height| {
        let bounds = graphene::Rect::new(0.0, 0.0, width, height);
        let shape = gsk::RoundedRect::from_rect(bounds, radius.min(width.min(height) / 2.0));
        snapshot.push_rounded_clip(&shape);
        snapshot.append_color(&color(), &bounds);
        snapshot.pop();
        let ring = gdk::RGBA::new(1.0, 1.0, 1.0, 0.18);
        snapshot.append_border(&shape, &[1.0; 4], &[ring; 4]);
    })
}
