//! The shell's menus: on a card, of glass while glass is on, and there at
//! once as they open.

use std::{
    cell::{OnceCell, RefCell},
    rc::{Rc, Weak},
};

use adw::prelude::*;
use gtk::gdk;

use crate::{Shell, motion, slide::Slide};
use meridian_glass::{Corners, Glass, Tier};

const STYLE: &str = include_str!("menu.css");
const RADIUS: i32 = 36;

thread_local! {
    /// What the menu closed last hangs from, until the next press a window
    /// following [`click_through`] sees, or the next menu opening.
    static CLOSED: RefCell<Option<glib::WeakRef<gtk::Widget>>> = const { RefCell::new(None) };
}

pub fn load_style() {
    motion::add_timed_style(STYLE);
}

/// Which way a menu comes out of what it points at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opens {
    Upward,
    Downward,
}

/// A popover holding `content`, an applet's card, dressed as the shell's
/// menus are.
pub fn applet_card(
    shell: &Rc<Shell>,
    content: &impl IsA<gtk::Widget>,
    opens: Opens,
) -> gtk::Popover {
    let popover = gtk::Popover::builder().child(content).build();
    if let Some(dressed) = dress(shell, &popover, opens) {
        dressed.add_css_class("applet-card");
    }
    popover
}

/// Makes `popover`, with its child in it, one of the shell's menus: its
/// child on a card. The card is returned, for more style classes.
pub fn dress(shell: &Rc<Shell>, popover: &gtk::Popover, opens: Opens) -> Option<gtk::Widget> {
    follow(popover);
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
    let glass = Rc::downgrade(&shell.glass);
    // A menu of a model makes its items again as the model changes.
    popover.connect_show(move |popover| {
        if let Some(glass) = glass.upgrade() {
            glaze_items(&glass, popover.upcast_ref());
        }
    });
    if opens == Opens::Downward {
        popover.add_css_class("downward");
    }
    Some(card)
}

fn glaze_items(glass: &Rc<Glass>, widget: &gtk::Widget) {
    if widget.css_name() == "modelbutton" {
        glass.make_while(widget, Corners::Pill, |item| {
            let state = item.state_flags();
            state.contains(gtk::StateFlags::PRELIGHT)
                || state.contains(gtk::StateFlags::SELECTED | gtk::StateFlags::FOCUS_VISIBLE)
        });
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        glaze_items(glass, &widget);
        child = widget.next_sibling();
    }
}

/// Runs `then` once `layer`, presented, has its size: a menu popped up in a
/// layer not sized yet shows in its corner first.
pub fn when_laid_out(layer: &gtk::Window, then: impl FnOnce() + 'static) {
    let Some(surface) = layer.surface() else {
        return;
    };
    let then = RefCell::new(Some(then));
    let handler = Rc::new(RefCell::new(None));
    let once = Rc::clone(&handler);
    let id = surface.connect_layout(move |surface, width, _| {
        if width <= 0 {
            return;
        }
        if let Some(id) = once.take() {
            surface.disconnect(id);
        }
        if let Some(then) = then.take() {
            then();
        }
    });
    handler.replace(Some(id));
}

/// Keeps what `popover` hangs from as it closes, for [`click_through`].
pub fn follow(popover: &gtk::Popover) {
    popover.connect_show(|_| CLOSED.set(None));
    popover.connect_closed(|popover| {
        CLOSED.set(popover.parent().map(|parent| parent.downgrade()));
    });
}

/// A press that closes a menu is taken for that alone, and never reaches
/// what it lands on: its release, over `window` the menu hung from, is the
/// first `window` hears since. `through` is told what that release is
/// over, what the menu hung from and the button, for the click to open
/// another menu there.
pub fn click_through(
    window: &gtk::Window,
    through: impl Fn(&gtk::Widget, &gtk::Widget, u32) + 'static,
) {
    let legacy = gtk::EventControllerLegacy::new();
    legacy.set_propagation_phase(gtk::PropagationPhase::Capture);
    legacy.connect_event(move |legacy, event| {
        match event.event_type() {
            gdk::EventType::ButtonPress => CLOSED.set(None),
            gdk::EventType::ButtonRelease => {
                let closed = CLOSED.take().and_then(|closed| closed.upgrade());
                let window = legacy.widget().and_downcast::<gtk::Window>();
                if let (Some(closed), Some(window), Some(button), Some((x, y))) = (
                    closed,
                    window,
                    event.downcast_ref::<gdk::ButtonEvent>(),
                    event.position(),
                ) && closed.root().is_some_and(|root| {
                    root.upcast_ref::<gtk::Widget>() == window.upcast_ref::<gtk::Widget>()
                }) {
                    let (left, top) = window.surface_transform();
                    if let Some(picked) = window.pick(x - left, y - top, gtk::PickFlags::DEFAULT) {
                        through(&picked, &closed, button.button());
                    }
                }
            }
            _ => {}
        }
        glib::Propagation::Proceed
    });
    window.add_controller(legacy);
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

/// A menu of `sections`, those with no items left out.
pub fn sections(sections: &[&[gio::MenuItem]]) -> gio::Menu {
    let menu = gio::Menu::new();
    for items in sections.iter().filter(|items| !items.is_empty()) {
        let section = gio::Menu::new();
        for item in *items {
            section.append_item(item);
        }
        menu.append_section(None, &section);
    }
    menu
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
