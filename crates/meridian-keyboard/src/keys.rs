//! The keys, on a plate along the bottom of the display that Meridian slides
//! up and down: pages of them, which the keys along the bottom turn to, each
//! typing what it says through the seat. A long press on a letter offers its
//! accented ones; Backspace held goes on deleting; shift tapped twice stays
//! on.
//!
//! A swipe left across the keys deletes a word, one down sends them down,
//! and a finger slid along the space bar moves the text cursor. Pinched,
//! the plate becomes a small keyboard floating where its handle drags it;
//! spread apart, it splits in two for the thumbs; each the other way back.

use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
    time::{Duration, Instant},
};

use adw::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use meridian_glass::{Corners, Tier};
use meridian_typing::{Key as Pressed, Modifiers, Named};

use crate::{
    emoji::EmojiPage,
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
const SWIPE_DOWN: f64 = 60.0;
const CURSOR_STEP: f64 = 16.0;
const PINCHED: f64 = 0.7;
const SPREAD: f64 = 1.4;
/// The floating keyboard: as wide as this at most, its rows this tall, and
/// first this far above the bottom of the display.
const FLOATING_WIDTH: i32 = 380;
const FLOATING_ROW: i32 = 44;
const FLOATING_ABOVE: i32 = 96;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Docked,
    Floating,
    Split,
}

struct Swipe {
    sequence: gtk::gdk::EventSequence,
    from: (f64, f64),
    on_space: bool,
    moved: i32,
    done: bool,
}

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
    plate: gtk::Box,
    pages: gtk::Stack,
    grid: gtk::Grid,
    emoji: OnceCell<Rc<EmojiPage>>,
    handle: gtk::Box,
    zoom: gtk::GestureZoom,
    mode: Cell<Mode>,
    floating_at: Cell<Option<(i32, i32)>>,
    swipe: RefCell<Option<Swipe>>,
    slid: Cell<bool>,
    pinched: Cell<bool>,
    dragged: Cell<Option<(f64, f64)>>,
    page: Cell<Page>,
    shift: Cell<Shift>,
    shift_tapped: Cell<Option<Instant>>,
    modifiers: RefCell<HashSet<Modifier>>,
    repeating: RefCell<Option<glib::SourceId>>,
    active: Cell<bool>,
    shown: RefCell<Option<Shown>>,
}

