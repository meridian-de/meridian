//! The keys, on a plate along the bottom of the display that Meridian slides
//! up and down: pages of them, which the keys along the bottom turn to, each
//! typing what it says through the seat. A long press on a letter offers its
//! accented ones; Backspace held goes on deleting; shift tapped twice stays
//! on.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
    time::{Duration, Instant},
};

use adw::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use meridian_glass::{Corners, Tier};
use meridian_typing::{Key as Pressed, Modifiers, Named};

use crate::{
    layout::{self, Action, Control, Key, Modifier, Page},
    seat::{Purpose, Seat},
};

const NAMESPACE: &str = "keyboard";
const DOUBLE_TAP: Duration = Duration::from_millis(400);
/// Backspace held deletes again after this, then every `REPEAT`.
const REPEAT_DELAY: Duration = Duration::from_millis(400);
const REPEAT: Duration = Duration::from_millis(60);
const RADIUS: i32 = 16;
const ROWS: i32 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shift {
    Off,
    Once,
    Locked,
}

pub struct Keys {
    seat: Rc<Seat>,
    layouts: RefCell<Option<Rc<meridian_face::Keyboard>>>,
    window: gtk::Window,
    grid: gtk::Grid,
    page: Cell<Page>,
    shift: Cell<Shift>,
    shift_tapped: Cell<Option<Instant>>,
    modifiers: RefCell<HashSet<Modifier>>,
    repeating: RefCell<Option<glib::SourceId>>,
    active: Cell<bool>,
    shown: RefCell<Option<Shown>>,
}

type Shown = (Vec<Vec<Key>>, Shift, Vec<Modifier>, String);

impl Keys {
    pub fn new(application: &adw::Application, seat: Rc<Seat>) -> Rc<Self> {
        let window = gtk::Window::builder()
            .application(application)
            .title("Keyboard")
            .css_classes(["keyboard"])
            .build();
        window.init_layer_shell();
        window.set_namespace(Some(NAMESPACE));
        window.set_layer(Layer::Overlay);
        for edge in [Edge::Left, Edge::Right, Edge::Bottom] {
            window.set_anchor(edge, true);
        }
        window.set_exclusive_zone(0);
        window.set_keyboard_mode(KeyboardMode::None);
        let grid = gtk::Grid::builder()
            .column_homogeneous(true)
            .row_homogeneous(true)
            .hexpand(true)
            .build();
        let plate = gtk::Box::builder().css_classes(["keyboard-plate"]).build();
        plate.append(&grid);
        window.set_child(Some(&plate));
        meridian_glass::Glass::shared().make(
            &plate,
            Corners::Each([RADIUS, RADIUS, 0, 0]),
            Tier::Bar,
        );
        let keys = Rc::new(Self {
            seat,
            layouts: RefCell::default(),
            window,
            grid,
            page: Cell::new(Page::Letters),
            shift: Cell::new(Shift::Off),
            shift_tapped: Cell::new(None),
            modifiers: RefCell::default(),
            repeating: RefCell::default(),
            active: Cell::new(false),
            shown: RefCell::default(),
        });
        let weak = Rc::downgrade(&keys);
        let layouts = meridian_face::Keyboard::follow(move || {
            if let Some(keys) = weak.upgrade() {
                keys.show_page();
            }
        });
        keys.layouts.replace(Some(layouts));
        let weak = Rc::downgrade(&keys);
        keys.seat.connect_changed(move || {
            if let Some(keys) = weak.upgrade() {
                keys.follow_field();
            }
        });
        keys.fit_to_display();
        keys.show_page();
        keys.window.present();
        keys
    }

    fn fit_to_display(self: &Rc<Self>) {
        let Some(monitor) = gdk_monitor() else {
            return;
        };
        let fit = {
            let grid = self.grid.clone();
            move |monitor: &gtk::gdk::Monitor| {
                let height = monitor.geometry().height();
                let row = (f64::from(height) * 0.07).clamp(44.0, 72.0) as i32;
                grid.set_height_request(row * ROWS);
            }
        };
        fit(&monitor);
        monitor.connect_geometry_notify(fit);
    }

