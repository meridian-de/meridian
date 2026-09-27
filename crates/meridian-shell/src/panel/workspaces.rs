//! A dot for each workspace of the panel's display, the shown one's long.
//! Dots grow in and shrink away as workspaces come and go; a scroll over
//! them goes through the workspaces, and a click opens the overview.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use adw::prelude::*;
use wayland_client::protocol::wl_output::WlOutput;

use crate::{
    motion,
    session::tell_meridian,
    wayland::{Wayland, Workspace},
};

const GROW_MSEC: u32 = 250;

pub struct Dots {
    wayland: Rc<Wayland>,
    pub widget: gtk::Box,
    shown: RefCell<Vec<(Workspace, gtk::Button)>>,
}

impl Dots {
    pub fn new(wayland: &Rc<Wayland>) -> Rc<Self> {
        let dots = Rc::new(Self {
            wayland: Rc::clone(wayland),
            widget: gtk::Box::builder().css_classes(["workspaces"]).build(),
            shown: RefCell::default(),
        });
        let scroll = gtk::EventControllerScroll::new(
            gtk::EventControllerScrollFlags::BOTH_AXES | gtk::EventControllerScrollFlags::DISCRETE,
        );
        let weak = Rc::downgrade(&dots);
        scroll.connect_scroll(move |_, dx, dy| {
            if let Some(dots) = weak.upgrade() {
                dots.step(if dy == 0.0 { dx } else { dy });
            }
            glib::Propagation::Stop
        });
        dots.widget.add_controller(scroll);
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

    fn workspaces(&self) -> Vec<Workspace> {
        let output: Option<WlOutput> = self
            .widget
            .native()
            .and_then(|native| native.surface())
            .and_then(|surface| WidgetExt::display(&self.widget).monitor_at_surface(&surface))
            .and_downcast::<gdk_wayland::WaylandMonitor>()
            .and_then(|monitor| monitor.wl_output());
        self.wayland.workspaces_on(output.as_ref())
    }

    /// Shows the workspaces as they are now.
    pub fn show(&self) {
        let workspaces = self.workspaces();
        let mut shown = self.shown.take();
        shown.retain(|(workspace, button)| {
            let kept = workspaces.contains(workspace);
            if !kept {
                leave(button);
            }
            kept
        });
        let mut previous: Option<gtk::Button> = None;
        let mut dots = Vec::with_capacity(workspaces.len());
        for workspace in workspaces {
            let button = if let Some(index) = shown.iter().position(|(kept, _)| *kept == workspace)
            {
                let (_, button) = shown.swap_remove(index);
                self.widget.reorder_child_after(&button, previous.as_ref());
                button
            } else {
                let button = enter();
                self.widget.insert_child_after(&button, previous.as_ref());
                button
            };
            if workspace.active {
                button.add_css_class("active");
            } else {
                button.remove_css_class("active");
            }
            button.set_tooltip_text(Some(&format!("Workspace {}", workspace.name)));
            previous = Some(button.clone());
            dots.push((workspace, button));
        }
        // The shown one's dot is longer the fewer there are.
        self.widget.remove_css_class("few");
        self.widget.remove_css_class("many");
        if dots.len() <= 3 {
            self.widget.add_css_class("few");
        } else if dots.len() >= 7 {
            self.widget.add_css_class("many");
        }
        self.shown.replace(dots);
    }
}

/// A new dot, which grows in: drawn small for a frame, then let go, so that
/// the style changes after it has been shown.
fn enter() -> gtk::Button {
    let dot = gtk::Box::builder()
        .css_classes(["workspace-dot"])
        .valign(gtk::Align::Center)
        .build();
    let button = gtk::Button::builder()
        .css_classes(["workspace", "entering"])
        .valign(gtk::Align::Center)
        .child(&dot)
        // A click is the whole indicator's.
        .can_target(false)
        .build();
    let frames = Cell::new(0);
    button.add_tick_callback(move |button, _| {
        frames.set(frames.get() + 1);
        if frames.get() < 2 {
            return glib::ControlFlow::Continue;
        }
        button.remove_css_class("entering");
        glib::ControlFlow::Break
    });
    button
}

fn leave(button: &gtk::Button) {
    button.set_sensitive(false);
    button.remove_css_class("active");
    button.add_css_class("leaving");
    let button = button.clone();
    glib::timeout_add_local_once(
        Duration::from_millis(u64::from(motion::at_speed(GROW_MSEC))),
        move || button.unparent(),
    );
}

impl Dots {
    fn step(&self, by: f64) {
        let workspaces = self.workspaces();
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
            self.wayland.activate_workspace(next);
        }
    }
}
