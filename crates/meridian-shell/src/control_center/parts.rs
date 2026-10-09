//! The pieces the Control Center is built of: pages that slide in over the
//! card, tiles with a round toggle and an opener for their page, the rows
//! of choices on a page, and the smaller buttons and cards.

use std::{cell::Cell, rc::Rc};

use adw::prelude::*;
use meridian_glass::{Corners, Glass};
use meridian_i18n::gettext;

use super::layout::Size;
use crate::symbol;

/// A turn of the wheel takes a slider this far, and so does a key the
/// brightness.
pub const STEP: f64 = 0.05;
/// The most a page's list grows to before it scrolls.
const LIST_HEIGHT: i32 = 420;

/// A page in place of the card: a way back, its title and, for a tile's
/// page, a switch that does what the tile's round icon does, over a list
/// of choices.
#[derive(Clone)]
pub struct Page {
    pub widget: gtk::Box,
    pub back: gtk::Button,
    pub title: gtk::Label,
    pub switch: Option<gtk::Switch>,
    list: gtk::Box,
}

impl Page {
    pub fn new(title: &str, switched: bool) -> Self {
        let back = circle_button("go-previous-symbolic", &gettext("Back"));
        let title = gtk::Label::builder()
            .label(title)
            .css_classes(["page-title"])
            .xalign(0.0)
            .hexpand(true)
            .build();
        shorten(&title);
        let heading = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        heading.append(&back);
        heading.append(&title);
        let switch = switched.then(|| gtk::Switch::builder().valign(gtk::Align::Center).build());
        if let Some(switch) = &switch {
            heading.append(switch);
        }
        let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let scrolled = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(LIST_HEIGHT)
            .child(&list)
            .build();
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 8);
        widget.append(&heading);
        widget.append(&scrolled);
        Self {
            widget,
            back,
            title,
            switch,
            list,
        }
    }

    /// A choice in the list, checked or not.
    pub fn add_choice(&self, icon: Option<&str>, label: &str, checked: bool) -> gtk::Button {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        if let Some(icon) = icon {
            row.append(&gtk::Image::from_icon_name(icon));
        }
        let text = gtk::Label::builder()
            .label(label)
            .xalign(0.0)
            .hexpand(true)
            .build();
        shorten(&text);
        row.append(&text);
        let check = gtk::Image::builder()
            .icon_name("object-select-symbolic")
            .visible(checked)
            .build();
        row.append(&check);
        let button = gtk::Button::builder()
            .child(&row)
            .css_classes(["choice"])
            .build();
        self.list.append(&button);
        Glass::shared().make_while(&button, Corners::Pill, meridian_glass::lit);
        button
    }

    /// A heading over the choices after it; a switch or the like can go
    /// at its end.
    pub fn add_heading(&self, title: &str) -> gtk::Box {
        let label = gtk::Label::builder()
            .label(title)
            .xalign(0.0)
            .hexpand(true)
            .build();
        let heading = gtk::Box::builder().css_classes(["choice-heading"]).build();
        heading.append(&label);
        self.list.append(&heading);
        heading
    }

    pub fn clear_choices(&self) {
        while let Some(child) = self.list.first_child() {
            self.list.remove(&child);
        }
    }
}

/// A tile in the column on the left. Its round icon turns it on and off;
/// the rest opens its page. A hidden tile leaves no gap.
#[derive(Clone)]
pub struct Tile {
    pub widget: gtk::Box,
    pub toggle: gtk::ToggleButton,
    pub icon: symbol::Symbol,
    pub title: gtk::Label,
    pub subtitle: gtk::Label,
    pub opener: gtk::Button,
    pub page: Page,
    shown: Rc<Cell<bool>>,
}

impl Tile {
    pub fn new(icon: &str, title: &str) -> Self {
        let icon = symbol::new(Some(icon));
        let toggle = gtk::ToggleButton::builder()
            .child(&icon)
            .css_classes(["tile-icon", "sinks"])
            .valign(gtk::Align::Center)
            .build();
        let (labels, title_label, subtitle) = titled(title);
        let opener = gtk::Button::builder()
            .child(&labels)
            .css_classes(["opener"])
            .hexpand(true)
            .build();
        let widget = gtk::Box::builder()
            .css_classes(["tile"])
            .visible(false)
            .build();
        widget.append(&toggle);
        widget.append(&opener);
        let page = Page::new(title, true);
        // The page's switch does what the round icon does.
        if let Some(switch) = &page.switch {
            let icon = toggle.clone();
            switch.connect_active_notify(move |switch| {
                if icon.is_active() != switch.is_active() {
                    icon.set_active(switch.is_active());
                }
            });
        }
        let lit = widget.clone();
        toggle.connect_toggled(move |toggle| set_class(&lit, "on", toggle.is_active()));
        Self {
            widget,
            toggle,
            icon,
            title: title_label,
            subtitle,
            opener,
            page,
            shown: Rc::default(),
        }
    }

