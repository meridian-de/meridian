//! Where the plate goes and how large it is: along the bottom of the display
//! the keyboard is on, whole, split or narrowed to one side, or floating
//! where it was dragged; each as tall as it was last resized to, for
//! landscape and portrait apart. Resized, a frame with handles goes round
//! it, and a finger dragging one makes it larger or smaller there.

use std::rc::Rc;

use adw::prelude::*;
use gtk4_layer_shell::{Edge, LayerShell};
use meridian_glass::{Corners, Tier};

use super::{Keys, mark};
use crate::kept::{Floating, Mode, Orientation, Side};

pub const ROWS: i32 = 4;
const RADIUS: i32 = 16;
const FLOATING_WIDTH: i32 = 380;
const FLOATING_ROW: i32 = 44;
const FLOATING_ABOVE: i32 = 96;
const FLOATING_NARROWEST: i32 = 240;
const ROW_LOWEST: i32 = 32;
const ROW_TALLEST: i32 = 72;
const HEIGHT_LEAST: f64 = 0.7;
const HEIGHT_MOST: f64 = 1.5;
/// The one-handed keys: this much of the display's width, at most this.
const ONE_HANDED: f64 = 0.78;
const ONE_HANDED_WIDEST: i32 = 480;
const BUILT_IN: [&str; 3] = ["eDP", "LVDS", "DSI"];

#[derive(Debug, Clone, Copy, Default)]
struct Edges {
    left: bool,
    right: bool,
    top: bool,
    bottom: bool,
}

/// A handle being dragged: which one, how the plate was as it started, and
/// where on the display the finger started.
pub struct Dragging {
    edges: Option<Edges>,
    floating: (i32, i32, i32, i32),
    height: f64,
    from: (f64, f64),
    to: Option<(f64, f64)>,
    touched: Option<(i32, i32, i32)>,
    last: (f64, f64),
}

impl Keys {
    pub(super) fn fit_to_display(self: &Rc<Self>) {
        self.take_up_kept();
        let weak = Rc::downgrade(self);
        self.kept.connect_changed(move || {
            if let Some(keys) = weak.upgrade()
                && !keys.resizing.get()
                && keys.dragging.borrow().is_none()
            {
                keys.take_up_kept();
            }
        });
        let Some(display) = gtk::gdk::Display::default() else {
            return;
        };
        let weak = Rc::downgrade(self);
        let follow = move |monitor: &gtk::gdk::Monitor| {
            let weak = weak.clone();
            monitor.connect_geometry_notify(move |_| {
                if let Some(keys) = weak.upgrade() {
                    keys.take_up_kept();
                }
            });
        };
        let monitors = display.monitors();
        monitors
            .iter::<gtk::gdk::Monitor>()
            .flatten()
            .for_each(|monitor| follow(&monitor));
        let weak = Rc::downgrade(self);
        monitors.connect_items_changed(move |monitors, at, _, added| {
            (at..at + added)
                .filter_map(|index| monitors.item(index).and_downcast::<gtk::gdk::Monitor>())
                .for_each(|monitor| follow(&monitor));
            if let Some(keys) = weak.upgrade() {
                keys.take_up_kept();
            }
        });
    }

    fn take_up_kept(self: &Rc<Self>) {
        let Some(monitor) = keyboard_monitor() else {
            return;
        };
        self.window.set_monitor(Some(&monitor));
        let display = monitor.geometry();
        let orientation = Orientation::of(display.width(), display.height());
        self.orientation.set(orientation);
        self.height.set(self.kept.height(orientation));
        self.one_handed_side.set(self.kept.side());
        self.floating.set(self.kept.floating(orientation));
        self.apply_mode(self.kept.mode(orientation));
    }

    pub(super) fn set_mode(self: &Rc<Self>, mode: Mode) {
        self.kept.set_mode(self.orientation.get(), mode);
        self.apply_mode(mode);
    }

    fn apply_mode(self: &Rc<Self>, mode: Mode) {
        let changed = self.mode.replace(mode) != mode;
        self.put_accents_away();
        let floating = mode == Mode::Floating;
        self.window.set_anchor(Edge::Right, !floating);
        mark(&self.plate, "floating", floating);
        if !floating {
            self.window.set_margin(Edge::Left, 0);
            self.window.set_margin(Edge::Bottom, 0);
        }
        self.handle.set_visible(floating);
        self.place_side();
        if changed {
            // Left as wide as it was docked, it would stay so.
            self.window.set_default_size(0, 0);
        }
        self.fit();
        self.dress();
        self.show_page();
    }