type Shown = (Vec<Vec<Key>>, Shift, Vec<Modifier>, String, Mode);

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
        let pages = gtk::Stack::builder()
            .transition_type(gtk::StackTransitionType::Crossfade)
            .hhomogeneous(true)
            .vhomogeneous(true)
            .build();
        pages.add_named(&grid, Some("keys"));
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
        let plate = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["keyboard-plate"])
            .build();
        plate.append(&pages);
        plate.append(&handle);
        window.set_child(Some(&plate));
        let zoom = gtk::GestureZoom::new();
        zoom.set_propagation_phase(gtk::PropagationPhase::Capture);
        plate.add_controller(zoom.clone());
        let keys = Rc::new(Self {
            seat,
            layouts: RefCell::default(),
            window,
            plate,
            pages,
            grid,
            emoji: OnceCell::new(),
            handle,
            zoom,
            mode: Cell::new(Mode::Docked),
            floating_at: Cell::new(None),
            swipe: RefCell::default(),
            slid: Cell::new(false),
            pinched: Cell::new(false),
            dragged: Cell::new(None),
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
        keys.follows_swipes();
        keys.follows_pinches();
        keys.drags_by_handle();
        keys.fit_to_display();
        keys.show_page();
        keys.window.present();
        keys.dress();
        keys
    }

    fn fit_to_display(self: &Rc<Self>) {
        self.fit();
        if let Some(monitor) = gdk_monitor() {
            let weak = Rc::downgrade(self);
            monitor.connect_geometry_notify(move |_| {
                if let Some(keys) = weak.upgrade() {
                    keys.fit();
                }
            });
        }
    }

    fn fit(&self) {
        let Some(monitor) = gdk_monitor() else {
            return;
        };
        let display = monitor.geometry();
        let floating = self.mode.get() == Mode::Floating;
        let row = if floating {
            FLOATING_ROW
        } else {
            (f64::from(display.height()) * 0.07).clamp(44.0, 72.0) as i32
        };
        self.pages.set_height_request(row * ROWS);
        if let Some(page) = self.emoji.get() {
            page.fit(row);
        }
        self.pages.set_width_request(if floating {
            FLOATING_WIDTH.min(display.width() - 2 * RADIUS)
        } else {
            -1
        });
        if floating {
            self.move_floating(0, 0);
        }
    }

    fn dress(&self) {
        let (corners, tier) = if self.mode.get() == Mode::Floating {
            (Corners::Radius(RADIUS), Tier::Card)
        } else {
            (Corners::Each([RADIUS, RADIUS, 0, 0]), Tier::Bar)
        };
        meridian_glass::Glass::shared().make(&self.plate, corners, tier);
    }

    fn set_mode(self: &Rc<Self>, mode: Mode) {
        if self.mode.replace(mode) == mode {
            return;
        }
        let floating = mode == Mode::Floating;
        self.window.set_anchor(Edge::Right, !floating);
        if floating {
            self.plate.add_css_class("floating");
        } else {
            self.plate.remove_css_class("floating");
            self.window.set_margin(Edge::Left, 0);
            self.window.set_margin(Edge::Bottom, 0);
        }
        self.handle.set_visible(floating);
        // Left as wide as it was docked, it would stay so.
        self.window.set_default_size(0, 0);
        self.fit();
        self.dress();
        self.show_page();
    }

    fn move_floating(&self, dx: i32, dy: i32) {
        let Some(display) = gdk_monitor().map(|monitor| monitor.geometry()) else {
            return;
        };
        let (width, height) = self.floating_size(display);
        let (left, bottom) = self
            .floating_at
            .get()
            .unwrap_or(((display.width() - width) / 2, FLOATING_ABOVE));
        let left = (left + dx).clamp(0, (display.width() - width).max(0));
        let bottom = (bottom - dy).clamp(0, (display.height() - height).max(0));
        self.floating_at.set(Some((left, bottom)));
        self.window.set_margin(Edge::Left, left);
        self.window.set_margin(Edge::Bottom, bottom);
    }

    fn floating_size(&self, display: gtk::gdk::Rectangle) -> (i32, i32) {
        let (width, height) = (self.window.width(), self.window.height());
        if width > 0 && width < display.width() {
            (width, height)
        } else {
            (
                FLOATING_WIDTH.min(display.width() - 2 * RADIUS),
                FLOATING_ROW * ROWS,
            )
        }
    }

    /// The floating keyboard follows its handle dragged, moved once a frame
    /// by as far as the finger went since: the handle moves with the
    /// surface, so each time the finger is that much off where it took it.
    fn drags_by_handle(self: &Rc<Self>) {
        let drag = gtk::GestureDrag::new();
        let weak = Rc::downgrade(self);
        drag.connect_drag_update(move |_, dx, dy| {
            let Some(keys) = weak.upgrade() else {
                return;
            };
            if keys.dragged.replace(Some((dx, dy))).is_some() {
                return;
            }
            let weak = Rc::downgrade(&keys);
            keys.window.add_tick_callback(move |_, _| {
                if let Some(keys) = weak.upgrade()
                    && let Some((dx, dy)) = keys.dragged.take()
                {
                    keys.move_floating(dx.round() as i32, dy.round() as i32);
                }
                glib::ControlFlow::Break
            });
        });
        self.handle.add_controller(drag);
    }

    fn follows_swipes(self: &Rc<Self>) {
        let fingers = gtk::EventControllerLegacy::new();
        fingers.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        fingers.connect_event(move |_, event| {
            if let Some(keys) = weak.upgrade() {
                keys.finger(event);
            }
            glib::Propagation::Proceed
        });
        self.grid.add_controller(fingers);
    }

    fn finger(self: &Rc<Self>, event: &gtk::gdk::Event) {
        let sequence = event.event_sequence();
        let Some((x, y)) = event.position() else {
            return;
        };
        let mut swipe = self.swipe.borrow_mut();
        match event.event_type() {
            gtk::gdk::EventType::TouchBegin if swipe.is_none() => {
                let (dx, dy) = self.window.surface_transform();
                let on_space = self
                    .window
                    .compute_point(
                        &self.grid,
                        &gtk::graphene::Point::new((x - dx) as f32, (y - dy) as f32),
                    )
                    .and_then(|at| {
                        self.grid
                            .pick(at.x().into(), at.y().into(), gtk::PickFlags::DEFAULT)
                    })
                    .and_then(|picked| picked.ancestor(gtk::Button::static_type()).or(Some(picked)))
                    .is_some_and(|key| key.has_css_class("space"));
                self.slid.set(false);
                *swipe = Some(Swipe {
                    sequence,
                    from: (x, y),
                    on_space,
                    moved: 0,
                    done: false,
                });
            }
            // Two fingers pinch.
            gtk::gdk::EventType::TouchBegin => {
                if let Some(swipe) = swipe.as_mut() {
                    swipe.done = true;
                }
            }
            gtk::gdk::EventType::TouchUpdate => {
                if let Some(swipe) = swipe.as_mut().filter(|swipe| swipe.sequence == sequence) {
                    let (dx, dy) = (x - swipe.from.0, y - swipe.from.1);
                    self.swiped(swipe, dx, dy);
                }
            }
            gtk::gdk::EventType::TouchEnd | gtk::gdk::EventType::TouchCancel
                if swipe
                    .as_ref()
                    .is_some_and(|swipe| swipe.sequence == sequence) =>
            {
                *swipe = None;
            }
            _ => {}
        }
    }

    fn swiped(self: &Rc<Self>, swipe: &mut Swipe, dx: f64, dy: f64) {
        if swipe.done {
            return;
        }
        if swipe.on_space {
            let steps = (dx / CURSOR_STEP).trunc() as i32;
            while swipe.moved != steps {
                let (named, step) = if swipe.moved < steps {
                    (Named::Right, 1)
                } else {
                    (Named::Left, -1)
                };
                self.seat.press(Pressed::Named(named), Modifiers::NONE);
                swipe.moved += step;
                self.slid.set(true);
            }
        } else if dy > SWIPE_DOWN && dy > 2.0 * dx.abs() {
            swipe.done = true;
            meridian_face::tell_meridian("on-screen-keyboard off");
        } else if -dx > f64::from(self.grid.width()) / 3.0 && dx.abs() > 2.0 * dy.abs() {
            swipe.done = true;
            self.seat
                .press(Pressed::Named(Named::BackSpace), Modifiers::CONTROL);
        }
    }

    fn follows_pinches(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.zoom.connect_begin(move |_, _| {
            if let Some(keys) = weak.upgrade() {
                keys.pinched.set(false);
            }
        });
        let weak = Rc::downgrade(self);
        self.zoom.connect_scale_changed(move |gesture, scale| {
            let Some(keys) = weak.upgrade() else {
                return;
            };
            if keys.pinched.get() {
                return;
            }
            let mode = match (keys.mode.get(), scale < PINCHED, scale > SPREAD) {
                (Mode::Docked, true, _) => Mode::Floating,
                (Mode::Docked, _, true) => Mode::Split,
                (Mode::Floating, _, true) | (Mode::Split, true, _) => Mode::Docked,
                _ => return,
            };
            gesture.set_state(gtk::EventSequenceState::Claimed);
            keys.pinched.set(true);
            keys.set_mode(mode);
        });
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
        let mode = self.mode.get();
        let shown = (rows.clone(), self.shift.get(), held, short.clone(), mode);
        if self.shown.borrow().as_ref() == Some(&shown) {
            return;
        }
        self.shown.replace(Some(shown));
        self.stop_repeating();
        while let Some(child) = self.grid.first_child() {
            self.grid.remove(&child);
        }
        let widest = rows.iter().map(|row| layout::width(row)).max().unwrap_or(0);
        let middle = widest / 2;
        let gap = if mode == Mode::Split { widest / 2 } else { 0 };
        if gap > 0 {
            // The grid gives columns with nothing in them no room.
            let between = gtk::Box::builder().can_target(false).build();
            self.grid
                .attach(&between, middle.cast_signed(), 0, gap.cast_signed(), ROWS);
        }
        for (y, row) in (0..).zip(&rows) {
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
                    let button = self.button(key, &short);
                    self.grid
                        .attach(&button, at.cast_signed(), y, width.cast_signed(), 1);
                }
                x = end;
            }
        }
    }

    fn show_emoji(self: &Rc<Self>) {
        let page = self.emoji.get_or_init(|| {
            let (_, _, short) = self.group();
            let letters = self.button(&Key::new(Action::Page(Page::Letters), 0), &short);
            let backspace = self.button(&Key::new(Action::Backspace, 0), &short);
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
            Action::Space => {
                label(layout_name);
                button.add_css_class("space");
            }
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
            Action::Space => {
                if !self.slid.take() {
                    self.type_text(" ");
                }
            }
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
                self.pages.set_visible_child_name("keys");
            }
            Action::NextLayout => {
                let (group, layouts, _) = self.group();
                meridian_face::switch_layout((group as usize + 1) % layouts + 1);
            }
            Action::Emoji => self.show_emoji(),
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