    /// Runs `switched` when the user switches it, with its new state.
    pub fn connect_switched(&self, switched: impl Fn(bool) + 'static) {
        let shown = Rc::clone(&self.shown);
        self.toggle.connect_toggled(move |toggle| {
            if toggle.is_active() != shown.get() {
                switched(toggle.is_active());
            }
        });
    }

    /// Small, the round icon alone; else its title beside it, and the way
    /// to its page.
    pub fn set_size(&self, size: Size) {
        let small = size == Size::Small;
        self.opener.set_visible(!small);
        set_class(&self.widget, "small", small);
    }

    /// Shows it on or off, which is not the user switching it.
    pub fn set_active(&self, active: bool) {
        self.shown.set(active);
        self.toggle.set_active(active);
        set_class(&self.widget, "on", active);
        if let Some(switch) = &self.page.switch
            && switch.is_active() != active
        {
            switch.set_active(active);
        }
    }
}

/// Fills `button` as a tile that is one button: `symbol`, and its title and
/// subtitle beside it unless it is small. Gives what sizes it, and the
/// subtitle.
pub fn plain_tile(
    button: &impl IsA<gtk::Button>,
    symbol: &symbol::Symbol,
    title: &str,
) -> (impl Fn(Size) + 'static, gtk::Label) {
    let button = button.as_ref();
    symbol.set_valign(gtk::Align::Center);
    let (labels, _, subtitle) = titled(title);
    let inside = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    inside.append(symbol);
    inside.append(&labels);
    button.set_child(Some(&inside));
    button.set_tooltip_text(Some(title));
    button.add_css_class("sinks");
    if let Some(toggle) = button.downcast_ref::<gtk::ToggleButton>() {
        toggle.connect_toggled(|toggle| set_class(toggle, "on", toggle.is_active()));
    }
    let (button, icon) = (button.clone(), symbol.clone());
    let sized = move |size: Size| {
        let small = size == Size::Small;
        labels.set_visible(!small);
        set_class(&button, "small-tile", small);
        set_class(&button, "wide-tile", !small);
        button.set_hexpand(!small);
        // Small, the whole tile lights up rather than a round icon in it,
        // which stays where it was for the tile to shrink around it.
        set_class(&icon, "tile-icon", !small);
        set_class(&icon, "small-icon", small);
        if small {
            Glass::shared().unmake(&icon);
        }
    };
    (sized, subtitle)
}

/// Runs `held` on a long press or a right-click on `widget`, which then does
/// nothing else.
pub fn connect_held(widget: &impl IsA<gtk::Widget>, held: impl Fn() + 'static) {
    let held = Rc::new(held);
    let long = gtk::GestureLongPress::new();
    let on_long = Rc::clone(&held);
    long.connect_pressed(move |gesture, _, _| {
        gesture.set_state(gtk::EventSequenceState::Claimed);
        on_long();
    });
    widget.add_controller(long);
    let right = gtk::GestureClick::builder()
        .button(gtk::gdk::BUTTON_SECONDARY)
        .build();
    right.connect_pressed(move |gesture, _, _, _| {
        gesture.set_state(gtk::EventSequenceState::Claimed);
        held();
    });
    widget.add_controller(right);
}

/// A label asks for no more than a character, so a long name is cut short
/// instead of widening the card.
pub fn shorten(label: &gtk::Label) {
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    label.set_max_width_chars(1);
}

pub fn circle_button(icon: &str, tooltip: &str) -> gtk::Button {
    gtk::Button::builder()
        .icon_name(icon)
        .css_classes(["circle", "sinks"])
        .tooltip_text(tooltip)
        .valign(gtk::Align::Center)
        .build()
}

pub fn slider_button(icon: &str, tooltip: &str) -> gtk::Button {
    gtk::Button::builder()
        .icon_name(icon)
        .css_classes(["slider-button"])
        .tooltip_text(tooltip)
        .valign(gtk::Align::Center)
        .build()
}

/// A title and a subtitle under it, which takes no room while it is empty.
pub fn titled(text: &str) -> (gtk::Box, gtk::Label, gtk::Label) {
    let labels = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .valign(gtk::Align::Center)
        .hexpand(true)
        .build();
    let title = gtk::Label::builder()
        .label(text)
        .css_classes(["title"])
        .xalign(0.0)
        .build();
    let subtitle = gtk::Label::builder()
        .css_classes(["subtitle"])
        .xalign(0.0)
        .visible(false)
        .build();
    for label in [&title, &subtitle] {
        shorten(label);
        labels.append(label);
    }
    subtitle.connect_label_notify(|label| label.set_visible(!label.label().is_empty()));
    (labels, title, subtitle)
}

