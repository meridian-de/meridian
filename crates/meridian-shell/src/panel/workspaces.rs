//! A dot for each workspace of the panel's display, the shown one's long,
//! and those with a window wanting attention in the accent color.
//! Dots grow in and shrink away as workspaces come and go, and the long one
//! passes from dot to dot, on springs; a scroll over them goes through the
//! workspaces, and a click opens the overview.

use std::{
    cell::{Cell, OnceCell, RefCell},
    rc::Rc,
};

use adw::prelude::*;
use gtk::{graphene, gsk, subclass::prelude::*};

use crate::{
    motion::{self, Spring, Sprung},
    session::tell_meridian,
    wayland::{Wayland, Workspace},
};

const SIZE: f64 = 6.0;
const GAP: f64 = 2.0;
const LONG_HEIGHT: f64 = 8.0;
const FAINT: f64 = 0.5;

fn long_length(dots: usize) -> f64 {
    match dots {
        ..=3 => 29.0,
        4..=6 => 26.0,
        _ => 22.0,
    }
}

struct Dot {
    workspace: Workspace,
    id: u64,
    there: Sprung,
    long: Sprung,
    leaving: bool,
}

mod imp {
    use super::{
        Cell, Dot, GAP, LONG_HEIGHT, OnceCell, RefCell, SIZE, Sprung, graphene, gsk, long_length,
    };
    use gtk::{glib, prelude::*, subclass::prelude::*};

