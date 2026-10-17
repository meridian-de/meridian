//! Hover, from the pointer alone. GTK takes the first finger on the
//! touchscreen for a pointer entering what it touches, and never leaving
//! once it lifts, so what the shell shows on hover would stay. A finger's
//! entering is told apart by the seat's pointer, which is not over the
//! surface then.

use gtk::prelude::*;

/// Whether the seat's pointer is over the surface of `widget`.
pub fn pointer_over(widget: &impl IsA<gtk::Widget>) -> bool {
    let Some(surface) = widget.native().and_then(|native| native.surface()) else {
        return false;
    };
    let Some(pointer) = widget
        .display()
        .default_seat()
        .and_then(|seat| seat.pointer())
    else {
        return false;
    };
    surface.device_position(&pointer).is_some()
}
