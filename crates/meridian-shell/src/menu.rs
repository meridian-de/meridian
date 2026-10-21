//! The look of the menus and tooltips the banners still show: on a card,
//! of glass while glass is on.

use std::{
    cell::OnceCell,
    rc::{Rc, Weak},
};

use crate::motion;
use adw::prelude::*;
use meridian_glass::{Corners, Glass, Tier};

const STYLE: &str = include_str!("menu.css");

pub fn load_style() {
    motion::add_timed_style(STYLE);
}

/// Shows the tooltips of `widget` and of those in it on glass, as the
/// menus are, those they are given later too.
pub fn glass_tooltips(glass: &Rc<Glass>, widget: &gtk::Widget) {
    let weak = Rc::downgrade(glass);
    let label = OnceCell::new();
    // Ahead of the default handler, which would show the text itself.
    widget.connect_query_tooltip(move |widget, _, _, _, tooltip| {
        let Some(text) = widget.tooltip_text() else {
            return false;
        };
        let label = label.get_or_init(|| tooltip_label(&weak));
        label.set_text(&text);
        tooltip.set_custom(Some(label));
        true
    });
    let mut child = widget.first_child();
    while let Some(widget) = child {
        glass_tooltips(glass, &widget);
        child = widget.next_sibling();
    }
}

fn tooltip_label(glass: &Weak<Glass>) -> gtk::Label {
    let label = gtk::Label::new(None);
    let glass = glass.clone();
    label.connect_map(move |label| {
        if let (Some(glass), Some(tooltip)) = (glass.upgrade(), label.native()) {
            tooltip.add_css_class("shell-tooltip");
            glass.make(&tooltip, Corners::Pill, Tier::Menu);
        }
    });
    label
}
