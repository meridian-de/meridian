//! The shell's menus: on a card, of glass while glass is on, and there at
//! once as they open.

use std::{
    cell::OnceCell,
    rc::{Rc, Weak},
};

use adw::prelude::*;

use crate::{Shell, motion, slide::Slide};
use meridian_glass::{Corners, Tier};

const STYLE: &str = include_str!("menu.css");
const RADIUS: i32 = 36;

pub fn load_style() {
    motion::add_timed_style(STYLE);
}

/// Which way a menu comes out of what it points at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opens {
    Upward,
    Downward,
}

/// Makes `popover`, with its child in it, one of the shell's menus: its
/// child on a card. The card is returned, for more style classes.
pub fn dress(shell: &Rc<Shell>, popover: &gtk::Popover, opens: Opens) -> Option<gtk::Widget> {
    popover.add_css_class("card-menu");
    popover.set_has_arrow(false);
    let child = popover.child()?;
    // A menu of a model finds its pages through its own child, which is
    // then the card.
    let card = if popover.is::<gtk::PopoverMenu>() {
        child
    } else {
        popover.set_child(None::<&gtk::Widget>);
        let card = Slide::new(&child);
        popover.set_child(Some(&card));
        card.upcast()
    };
    card.add_css_class("shell-menu-card");
    card.set_overflow(gtk::Overflow::Hidden);
    shell.glass.make(&card, Corners::Radius(RADIUS), Tier::Menu);
    if opens == Opens::Downward {
        popover.add_css_class("downward");
    }
    Some(card)
}

/// Shows the tooltips of `widget` and of those in it on glass, as the
/// menus are. Buttons count as having one, since theirs can come later.
pub fn glass_tooltips(shell: &Rc<Shell>, widget: &gtk::Widget) {
    if widget.has_tooltip() || widget.is::<gtk::Button>() {
        let shell = Rc::downgrade(shell);
        let label = OnceCell::new();
        // Ahead of the default handler, which would show the text itself.
        widget.connect_query_tooltip(move |widget, _, _, _, tooltip| {
            let Some(text) = widget.tooltip_text() else {
                return false;
            };
            let label = label.get_or_init(|| tooltip_label(&shell));
            label.set_text(&text);
            tooltip.set_custom(Some(label));
            true
        });
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        glass_tooltips(shell, &widget);
        child = widget.next_sibling();
    }
}

fn tooltip_label(shell: &Weak<Shell>) -> gtk::Label {
    let label = gtk::Label::new(None);
    let shell = shell.clone();
    label.connect_map(move |label| {
        if let (Some(shell), Some(tooltip)) = (shell.upgrade(), label.native()) {
            tooltip.add_css_class("shell-tooltip");
            shell.glass.make(&tooltip, Corners::Pill, Tier::Menu);
        }
    });
    label
}

/// Keeps the labels in `widget` to `chars`, ending in an ellipsis.
pub fn cut_short(widget: &gtk::Widget, chars: i32) {
    if let Some(label) = widget.downcast_ref::<gtk::Label>() {
        label.set_max_width_chars(chars);
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        cut_short(&widget, chars);
        child = widget.next_sibling();
    }
}
