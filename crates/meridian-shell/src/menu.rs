//! The shell's menus and cards that come out of it: of glass while glass
//! is on, sliding a little out of what they come from as they fade in, the
//! card first and then what is on it.

use std::{
    cell::OnceCell,
    rc::{Rc, Weak},
};

use adw::prelude::*;

use crate::{Shell, motion, slide::Slide};
use meridian_glass::{Corners, Tier};

const STYLE: &str = include_str!("menu.css");
const SHIFT: f64 = 8.0;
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
    // then the card, and the whole menu slides.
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
    let shift = match opens {
        Opens::Upward => SHIFT,
        Opens::Downward => {
            popover.add_css_class("downward");
            -SHIFT
        }
    };
    // What is on the card: the child it slides, or the menu's pages.
    let content = card
        .downcast_ref::<gtk::ScrolledWindow>()
        .and_then(gtk::ScrolledWindow::child)
        .or_else(|| card.first_child())
        .unwrap_or_else(|| card.clone());
    let moved = glib::clone!(
        #[weak]
        card,
        #[weak]
        popover,
        move |shown: f64| {
            let offset = shift * (1.0 - shown);
            match card.downcast_ref::<Slide>() {
                Some(slide) => slide.set_offset(0.0, offset),
                None => popover.set_offset(0, offset.round() as i32),
            }
        }
    );
    // The popover as a whole comes in first, its shadow with the card.
    let unfold = Rc::new(motion::Unfold::moving(popover, &content, moved));
    let showing = Rc::clone(&unfold);
    popover.connect_map(move |_| {
        showing.set(false);
        showing.to(true, motion::UNFOLD_MSEC, || ());
    });
    popover.connect_unmap(move |_| unfold.stop());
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