    fn place_side(&self) {
        let one_handed = self.mode.get() == Mode::OneHanded;
        self.side.set_visible(one_handed);
        let keys_on = self.one_handed_side.get();
        match keys_on {
            Side::Right => self
                .body
                .reorder_child_after(&self.side, None::<&gtk::Widget>),
            Side::Left => self.body.reorder_child_after(&self.side, Some(&self.pages)),
        }
        self.swap.set_icon_name(match keys_on {
            Side::Right => "go-previous-symbolic",
            Side::Left => "go-next-symbolic",
        });
    }

    pub(super) fn swap_sides(self: &Rc<Self>) {
        let side = self.one_handed_side.get().other();
        self.one_handed_side.set(side);
        self.kept.set_side(side);
        self.place_side();
    }

    fn display_and_row(&self) -> Option<(gtk::gdk::Rectangle, i32)> {
        let display = keyboard_monitor()?.geometry();
        let row = if self.mode.get() == Mode::Floating {
            self.floating_now(display).3
        } else {
            let suits = (f64::from(display.height()) * 0.07).clamp(44.0, 72.0);
            (suits * self.height.get()).round() as i32
        };
        Some((display, row))
    }

    pub(super) fn fit(&self) {
        let Some((display, row)) = self.display_and_row() else {
            return;
        };
        self.pages.set_height_request(row * ROWS);
        if let Some(page) = self.emoji.get() {
            page.fit(row);
        }
        let width = match self.mode.get() {
            Mode::Floating => self.floating_now(display).2,
            Mode::OneHanded => {
                { (f64::from(display.width()) * ONE_HANDED).round() as i32 }.min(ONE_HANDED_WIDEST)
            }
            Mode::Docked | Mode::Split => -1,
        };
        self.pages.set_width_request(width);
        self.pages.set_hexpand(width < 0);
        if self.mode.get() == Mode::Floating {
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

    fn floating_now(&self, display: gtk::gdk::Rectangle) -> (i32, i32, i32, i32) {
        let floating = self.floating.get();
        let widest = (display.width() - 2 * RADIUS).max(FLOATING_NARROWEST);
        let width = floating
            .width
            .unwrap_or(FLOATING_WIDTH)
            .clamp(FLOATING_NARROWEST, widest);
        let row = floating
            .row
            .unwrap_or(FLOATING_ROW)
            .clamp(ROW_LOWEST, ROW_TALLEST);
        let left = floating.left.unwrap_or((display.width() - width) / 2);
        let bottom = floating.bottom.unwrap_or(FLOATING_ABOVE);
        (left, bottom, width, row)
    }

    fn move_floating(&self, dx: i32, dy: i32) {
        let Some(display) = keyboard_monitor().map(|monitor| monitor.geometry()) else {
            return;
        };
        let (left, bottom, width, row) = self.floating_now(display);
        let (shown_width, shown_height) = self.floating_size();
        let left = (left + dx).clamp(0, (display.width() - shown_width).max(0));
        let bottom = (bottom - dy).clamp(0, (display.height() - shown_height).max(0));
        self.floating.set(Floating {
            left: Some(left),
            bottom: Some(bottom),
            width: Some(width),
            row: Some(row),
        });
        self.window.set_margin(Edge::Left, left);
        self.window.set_margin(Edge::Bottom, bottom);
    }

    fn floating_size(&self) -> (i32, i32) {
        (self.window.width(), self.window.height())
    }

    pub(super) fn drags_by_handle(self: &Rc<Self>) {
        self.follows_drag(&self.handle, None);
    }

    /// The frame's handles: at its corners and sides floating, at its top
    /// edge otherwise; each dragged resizes the plate there.
    pub(super) fn build_frame(self: &Rc<Self>) {
        let places = [
            (
                0,
                0,
                Edges {
                    left: true,
                    top: true,
                    ..Edges::default()
                },
            ),
            (
                1,
                0,
                Edges {
                    top: true,
                    ..Edges::default()
                },
            ),
            (
                2,
                0,
                Edges {
                    right: true,
                    top: true,
                    ..Edges::default()
                },
            ),
            (
                0,
                1,
                Edges {
                    left: true,
                    ..Edges::default()
                },
            ),
            (
                2,
                1,
                Edges {
                    right: true,
                    ..Edges::default()
                },
            ),
            (
                0,
                2,
                Edges {
                    left: true,
                    bottom: true,
                    ..Edges::default()
                },
            ),
            (
                1,
                2,
                Edges {
                    bottom: true,
                    ..Edges::default()
                },
            ),
            (
                2,
                2,
                Edges {
                    right: true,
                    bottom: true,
                    ..Edges::default()
                },
            ),
        ];
        let middle = gtk::Box::builder().hexpand(true).vexpand(true).build();
        self.frame.attach(&middle, 1, 1, 1, 1);
        for (column, row, edges) in places {
            let handle = gtk::Box::builder()
                .css_classes(["keyboard-frame-handle"])
                .halign(gtk::Align::Center)
                .valign(gtk::Align::Center)
                .build();
            handle.append(
                &gtk::Box::builder()
                    .css_classes(["keyboard-frame-grip"])
                    .build(),
            );
            if column == 1 {
                handle.add_css_class("across");
            }
            if row == 1 {
                handle.add_css_class("down");
            }
            // Only the top's along the bottom of the display.
            if !(column == 1 && row == 0) {
                handle.add_css_class("floating-only");
            }
            self.follows_drag(&handle, Some(edges));
            self.frame.attach(&handle, column, row, 1, 1);
        }
    }

    /// Has `widget` dragged move the floating plate, or resize it by
    /// `edges`, once a frame as far as the finger went since it took it.
    fn follows_drag(self: &Rc<Self>, widget: &gtk::Box, edges: Option<Edges>) {
        let drag = gtk::GestureDrag::new();
        let weak = Rc::downgrade(self);
        drag.connect_drag_begin(move |gesture, x, y| {
            let Some(keys) = weak.upgrade() else {
                return;
            };
            let drawn = keys.drawn.get();
            let Some(last) = gesture
                .widget()
                .and_then(|widget| on_surface(&widget, (x, y)))
            else {
                return;
            };
            let Some(from) = on_display(last, drawn) else {
                return;
            };
            let floating = keyboard_monitor().map_or((0, 0, 0, 0), |monitor| {
                keys.floating_now(monitor.geometry())
            });
            // Meridian tells a finger where it is on the surface as it was
            // where the finger came down, however the surface moves.
            let touched = gesture.current_sequence().map(|_| drawn);
            keys.dragging.replace(Some(Dragging {
                edges,
                floating,
                height: keys.height.get(),
                from,
                to: None,
                touched,
                last,
            }));
        });
        let weak = Rc::downgrade(self);
        drag.connect_drag_update(move |gesture, dx, dy| {
            let Some(keys) = weak.upgrade() else {
                return;
            };
            let (Some((x, y)), Some(widget)) = (gesture.start_point(), gesture.widget()) else {
                return;
            };
            let Some(at) = on_surface(&widget, (x + dx, y + dy)) else {
                return;
            };
            let (surface, last) = match keys.dragging.borrow_mut().as_mut() {
                Some(dragging) => (dragging.touched, std::mem::replace(&mut dragging.last, at)),
                None => return,
            };
            // GTK repeats the pointer's place each time the plate is laid
            // out anew. Read against the grown plate, it would grow it on.
            if at == last {
                return;
            }
            let Some(to) = on_display(at, surface.unwrap_or_else(|| keys.drawn.get())) else {
                return;
            };
            let waiting = keys
                .dragging
                .borrow_mut()
                .as_mut()
                .is_some_and(|dragging| dragging.to.replace(to).is_some());
            if waiting {
                return;
            }
            let weak = Rc::downgrade(&keys);
            keys.window.add_tick_callback(move |_, _| {
                if let Some(keys) = weak.upgrade() {
                    keys.follow_drag();
                }
                glib::ControlFlow::Break
            });
        });
        let weak = Rc::downgrade(self);
        drag.connect_drag_end(move |_, _, _| {
            let Some(keys) = weak.upgrade() else {
                return;
            };
            keys.follow_drag();
            keys.dragging.replace(None);
            if edges.is_none() {
                keys.kept
                    .set_floating(keys.orientation.get(), keys.floating.get());
            }
        });
        widget.add_controller(drag);
    }

    pub(super) fn follows_frames(self: &Rc<Self>) {
        self.follows_clock();
        // Put on another display, the window is made anew with a clock of
        // its own.
        let weak = Rc::downgrade(self);
        self.window.connect_realize(move |_| {
            if let Some(keys) = weak.upgrade() {
                keys.follows_clock();
            }
        });
    }

    fn follows_clock(self: &Rc<Self>) {
        let Some(clock) = self.window.frame_clock() else {
            return;
        };
        let weak = Rc::downgrade(self);
        clock.connect_after_paint(move |_| {
            let Some(keys) = weak.upgrade() else {
                return;
            };
            let (left, bottom) = match keyboard_monitor() {
                Some(monitor) if keys.mode.get() == Mode::Floating => {
                    let (left, bottom, _, _) = keys.floating_now(monitor.geometry());
                    (left, bottom)
                }
                _ => (0, 0),
            };
            keys.drawn.set((left, bottom, keys.window.height()));
        });
    }

    /// Moves or resizes the plate as far as the handle dragged has gone
    /// since it was taken.
    fn follow_drag(&self) {
        let (edges, start, height, from, to) = {
            let mut dragging = self.dragging.borrow_mut();
            let Some(dragging) = dragging.as_mut() else {
                return;
            };
            let Some(to) = dragging.to.take() else {
                return;
            };
            (
                dragging.edges,
                dragging.floating,
                dragging.height,
                dragging.from,
                to,
            )
        };
        let Some(display) = keyboard_monitor().map(|monitor| monitor.geometry()) else {
            return;
        };
        let (dx, dy) = (to.0 - from.0, to.1 - from.1);
        let (left, bottom, width, row) = start;
        let Some(edges) = edges else {
            self.floating.set(Floating {
                left: Some(left + dx.round() as i32),
                bottom: Some(bottom - dy.round() as i32),
                width: Some(width),
                row: Some(row),
            });
            self.move_floating(0, 0);
            return;
        };
        if self.mode.get() != Mode::Floating {
            let suits = (f64::from(display.height()) * 0.07).clamp(44.0, 72.0);
            let tall = suits * height * f64::from(ROWS);
            let scale = height * (tall - dy) / tall;
            self.height.set(scale.clamp(HEIGHT_LEAST, HEIGHT_MOST));
            self.fit();
            return;
        }
        let (dx, dy) = (dx.round() as i32, dy.round() as i32);
        let widest = (display.width() - 2 * RADIUS).max(FLOATING_NARROWEST);
        let mut floating = (left, bottom, width, row);
        if edges.right {
            floating.2 = (width + dx).clamp(FLOATING_NARROWEST, widest);
        }
        if edges.left {
            floating.2 = (width - dx).clamp(FLOATING_NARROWEST, widest);
            floating.0 = left + width - floating.2;
        }
        if edges.top {
            floating.3 = (row - dy / ROWS).clamp(ROW_LOWEST, ROW_TALLEST);
        }
        if edges.bottom {
            floating.3 = (row + dy / ROWS).clamp(ROW_LOWEST, ROW_TALLEST);
            floating.1 = bottom - (floating.3 - row) * ROWS;
        }
        self.floating.set(Floating {
            left: Some(floating.0),
            bottom: Some(floating.1),
            width: Some(floating.2),
            row: Some(floating.3),
        });
        self.fit();
    }

    pub(super) fn resize(self: &Rc<Self>, step: Resize) {
        let orientation = self.orientation.get();
        match step {
            Resize::Start => {
                self.let_go_of_presses();
                self.resizing.set(true);
                let floating = self.mode.get() == Mode::Floating;
                let mut handle = self.frame.first_child();
                while let Some(widget) = handle {
                    if widget.has_css_class("floating-only") {
                        widget.set_visible(floating);
                    }
                    handle = widget.next_sibling();
                }
                self.frame.set_visible(true);
                self.toolbar.set_visible_child_name("resizing");
            }
            Resize::Reset => {
                if self.mode.get() == Mode::Floating {
                    let floating = self.floating.get();
                    self.floating.set(Floating {
                        width: None,
                        row: None,
                        ..floating
                    });
                } else {
                    self.height.set(1.0);
                }
                self.fit();
            }
            Resize::Done => {
                self.resizing.set(false);
                self.frame.set_visible(false);
                self.toolbar.set_visible_child_name("tools");
                self.kept.set_height(orientation, self.height.get());
                self.kept.set_floating(orientation, self.floating.get());
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum Resize {
    Start,
    Reset,
    Done,
}

fn on_display(at: (f64, f64), (left, bottom, height): (i32, i32, i32)) -> Option<(f64, f64)> {
    let display = keyboard_monitor()?.geometry();
    Some((
        f64::from(left) + at.0,
        f64::from(display.height() - bottom - height) + at.1,
    ))
}

fn on_surface(widget: &gtk::Widget, point: (f64, f64)) -> Option<(f64, f64)> {
    let at = widget.compute_point(
        &widget.root()?,
        &gtk::graphene::Point::new(point.0 as f32, point.1 as f32),
    )?;
    Some((f64::from(at.x()), f64::from(at.y())))
}

fn keyboard_monitor() -> Option<gtk::gdk::Monitor> {
    let monitors: Vec<gtk::gdk::Monitor> = gtk::gdk::Display::default()?
        .monitors()
        .iter::<gtk::gdk::Monitor>()
        .flatten()
        .collect();
    let built_in = monitors.iter().find(|monitor| {
        monitor
            .connector()
            .is_some_and(|connector| BUILT_IN.iter().any(|prefix| connector.starts_with(prefix)))
    });
    built_in.or(monitors.first()).cloned()
}
