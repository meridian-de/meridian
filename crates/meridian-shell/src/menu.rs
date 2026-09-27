//! The shell's menus and cards that come out of it: of glass while glass
//! is on, sliding a little out of what they come from as they fade in.

use std::rc::Rc;

use adw::prelude::*;

use crate::{Shell, glass::Corners, motion, slide::Slide};

const STYLE: &str = include_str!("menu.css");
const SHIFT: f64 = 8.0;
const SHOW_MSEC: u32 = 200;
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
    shell.glass.make(&card, Corners::Radius(RADIUS), 4);
    let shift = match opens {
        Opens::Upward => SHIFT,
        Opens::Downward => {
            popover.add_css_class("downward");
            -SHIFT
        }
    };
    let target = adw::CallbackAnimationTarget::new(glib::clone!(
        #[weak]
        card,
        #[weak]
        popover,
        move |shown| {
            let offset = shift * (1.0 - shown);
            match card.downcast_ref::<Slide>() {
                Some(slide) => slide.set_offset(0.0, offset),
                None => popover.set_offset(0, offset.round() as i32),
            }
            card.set_opacity(shown);
        }
    ));
    let show = adw::TimedAnimation::new(&card, 0.0, 1.0, motion::at_speed(SHOW_MSEC), target);
    show.set_easing(adw::Easing::EaseOutCubic);
    popover.connect_map(move |_| show.play());
    Some(card)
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
