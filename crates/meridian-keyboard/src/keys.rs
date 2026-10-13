//! The keys, on a plate along the bottom of the display that Meridian slides
//! up and down: pages of them, which the keys along the bottom turn to, each
//! typing what it says through the seat, and a toolbar above them. A long
//! press on a letter offers its accented ones; Backspace held goes on
//! deleting; shift tapped twice stays on.
//!
//! A swipe left across the keys deletes a word, one down sends them down,
//! and a finger slid along the space bar moves the text cursor. The
//! toolbar's menu sets the plate out docked, floating where its handle drags
//! it, split in two for the thumbs or narrowed to one side; its resize
//! button frames the plate with handles to make it larger or smaller.

mod place;
mod press;
mod toolbar;

use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
    time::Instant,
};

use adw::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use meridian_typing::{Key as Pressed, Modifiers, Named};

use crate::{
    emoji::EmojiPage,
    kept::{Floating, Kept, Mode, Orientation, Side},
    layout::{self, Action, Control, Key, Modifier, Page},
    seat::{Purpose, Seat},
};

use self::{
    place::{Dragging, ROWS},
    press::{Offered, Press},
};

const NAMESPACE: &str = "keyboard";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shift {
    Off,
    Once,
    Locked,
}

struct Placed {
    button: gtk::Button,
    key: Key,
}

type Built = (Vec<Vec<Key>>, String, bool);

pub struct Keys {
    seat: Rc<Seat>,
    layouts: RefCell<Option<Rc<meridian_face::Keyboard>>>,
    kept: Kept,
    window: gtk::Window,
    plate: gtk::Box,
    toolbar: gtk::Stack,
    body: gtk::Box,
    side: gtk::Box,
    swap: gtk::Button,
    pages: gtk::Stack,
    grid: gtk::Grid,
    emoji: OnceCell<Rc<EmojiPage>>,
    handle: gtk::Box,
    preview: gtk::Label,
    frame: gtk::Grid,
    orientation: Cell<Orientation>,
    mode: Cell<Mode>,
    one_handed_side: Cell<Side>,
    height: Cell<f64>,
    floating: Cell<Floating>,
    resizing: Cell<bool>,
    dragging: RefCell<Option<Dragging>>,
    drawn: Cell<(i32, i32, i32)>,
    placed: RefCell<Vec<Placed>>,
    presses: RefCell<Vec<Press>>,
    previewed: Cell<Option<usize>>,
    offered: RefCell<Option<Offered>>,
    page: Cell<Page>,
    shift: Cell<Shift>,
    shift_tapped: Cell<Option<Instant>>,
    modifiers: RefCell<HashSet<Modifier>>,
    repeating: RefCell<Option<glib::SourceId>>,
    active: Cell<bool>,
    built: RefCell<Option<Built>>,
}