    fn follow_field(self: &Rc<Self>) {
        let field = self.seat.field();
        if field.active && !self.active.get() {
            self.page.set(match field.purpose {
                Purpose::Digits => Page::Numbers,
                Purpose::Text => Page::Letters,
            });
        }
        self.active.set(field.active);
        if self.shift.get() != Shift::Locked {
            let before = field.before.trim_end_matches(' ');
            let starts = before.is_empty()
                || before.ends_with(['.', '!', '?', '\n']) && field.before.ends_with(' ');
            let capital = field.active && field.capitalized && starts;
            self.shift
                .set(if capital { Shift::Once } else { Shift::Off });
        }
        self.show_page();
    }

    fn group(&self) -> (u32, usize, String) {
        let layouts = self.layouts.borrow();
        let Some(layouts) = layouts.as_ref().map(|keyboard| keyboard.layouts()) else {
            return (0, 1, String::new());
        };
        let active = layouts.active.max(1);
        let short = layouts.short.get(active - 1).cloned().unwrap_or_default();
        ((active - 1) as u32, layouts.names.len().max(1), short)
    }

    fn show_page(self: &Rc<Self>) {
        let (group, layouts, short) = self.group();
        let letters = self.seat.letters(group);
        let rows = layout::page(self.page.get(), &letters, layouts);
        let mut held: Vec<Modifier> = self.modifiers.borrow().iter().copied().collect();
        held.sort_by_key(|modifier| modifier.label());
        let shown = (rows.clone(), self.shift.get(), held, short.clone());
        if self.shown.borrow().as_ref() == Some(&shown) {
            return;
        }
        self.shown.replace(Some(shown));
        self.stop_repeating();
        while let Some(child) = self.grid.first_child() {
            self.grid.remove(&child);
        }
        let widest = rows.iter().map(|row| layout::width(row)).max().unwrap_or(0);
        for (y, row) in (0..).zip(&rows) {
            let mut x = (widest - layout::width(row)) / 2;
            for key in row {
                let button = self.button(key, &short);
                self.grid
                    .attach(&button, x.cast_signed(), y, key.width.cast_signed(), 1);
                x += key.width;
            }
        }
    }

    fn button(self: &Rc<Self>, key: &Key, layout_name: &str) -> gtk::Button {
        let button = gtk::Button::builder()
            .css_classes(["key"])
            .focusable(false)
            .can_focus(false)
            .build();
        let shifted = self.shift.get() != Shift::Off;
        let label = |text: &str| button.set_label(text);
        let icon = |name: &str| button.set_icon_name(name);
        match &key.action {
            Action::Text {
                plain,
                shifted: upper,
            } => {
                label(if shifted { upper } else { plain });
            }
            Action::Shift => {
                label(if self.shift.get() == Shift::Locked {
                    "⇪"
                } else {
                    "⇧"
                });
                if shifted {
                    button.add_css_class("on");
                }
            }
            Action::Backspace => icon("edit-clear-symbolic"),
            Action::Enter => label("⏎"),
            Action::Space => label(layout_name),
            Action::Page(Page::Letters) => label("ABC"),
            Action::Page(Page::Numbers) => label("?123"),
            Action::Page(Page::Symbols) => label("=\\<"),
            Action::Page(Page::Controls) => label("Ctrl"),
            Action::NextLayout => icon("preferences-desktop-locale-symbolic"),
            Action::Emoji => label("☺"),
            Action::Clipboard => icon("edit-paste-symbolic"),
            Action::Hide => icon("go-down-symbolic"),
            Action::Control(control) => label(control.label()),
            Action::Modifier(modifier) => {
                label(modifier.label());
                if self.modifiers.borrow().contains(modifier) {
                    button.add_css_class("on");
                }
            }
        }
        if !matches!(key.action, Action::Text { .. }) {
            button.add_css_class("function");
        }
        if key.action == Action::Backspace {
            self.repeats(&button);
        } else {
            let (weak, action) = (Rc::downgrade(self), key.action.clone());
            button.connect_clicked(move |_| {
                if let Some(keys) = weak.upgrade() {
                    keys.act(&action);
                }
            });
        }
        if !key.accents().is_empty() {
            self.offers_accents(&button, key.accents());
        }
        button
    }

