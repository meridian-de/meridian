//! The shell's symbols that change while they show: one put in another's
//! place fades in as the other fades out, and one whose thing is on its way
//! pulses until it is there.

use gtk::prelude::*;

use crate::motion;

const REPLACE_MSEC: u32 = 210;

pub fn load_style() {
    motion::add_timed_style(include_str!("symbol.css"));
}

/// A symbol, showing `name` if any: two pictures, one of them shown.
pub fn new(name: Option<&str>) -> gtk::Stack {
    let symbol = gtk::Stack::builder()
        .transition_type(gtk::StackTransitionType::Crossfade)
        .build();
    let shown = gtk::Image::new();
    shown.set_icon_name(name);
    symbol.add_child(&shown);
    symbol.add_child(&gtk::Image::new());
    symbol
}

/// Shows `name` on `symbol`, fading it in over what it showed.
pub fn replace(symbol: &gtk::Stack, name: &str) {
    let shown = symbol.visible_child();
    let named = shown
        .as_ref()
        .and_then(|shown| shown.downcast_ref::<gtk::Image>())
        .and_then(gtk::Image::icon_name);
    if named.as_deref() == Some(name) {
        return;
    }
    let next = symbol
        .first_child()
        .filter(|first| Some(first) != shown.as_ref())
        .or_else(|| symbol.last_child())
        .and_downcast::<gtk::Image>();
    let Some(next) = next else {
        return;
    };
    next.set_icon_name(Some(name));
    symbol.set_transition_duration(motion::at_speed(REPLACE_MSEC));
    symbol.set_visible_child(&next);
}

/// As `replace`, for the symbol `button` shows.
pub fn replace_on(button: &gtk::Button, name: &str) {
    let symbol = button
        .child()
        .and_downcast::<gtk::Stack>()
        .unwrap_or_else(|| {
            let symbol = new(button.icon_name().as_deref());
            button.set_child(Some(&symbol));
            // What a button with a symbol alone has, and loses with a
            // child given to it.
            button.add_css_class("image-button");
            symbol
        });
    replace(&symbol, name);
}

/// Has `symbol` pulse while what it stands for is `waiting`.
pub fn pulse(symbol: &impl IsA<gtk::Widget>, waiting: bool) {
    if waiting {
        symbol.add_css_class("symbol-waiting");
    } else {
        symbol.remove_css_class("symbol-waiting");
    }
}