/// A heading over a row, for a slider and its buttons; the row comes back
/// to be filled.
pub fn slider_card(title: &str) -> (gtk::Box, gtk::Box) {
    let card = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(2)
        .css_classes(["slider-card"])
        .visible(false)
        .build();
    card.append(
        &gtk::Label::builder()
            .label(title)
            .css_classes(["title"])
            .xalign(0.0)
            .build(),
    );
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    card.append(&row);
    (card, row)
}

/// A slider from 0 to 1, which a turn of the wheel moves a step rather
/// than however far the slider would take it.
pub fn slider(tooltip: &str) -> gtk::Scale {
    let scale = gtk::Scale::builder()
        .orientation(gtk::Orientation::Horizontal)
        .adjustment(&gtk::Adjustment::new(0.0, 0.0, 1.0, STEP, STEP, 0.0))
        .draw_value(false)
        .hexpand(true)
        .tooltip_text(tooltip)
        .build();
    let scroll = gtk::EventControllerScroll::new(
        gtk::EventControllerScrollFlags::VERTICAL | gtk::EventControllerScrollFlags::DISCRETE,
    );
    scroll.set_propagation_phase(gtk::PropagationPhase::Capture);
    scroll.connect_scroll(|scroll, _, dy| {
        if let Some(range) = scroll.widget().and_downcast::<gtk::Range>() {
            range.set_value(range.value() - dy * STEP);
        }
        glib::Propagation::Stop
    });
    scale.add_controller(scroll);
    scale
}

/// `bar`, a slider or a level bar, in an overlay that shows in red what
/// it fills past 1: louder than normal.
pub fn with_louder_part(bar: &impl IsA<gtk::Widget>) -> gtk::Overlay {
    let bar = bar.upcast_ref::<gtk::Widget>().clone();
    let overlay = gtk::Overlay::builder().child(&bar).build();
    let part = gtk::Box::builder()
        .css_classes(["louder-part"])
        .can_target(false)
        .visible(false)
        .build();
    overlay.add_overlay(&part);
    let filled = {
        let bar = bar.clone();
        move || {
            if let Some(range) = bar.downcast_ref::<gtk::Range>() {
                let adjustment = range.adjustment();
                (adjustment.value(), adjustment.upper())
            } else if let Some(level) = bar.downcast_ref::<gtk::LevelBar>() {
                (level.value(), level.max_value())
            } else {
                (0.0, 1.0)
            }
        }
    };
    let filled = Rc::new(filled);
    let at = Rc::clone(&filled);
    overlay.connect_get_child_position(move |overlay, _| {
        let trough = std::iter::successors(bar.first_child(), gtk::Widget::next_sibling)
            .find(|child| child.css_name() == "trough")?;
        let bounds = trough.compute_bounds(overlay)?;
        let (value, top) = at();
        let from = bounds.x() + bounds.width() * (1.0 / top) as f32;
        // Up to a slider's knob, which it would cover past its edge, else
        // as far as the bar is filled.
        let to = std::iter::successors(trough.first_child(), gtk::Widget::next_sibling)
            .find(|child| child.css_name() == "slider")
            .and_then(|knob| knob.compute_bounds(overlay))
            .map_or_else(
                || bounds.x() + bounds.width() * (value / top) as f32,
                |knob| knob.x(),
            );
        Some(gtk::gdk::Rectangle::new(
            from.round() as i32,
            bounds.y().round() as i32,
            (to - from).round().max(0.0) as i32,
            bounds.height().round() as i32,
        ))
    });
    let follow = {
        let (overlay, part) = (overlay.clone(), part.clone());
        move || {
            part.set_visible(filled().0 > 1.0);
            overlay.queue_allocate();
        }
    };
    let follow = Rc::new(follow);
    if let Some(range) = overlay.child().and_downcast::<gtk::Range>() {
        let changed = Rc::clone(&follow);
        range.connect_value_changed(move |_| changed());
        range.adjustment().connect_upper_notify(move |_| follow());
    } else if let Some(level) = overlay.child().and_downcast::<gtk::LevelBar>() {
        let changed = Rc::clone(&follow);
        level.connect_value_notify(move |_| changed());
        level.connect_max_value_notify(move |_| follow());
    }
    overlay
}

pub fn set_class(widget: &impl IsA<gtk::Widget>, name: &str, set: bool) {
    if set {
        widget.add_css_class(name);
    } else {
        widget.remove_css_class(name);
    }
}