    fn repeats(self: &Rc<Self>, button: &gtk::Button) {
        let press = gtk::GestureClick::new();
        press.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        press.connect_pressed(move |_, _, _, _| {
            let Some(keys) = weak.upgrade() else {
                return;
            };
            keys.act(&Action::Backspace);
            let weak = Rc::downgrade(&keys);
            let wait = glib::timeout_add_local_once(REPEAT_DELAY, move || {
                let Some(keys) = weak.upgrade() else {
                    return;
                };
                let weak = Rc::downgrade(&keys);
                let again = glib::timeout_add_local(REPEAT, move || {
                    let Some(keys) = weak.upgrade() else {
                        return glib::ControlFlow::Break;
                    };
                    keys.backspace();
                    glib::ControlFlow::Continue
                });
                keys.repeating.replace(Some(again));
            });
            keys.stop_repeating();
            keys.repeating.replace(Some(wait));
        });
        let weak = Rc::downgrade(self);
        press.connect_released(move |_, _, _, _| {
            if let Some(keys) = weak.upgrade() {
                keys.stop_repeating();
            }
        });
        let weak = Rc::downgrade(self);
        press.connect_cancel(move |_, _| {
            if let Some(keys) = weak.upgrade() {
                keys.stop_repeating();
            }
        });
        button.add_controller(press);
    }

    fn stop_repeating(&self) {
        if let Some(source) = self.repeating.take() {
            source.remove();
        }
    }