    #[derive(Default)]
    pub struct DotRow {
        pub(super) dots: RefCell<Vec<Dot>>,
        pub(super) made: Cell<u64>,
        pub(super) length: OnceCell<Sprung>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for DotRow {
        const NAME: &'static str = "MeridianWorkspaceDots";
        type Type = super::DotRow;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for DotRow {}

    impl DotRow {
        fn length(&self) -> f64 {
            self.length
                .get()
                .map_or_else(|| long_length(self.dots.borrow().len()), Sprung::value)
        }

        fn sizes(&self) -> Vec<(f64, f64, f64, f64)> {
            let length = self.length();
            self.dots
                .borrow()
                .iter()
                .map(|dot| {
                    let (there, long) = (dot.there.value(), dot.long.value().clamp(0.0, 1.0));
                    let width = there * (SIZE + (length - SIZE) * long);
                    let height = there * (SIZE + (LONG_HEIGHT - SIZE) * long);
                    (there * 2.0 * GAP + width, width, height, long)
                })
                .collect()
        }
    }

    impl WidgetImpl for DotRow {
        fn measure(&self, orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            let size = if orientation == gtk::Orientation::Horizontal {
                // For one long dot among them, whichever it is, so that
                // the long one passing on moves nothing else on the bar.
                let dots = self.dots.borrow();
                let short: f64 = dots
                    .iter()
                    .map(|dot| dot.there.value() * (SIZE + 2.0 * GAP))
                    .sum();
                let longest = dots.iter().map(|dot| dot.there.value()).fold(0.0, f64::max);
                short + longest * (self.length() - SIZE)
            } else {
                LONG_HEIGHT
            };
            let size = size.ceil() as i32;
            (size, size, -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let row = self.obj();
            let sizes = self.sizes();
            let all: f64 = sizes.iter().map(|(room, ..)| room).sum();
            let (color, middle) = (row.color(), f64::from(row.height()) / 2.0);
            let accent = adw::StyleManager::default().accent_color_rgba();
            let urgent: Vec<bool> = self
                .dots
                .borrow()
                .iter()
                .map(|dot| dot.workspace.urgent)
                .collect();
            let mut x = (f64::from(row.width()) - all) / 2.0;
            for ((room, width, height, long), urgent) in sizes.into_iter().zip(urgent) {
                if width > 0.0 {
                    let bounds = graphene::Rect::new(
                        (x + (room - width) / 2.0) as f32,
                        (middle - height / 2.0) as f32,
                        width as f32,
                        height as f32,
                    );
                    let shade = super::FAINT + (1.0 - super::FAINT) * long;
                    snapshot.push_rounded_clip(&gsk::RoundedRect::from_rect(
                        bounds,
                        height as f32 / 2.0,
                    ));
                    let color = if urgent {
                        accent
                    } else {
                        color.with_alpha(color.alpha() * shade as f32)
                    };
                    snapshot.append_color(&color, &bounds);
                    snapshot.pop();
                }
                x += room;
            }
        }
    }
}

glib::wrapper! {
    pub struct DotRow(ObjectSubclass<imp::DotRow>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl DotRow {
    fn new() -> Self {
        let row: Self = glib::Object::new();
        row.add_css_class("workspaces");
        row
    }

    /// A number the dots are drawn by, at `value`, measured anew as it
    /// moves when it takes room.
    fn number(&self, value: f64, takes_room: bool) -> Sprung {
        let row = self.downgrade();
        Sprung::new(self, value, move |_| {
            if let Some(row) = row.upgrade() {
                if takes_room {
                    row.queue_resize();
                } else {
                    row.queue_draw();
                }
            }
        })
    }

    fn show(&self, workspaces: Vec<Workspace>) {
        let imp = self.imp();
        let mut moves: Vec<Box<dyn FnOnce()>> = Vec::new();
        let mut shown = imp.dots.take();
        let mut gone = Vec::new();
        for (index, dot) in shown.iter_mut().enumerate() {
            if !workspaces.contains(&dot.workspace) {
                if !dot.leaving {
                    dot.leaving = true;
                    let (there, row, id) = (dot.there.clone(), self.downgrade(), dot.id);
                    moves.push(Box::new(move || {
                        there.to(0.0, motion::travelling(Spring::SWIFT), move || {
                            if let Some(row) = row.upgrade() {
                                row.imp().dots.borrow_mut().retain(|dot| dot.id != id);
                                row.queue_resize();
                            }
                        });
                    }));
                }
                gone.push(index);
            }
        }
        let mut leaving: Vec<(usize, Dot)> = gone
            .into_iter()
            .rev()
            .map(|index| (index, shown.remove(index)))
            .collect();
        let mut dots = Vec::with_capacity(workspaces.len());
        for workspace in workspaces {
            let long = f64::from(u8::from(workspace.active));
            let dot = if let Some(index) = shown.iter().position(|dot| dot.workspace == workspace) {
                let mut dot = shown.swap_remove(index);
                dot.workspace = workspace;
                dot
            } else {
                imp.made.set(imp.made.get() + 1);
                let there = self.number(0.0, true);
                let coming = there.clone();
                moves.push(Box::new(move || {
                    coming.to(1.0, motion::travelling(Spring::SWIFT), || ());
                }));
                Dot {
                    workspace,
                    id: imp.made.get(),
                    there,
                    long: self.number(long, false),
                    leaving: false,
                }
            };
            let passing = dot.long.clone();
            moves.push(Box::new(move || {
                passing.to(long, motion::travelling(Spring::SWIFT), || ());
            }));
            dots.push(dot);
        }
        let length = long_length(dots.len());
        leaving.reverse();
        for (index, dot) in leaving {
            dots.insert(index.min(dots.len()), dot);
        }
        imp.dots.replace(dots);
        let sprung = imp.length.get_or_init(|| self.number(length, true));
        sprung.to(length, motion::travelling(Spring::SWIFT), || ());
        for start in moves {
            start();
        }
        self.queue_resize();
    }
}

pub struct Dots {
    wayland: Rc<Wayland>,
    pub widget: DotRow,
}

impl Dots {
    pub fn new(wayland: &Rc<Wayland>) -> Rc<Self> {
        let dots = Rc::new(Self {
            wayland: Rc::clone(wayland),
            widget: DotRow::new(),
        });
        step_on_scroll(wayland, &dots.widget);
        let click = gtk::GestureClick::new();
        click.connect_released(|_, _, _, _| tell_meridian("overview toggle"));
        dots.widget.add_controller(click);
        // The panel's display is known once its surface is on one.
        let weak = Rc::downgrade(&dots);
        dots.widget.connect_realize(move |widget| {
            let Some(surface) = widget.native().and_then(|native| native.surface()) else {
                return;
            };
            let weak = weak.clone();
            surface.connect_enter_monitor(move |_, _| {
                if let Some(dots) = weak.upgrade() {
                    dots.show();
                }
            });
        });
        dots
    }

    /// Shows the workspaces as they are now.
    pub fn show(&self) {
        self.widget
            .show(workspaces_of(&self.wayland, self.widget.upcast_ref()));
    }
}

fn workspaces_of(wayland: &Wayland, widget: &gtk::Widget) -> Vec<Workspace> {
    let connector = widget
        .native()
        .and_then(|native| native.surface())
        .and_then(|surface| WidgetExt::display(widget).monitor_at_surface(&surface))
        .and_then(|monitor| monitor.connector());
    wayland.workspaces_on(connector.as_deref())
}

/// Has a scroll over `widget` go to the workspace after the one shown on
/// its display, or before it.
pub fn step_on_scroll(wayland: &Rc<Wayland>, widget: &impl IsA<gtk::Widget>) {
    let scroll = gtk::EventControllerScroll::new(
        gtk::EventControllerScrollFlags::BOTH_AXES | gtk::EventControllerScrollFlags::DISCRETE,
    );
    let wayland = Rc::clone(wayland);
    scroll.connect_scroll(move |scroll, dx, dy| {
        if let Some(widget) = scroll.widget() {
            step(&wayland, &widget, if dy == 0.0 { dx } else { dy });
        }
        glib::Propagation::Stop
    });
    widget.add_controller(scroll);
}

fn step(wayland: &Wayland, widget: &gtk::Widget, by: f64) {
    let connector = widget
        .native()
        .and_then(|native| native.surface())
        .and_then(|surface| WidgetExt::display(widget).monitor_at_surface(&surface))
        .and_then(|monitor| monitor.connector());
    #[expect(clippy::cast_possible_truncation, reason = "only its sign counts")]
    step_on(wayland, connector.as_deref(), by as f32);
}

/// Goes to the workspace after the one shown on the display named
/// `connector`, or before it, as `by` is more than nothing or less.
pub fn step_on(wayland: &Wayland, connector: Option<&str>, by: f32) {
    let workspaces = wayland.workspaces_on(connector);
    let Some(active) = workspaces.iter().position(|workspace| workspace.active) else {
        return;
    };
    let next = if by > 0.0 {
        workspaces.get(active + 1)
    } else if by < 0.0 {
        active
            .checked_sub(1)
            .and_then(|index| workspaces.get(index))
    } else {
        None
    };
    if let Some(next) = next {
        wayland.activate_workspace(next);
    }
}