impl Keys {
    pub fn new(application: &adw::Application, seat: Rc<Seat>) -> Rc<Self> {
        let window = layer_window(application);
        let (pages, grid) = pages();
        let side = side_column();
        let body = gtk::Box::builder().build();
        body.append(&pages);
        body.append(&side);
        let handle = floating_handle();
        let toolbar = gtk::Stack::builder()
            .css_classes(["keyboard-toolbar"])
            .transition_type(gtk::StackTransitionType::Crossfade)
            .build();
        let plate = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["keyboard-plate"])
            .build();
        plate.append(&toolbar);
        plate.append(&body);
        plate.append(&handle);
        let preview = gtk::Label::builder()
            .css_classes(["key-preview"])
            .can_target(false)
            .visible(false)
            .build();
        let frame = gtk::Grid::builder()
            .css_classes(["keyboard-frame"])
            .visible(false)
            .build();
        let root = gtk::Overlay::builder().child(&plate).build();
        root.add_overlay(&frame);
        root.add_overlay(&preview);
        window.set_child(Some(&root));
        let kept = Kept::new();
        let keys = Rc::new(Self {
            seat,
            layouts: RefCell::default(),
            one_handed_side: Cell::new(kept.side()),
            kept,
            window,
            plate,
            toolbar,
            body,
            side,
            swap: gtk::Button::builder()
                .css_classes(["tool"])
                .focusable(false)
                .build(),
            pages,
            grid,
            emoji: OnceCell::new(),
            handle,
            preview,
            frame,
            orientation: Cell::new(Orientation::Landscape),
            mode: Cell::new(Mode::Docked),
            height: Cell::new(1.0),
            floating: Cell::new(Floating::default()),
            resizing: Cell::new(false),
            dragging: RefCell::default(),
            drawn: Cell::new((0, 0, 0)),
            placed: RefCell::default(),
            presses: RefCell::default(),
            previewed: Cell::new(None),
            offered: RefCell::default(),
            page: Cell::new(Page::Letters),
            shift: Cell::new(Shift::Off),
            shift_tapped: Cell::new(None),
            modifiers: RefCell::default(),
            repeating: RefCell::default(),
            active: Cell::new(false),
            built: RefCell::default(),
        });
        let weak = Rc::downgrade(&keys);
        root.connect_get_child_position(move |_, child| {
            weak.upgrade().and_then(|keys| keys.overlay_place(child))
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
        keys.build_toolbar();
        keys.build_side();
        keys.build_frame();
        keys.follows_fingers();
        keys.drags_by_handle();
        keys.fit_to_display();
        keys.show_page();
        keys.window.present();
        keys.follows_frames();
        keys
    }

    fn overlay_place(&self, child: &gtk::Widget) -> Option<gtk::gdk::Rectangle> {
        let root = self.window.child()?;
        if child == self.frame.upcast_ref::<gtk::Widget>() {
            let bounds = self.body.compute_bounds(&root)?;
            return Some(rectangle(&bounds));
        }
        let key = self
            .placed
            .borrow()
            .get(self.previewed.get()?)?
            .button
            .compute_bounds(&root)?;
        // As wide as the key and a little more, as tall as it again, its
        // bottom half way down the key: above the finger pressing it.
        let width = (f64::from(key.width()) * 1.25).max(48.0);
        let height = f64::from(key.height()) * 1.4;
        let x = f64::from(key.x()) + (f64::from(key.width()) - width) / 2.0;
        let y = f64::from(key.y()) + f64::from(key.height()) / 2.0 - height;
        let most = f64::from(root.width()) - width;
        Some(gtk::gdk::Rectangle::new(
            x.clamp(0.0, most.max(0.0)).round() as i32,
            y.max(0.0).round() as i32,
            width.round() as i32,
            height.round() as i32,
        ))
    }

    fn follow_field(self: &Rc<Self>) {
        let field = self.seat.field();
        if field.active && !self.active.get() {
            self.page.set(match field.purpose {
                Purpose::Digits => Page::Numbers,
                Purpose::Text => Page::Letters,
            });
            self.pages.set_visible_child_name("keys");
        }
        if !field.active && self.active.get() {
            self.put_accents_away();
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

    /// Shows the page in use: its keys built anew only for another page,
    /// layout or mode, and otherwise only labeled as shift has them.
    fn show_page(self: &Rc<Self>) {
        let (group, layouts, short) = self.group();
        let letters = self.seat.letters(group);
        let rows = layout::page(self.page.get(), &letters, layouts);
        let built = (rows, short, self.mode.get() == Mode::Split);
        if self.built.borrow().as_ref() != Some(&built) {
            self.build(&built);
            self.built.replace(Some(built));
        }
        self.relabel();
    }

    fn build(&self, (rows, short, split): &Built) {
        self.stop_repeating();
        self.let_go_of_presses();
        while let Some(child) = self.grid.first_child() {
            self.grid.remove(&child);
        }
        let mut placed = Vec::new();
        let widest = rows.iter().map(|row| layout::width(row)).max().unwrap_or(0);
        let middle = widest / 2;
        let gap = if *split { widest / 2 } else { 0 };
        if gap > 0 {
            // The grid gives columns with nothing in them no room.
            let between = gtk::Box::builder().can_target(false).build();
            self.grid
                .attach(&between, middle.cast_signed(), 0, gap.cast_signed(), ROWS);
        }
        for (y, row) in (0..).zip(rows) {
            let mut x = (widest - layout::width(row)) / 2;
            for key in row {
                let end = x + key.width;
                // Split, a key across the middle goes to the half most of
                // it is in, but for the space bar, which both halves have.
                let pieces = if gap == 0 || end <= middle {
                    vec![(x, key.width)]
                } else if key.action == Action::Space && x < middle {
                    vec![(x, middle - x), (middle + gap, end - middle)]
                } else if x + key.width / 2 < middle {
                    vec![(x, key.width)]
                } else {
                    vec![(x + gap, key.width)]
                };
                for (at, width) in pieces {
                    let button = key_button(key, short);
                    self.grid
                        .attach(&button, at.cast_signed(), y, width.cast_signed(), 1);
                    placed.push(Placed {
                        button,
                        key: key.clone(),
                    });
                }
                x = end;
            }
        }
        self.placed.replace(placed);
    }

    fn relabel(&self) {
        let shift = self.shift.get();
        let modifiers = self.modifiers.borrow();
        for placed in self.placed.borrow().iter() {
            let button = &placed.button;
            match &placed.key.action {
                Action::Text { plain, shifted } => {
                    button.set_label(if shift == Shift::Off { plain } else { shifted });
                }
                Action::Shift => {
                    button.set_label(if shift == Shift::Locked { "⇪" } else { "⇧" });
                    mark(button, "on", shift != Shift::Off);
                }
                Action::Modifier(modifier) => {
                    mark(button, "on", modifiers.contains(modifier));
                }
                _ => {}
            }
        }
    }

    fn show_emoji(self: &Rc<Self>) {
        let page = self.emoji.get_or_init(|| {
            let (_, _, short) = self.group();
            let letters = self.working_button(&Key::new(Action::Page(Page::Letters), 0), &short);
            let backspace = self.working_button(&Key::new(Action::Backspace, 0), &short);
            let weak = Rc::downgrade(self);
            let page = EmojiPage::new(letters.upcast_ref(), backspace.upcast_ref(), move |emoji| {
                if let Some(keys) = weak.upgrade() {
                    keys.type_text(emoji);
                    meridian_emoji::keep_picked(emoji);
                }
            });
            self.pages.add_named(&page.widget, Some("emoji"));
            page
        });
        self.fit();
        page.show();
        self.pages.set_visible_child_name("emoji");
    }

    fn working_button(self: &Rc<Self>, key: &Key, layout_name: &str) -> gtk::Button {
        let button = key_button(key, layout_name);
        button.set_can_target(true);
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
        button
    }

    fn repeats(self: &Rc<Self>, button: &gtk::Button) {
        let press = gtk::GestureClick::new();
        press.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        press.connect_pressed(move |_, _, _, _| {
            if let Some(keys) = weak.upgrade() {
                keys.start_deleting();
            }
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

    fn start_deleting(self: &Rc<Self>) {
        self.backspace();
        let weak = Rc::downgrade(self);
        let wait = glib::timeout_add_local_once(press::REPEAT_DELAY, move || {
            let Some(keys) = weak.upgrade() else {
                return;
            };
            let weak = Rc::downgrade(&keys);
            let again = glib::timeout_add_local(press::REPEAT, move || {
                let Some(keys) = weak.upgrade() else {
                    return glib::ControlFlow::Break;
                };
                keys.backspace();
                glib::ControlFlow::Continue
            });
            keys.repeating.replace(Some(again));
        });
        self.stop_repeating();
        self.repeating.replace(Some(wait));
    }

    fn stop_repeating(&self) {
        if let Some(source) = self.repeating.take() {
            source.remove();
        }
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
                self.relabel();
            }
            Action::Shift => self.tap_shift(),
            Action::Page(page) => {
                self.page.set(*page);
                self.show_page();
                self.pages.set_visible_child_name("keys");
            }
            Action::NextLayout => {
                let (group, layouts, _) = self.group();
                meridian_face::switch_layout((group as usize + 1) % layouts + 1);
            }
        }
    }

    fn type_text(self: &Rc<Self>, text: &str) {
        self.seat.type_text(text);
        if self.shift.get() == Shift::Once {
            self.shift.set(Shift::Off);
            self.relabel();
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

    fn tap_shift(&self) {
        let now = Instant::now();
        let again = self
            .shift_tapped
            .replace(Some(now))
            .is_some_and(|tapped| now.duration_since(tapped) < press::DOUBLE_TAP);
        self.shift.set(match (self.shift.get(), again) {
            (Shift::Off, _) => Shift::Once,
            (Shift::Once, true) => Shift::Locked,
            (Shift::Once | Shift::Locked, _) => Shift::Off,
        });
        self.relabel();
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

    fn let_go_of_modifiers(&self) {
        if self.modifiers.borrow().is_empty() {
            return;
        }
        self.modifiers.borrow_mut().clear();
        self.relabel();
    }
}

fn layer_window(application: &adw::Application) -> gtk::Window {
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
    window
}

fn pages() -> (gtk::Stack, gtk::Grid) {
    let grid = gtk::Grid::builder()
        .column_homogeneous(true)
        .row_homogeneous(true)
        .hexpand(true)
        .build();
    let pages = gtk::Stack::builder()
        .transition_type(gtk::StackTransitionType::Crossfade)
        .hhomogeneous(true)
        .vhomogeneous(true)
        .build();
    pages.add_named(&grid, Some("keys"));
    (pages, grid)
}

fn side_column() -> gtk::Box {
    gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .css_classes(["keyboard-side"])
        .valign(gtk::Align::Center)
        .halign(gtk::Align::Center)
        .hexpand(true)
        .spacing(12)
        .visible(false)
        .build()
}

fn floating_handle() -> gtk::Box {
    let handle = gtk::Box::builder()
        .css_classes(["keyboard-handle"])
        .halign(gtk::Align::Fill)
        .visible(false)
        .build();
    handle.append(
        &gtk::Box::builder()
            .css_classes(["keyboard-handle-pill"])
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .hexpand(true)
            .build(),
    );
    handle
}

fn key_button(key: &Key, layout_name: &str) -> gtk::Button {
    let button = gtk::Button::builder()
        .css_classes(["key"])
        .focusable(false)
        .can_focus(false)
        .can_target(false)
        .build();
    let label = |text: &str| button.set_label(text);
    let icon = |name: &str| button.set_icon_name(name);
    match &key.action {
        Action::Text { plain, .. } => label(plain),
        Action::Shift => label("⇧"),
        Action::Backspace => icon("edit-clear-symbolic"),
        Action::Enter => label("⏎"),
        Action::Space => {
            label(layout_name);
            button.add_css_class("space");
        }
        Action::Page(Page::Letters) => label("ABC"),
        Action::Page(Page::Numbers) => label("?123"),
        Action::Page(Page::Symbols) => label("=\\<"),
        Action::Page(Page::Controls) => label("Ctrl"),
        Action::NextLayout => icon("preferences-desktop-locale-symbolic"),
        Action::Control(control) => label(control.label()),
        Action::Modifier(modifier) => label(modifier.label()),
    }
    if !matches!(key.action, Action::Text { .. }) {
        button.add_css_class("function");
    }
    button
}

fn mark(widget: &impl IsA<gtk::Widget>, class: &str, on: bool) {
    if on {
        widget.add_css_class(class);
    } else {
        widget.remove_css_class(class);
    }
}

fn rectangle(bounds: &gtk::graphene::Rect) -> gtk::gdk::Rectangle {
    gtk::gdk::Rectangle::new(
        bounds.x().round() as i32,
        bounds.y().round() as i32,
        bounds.width().round() as i32,
        bounds.height().round() as i32,
    )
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