    fn offers_accents(self: &Rc<Self>, button: &gtk::Button, accents: &'static [&'static str]) {
        let long = gtk::GestureLongPress::new();
        let (weak, key) = (Rc::downgrade(self), button.downgrade());
        long.connect_pressed(move |gesture, _, _| {
            let (Some(keys), Some(button)) = (weak.upgrade(), key.upgrade()) else {
                return;
            };
            gesture.set_state(gtk::EventSequenceState::Claimed);
            let row = gtk::Box::builder().css_classes(["accents"]).build();
            let popover = gtk::Popover::builder()
                .child(&row)
                .has_arrow(false)
                .position(gtk::PositionType::Top)
                .css_classes(["accents"])
                .build();
            popover.set_parent(&button);
            let upper = keys.shift.get() != Shift::Off;
            for accent in accents {
                let text = if upper {
                    accent.to_uppercase()
                } else {
                    (*accent).to_owned()
                };
                let choice = gtk::Button::builder()
                    .label(&text)
                    .css_classes(["key"])
                    .focusable(false)
                    .build();
                let (weak, chosen) = (Rc::downgrade(&keys), popover.downgrade());
                choice.connect_clicked(move |_| {
                    if let Some(keys) = weak.upgrade() {
                        keys.type_text(&text);
                    }
                    if let Some(popover) = chosen.upgrade() {
                        popover.popdown();
                    }
                });
                row.append(&choice);
            }
            popover.connect_closed(WidgetExt::unparent);
            popover.popup();
        });
        button.add_controller(long);
    }

    fn act(self: &Rc<Self>, action: &Action) {
        match action {
            Action::Text { plain, shifted } => {
                let held = self.held();
                if held == Modifiers::NONE {
                    let upper = self.shift.get() != Shift::Off;
                    self.type_text(if upper { shifted } else { plain });
                } else if let Some(character) = plain.chars().next() {
                    self.seat.press(Pressed::Character(character), held);
                    self.let_go_of_modifiers();
                }
            }
            Action::Space => self.type_text(" "),
            Action::Backspace => self.backspace(),
            Action::Enter => self.press(Named::Return),
            Action::Control(control) => self.press(named(*control)),
            Action::Modifier(modifier) => {
                let mut held = self.modifiers.borrow_mut();
                if !held.remove(modifier) {
                    held.insert(*modifier);
                }
                drop(held);
                self.show_page();
            }
            Action::Shift => self.tap_shift(),
            Action::Page(page) => {
                self.page.set(*page);
                self.show_page();
            }
            Action::NextLayout => {
                let (group, layouts, _) = self.group();
                meridian_face::switch_layout((group as usize + 1) % layouts + 1);
            }
            Action::Emoji => activate_shell_action("emoji-picker"),
            Action::Clipboard => activate_shell_action("clipboard-history"),
            Action::Hide => meridian_face::tell_meridian("on-screen-keyboard off"),
        }
    }

    fn type_text(self: &Rc<Self>, text: &str) {
        self.seat.type_text(text);
        if self.shift.get() == Shift::Once {
            self.shift.set(Shift::Off);
            self.show_page();
        }
    }

    fn backspace(&self) {
        self.seat
            .press(Pressed::Named(Named::BackSpace), self.held());
    }

    fn press(self: &Rc<Self>, named: Named) {
        self.seat.press(Pressed::Named(named), self.held());
        self.let_go_of_modifiers();
    }

    fn tap_shift(self: &Rc<Self>) {
        let now = Instant::now();
        let again = self
            .shift_tapped
            .replace(Some(now))
            .is_some_and(|tapped| now.duration_since(tapped) < DOUBLE_TAP);
        self.shift.set(match (self.shift.get(), again) {
            (Shift::Off, _) => Shift::Once,
            (Shift::Once, true) => Shift::Locked,
            (Shift::Once | Shift::Locked, _) => Shift::Off,
        });
        self.show_page();
    }

    fn held(&self) -> Modifiers {
        let mut held = Modifiers::NONE;
        for modifier in self.modifiers.borrow().iter() {
            held = held
                | match modifier {
                    Modifier::Control => Modifiers::CONTROL,
                    Modifier::Alt => Modifiers::ALT,
                    Modifier::Super => Modifiers::SUPER,
                };
        }
        if held != Modifiers::NONE && self.shift.get() != Shift::Off {
            held = held | Modifiers::SHIFT;
        }
        held
    }

    fn let_go_of_modifiers(self: &Rc<Self>) {
        if self.modifiers.borrow().is_empty() {
            return;
        }
        self.modifiers.borrow_mut().clear();
        self.show_page();
    }
}

fn named(control: Control) -> Named {
    match control {
        Control::Escape => Named::Escape,
        Control::Tab => Named::Tab,
        Control::Left => Named::Left,
        Control::Right => Named::Right,
        Control::Up => Named::Up,
        Control::Down => Named::Down,
        Control::Home => Named::Home,
        Control::End => Named::End,
        Control::PageUp => Named::PageUp,
        Control::PageDown => Named::PageDown,
        Control::Delete => Named::Delete,
    }
}

fn gdk_monitor() -> Option<gtk::gdk::Monitor> {
    gtk::gdk::Display::default()?
        .monitors()
        .item(0)?
        .downcast()
        .ok()
}

fn activate_shell_action(name: &'static str) {
    glib::spawn_future_local(async move {
        let bus = match gio::bus_get_future(gio::BusType::Session).await {
            Ok(bus) => bus,
            Err(error) => {
                tracing::warn!("no session bus to ask the shell for {name}: {error}");
                return;
            }
        };
        let arguments = (
            name,
            Vec::<glib::Variant>::new(),
            HashMap::<String, glib::Variant>::new(),
        )
            .to_variant();
        if let Err(error) = bus
            .call_future(
                Some("org.meridian.Shell"),
                "/org/meridian/Shell",
                "org.gtk.Actions",
                "Activate",
                Some(&arguments),
                None,
                gio::DBusCallFlags::NO_AUTO_START,
                -1,
            )
            .await
        {
            tracing::warn!("the shell did not do {name}: {error}");
        }
    });
}
