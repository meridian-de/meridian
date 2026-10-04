//! What the clipboard history, the emoji picker and the color picked share:
//! a layer over all of a display, taking every key, with a card on it that
//! opens with a corner at the pointer and closes on a press anywhere else.

use adw::prelude::*;
use gtk::gdk;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use meridian_glass::{Corners, Glass};

use crate::motion;

const STYLE: &str = include_str!("picker.css");
const EDGE: i32 = 12;
const ROW_RADIUS: i32 = 14;

pub fn load_style() {
    motion::add_timed_style(STYLE);
}

/// Sets the row of the card's list that `child` was put in into the card's
/// glass while it is the one chosen.
pub fn glaze_row(child: &impl IsA<gtk::Widget>) {
    if let Some(row) = child.as_ref().parent() {
        Glass::shared().make_while(&row, Corners::Radius(ROW_RADIUS), |row| {
            row.state_flags()
                .intersects(gtk::StateFlags::SELECTED | gtk::StateFlags::FOCUSED)
        });
    }
}

/// A layer over all of a display, named `namespace`, which also styles it,
/// taking every key.
pub fn layer(application: &adw::Application, title: &str, namespace: &str) -> gtk::Window {
    let window = gtk::Window::builder()
        .application(application)
        .title(title)
        .css_classes(["picker", namespace])
        .build();
    window.init_layer_shell();
    window.set_namespace(Some(namespace));
    window.set_layer(Layer::Overlay);
    for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
        window.set_anchor(edge, true);
    }
    window.set_exclusive_zone(-1);
    window.set_keyboard_mode(KeyboardMode::Exclusive);
    window
}

/// Has a press on `window` anywhere but on `card` run `close`.
pub fn close_outside(
    window: &gtk::Window,
    card: &impl IsA<gtk::Widget>,
    close: impl Fn() + 'static,
) {
    let outside = gtk::GestureClick::builder().button(0).build();
    let card = card.as_ref().downgrade();
    outside.connect_pressed(move |outside, _, x, y| {
        let (Some(card), Some(window)) = (card.upgrade(), outside.widget()) else {
            return;
        };
        let inside = card.compute_bounds(&window).is_some_and(|bounds| {
            bounds.contains_point(&gtk::graphene::Point::new(x as f32, y as f32))
        });
        if !inside {
            close();
        }
    });
    window.add_controller(outside);
}

/// The display `connector` names.
pub fn monitor_named(connector: Option<&str>) -> Option<gdk::Monitor> {
    gdk::Display::default().and_then(|display| {
        display
            .monitors()
            .iter::<gdk::Monitor>()
            .flatten()
            .find(|monitor| monitor.connector().as_deref() == connector)
    })
}

/// Puts a corner of `card` at the pointer, `at` on
/// `monitor`: its top left, or on a side where it would not all be on the
/// display, the corner on the other, for it to open away from the edge.
/// Held by that corner, it keeps it at the pointer as it grows. In the
/// middle when the pointer is not known.
pub fn put_corner_at(
    card: &impl IsA<gtk::Widget>,
    monitor: Option<&gdk::Monitor>,
    at: Option<(i32, i32)>,
) {
    let card = card.as_ref();
    // Measured without where it was put last.
    card.set_margin_start(0);
    card.set_margin_end(0);
    card.set_margin_top(0);
    card.set_margin_bottom(0);
    let (Some(monitor), Some((x, y))) = (monitor, at) else {
        card.set_halign(gtk::Align::Center);
        card.set_valign(gtk::Align::Center);
        return;
    };
    let area = monitor.geometry();
    let width = card.measure(gtk::Orientation::Horizontal, -1).1;
    let height = card.measure(gtk::Orientation::Vertical, width).1;
    let leftward = x + width > area.width() - EDGE && x - width >= EDGE;
    let upward = y + height > area.height() - EDGE && y - height >= EDGE;
    // Where neither corner fits, as on a display too small for it, as
    // near as it is all on the display.
    let (start, end) = if leftward {
        (0, area.width() - x)
    } else {
        (x.min(area.width() - width - EDGE).max(EDGE), 0)
    };
    let (top, bottom) = if upward {
        (0, area.height() - y)
    } else {
        (y.min(area.height() - height - EDGE).max(EDGE), 0)
    };
    let align = |end| {
        if end {
            gtk::Align::End
        } else {
            gtk::Align::Start
        }
    };
    card.set_halign(align(leftward));
    card.set_valign(align(upward));
    card.set_margin_start(start);
    card.set_margin_end(end);
    card.set_margin_top(top);
    card.set_margin_bottom(bottom);
}
