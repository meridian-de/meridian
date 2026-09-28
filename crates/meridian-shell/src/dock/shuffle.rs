//! Icons making room while an app is dragged along the dock: an icon taken
//! up gives up its place, and the others move apart where it would drop.

use std::{cell::Cell, rc::Rc};

use adw::prelude::*;
use gtk::gdk;

use super::{
    Arrival, Dock, GROW_MSEC, Landing, Slot,
    items::{Item, Kind},
};
use crate::motion;

const LAND_MSEC: u32 = 250;

impl Dock {
    pub(super) fn open_gaps_for_drags(self: &Rc<Self>) {
        let motion = gtk::DropControllerMotion::new();
        let weak = Rc::downgrade(self);
        motion.connect_motion(move |motion, x, _| {
            if let Some(dock) = weak.upgrade() {
                let formats = motion.drop().map(|drop| drop.formats());
                let has = |kind: glib::Type| {
                    formats
                        .as_ref()
                        .is_some_and(|formats| formats.contains_type(kind))
                };
                // Files come with their names as text too, which is no app.
                let files = has(gdk::FileList::static_type());
                let app = has(String::static_type()) && !files;
                dock.open_gap(if app { dock.gap_at(x) } else { None });
                dock.mark_drop_target(files.then(|| dock.app_at(x)).flatten().as_deref());
            }
        });
        let weak = Rc::downgrade(self);
        motion.connect_leave(move |_| {
            if let Some(dock) = weak.upgrade() {
                dock.open_gap(None);
                dock.mark_drop_target(None);
            }
        });
        self.row.add_controller(motion);
    }

    pub(super) fn mark_drop_target(&self, target: Option<&Item>) {
        for item in self.all_items() {
            let marked = target.is_some_and(|target| target.key == item.key);
            if marked != item.button.has_css_class("drop-target") {
                if marked {
                    item.button.add_css_class("drop-target");
                } else {
                    item.button.remove_css_class("drop-target");
                }
            }
        }
    }

    fn gap_at(&self, x: f64) -> Option<gtk::Widget> {
        let carried = self
            .carried
            .borrow()
            .as_ref()
            .and_then(|(widget, _)| self.item_of(widget))
            .map(|item| item.key.clone())
            .unwrap_or_default();
        self.drop_place(x, &carried).and_then(|(_, next)| next)
    }

    /// Where app `id` dropped at `x` goes: after how many of the pinned
    /// apps, and before which icon, the plate standing for the end of the
    /// row; none past the pinned apps, where it is not pinned. Icons are
    /// taken where they would be without the gaps, so that a gap opening
    /// does not move where it is.
    pub(super) fn drop_place(&self, x: f64, id: &str) -> Option<(usize, Option<gtk::Widget>)> {
        let layout = self.lay_out(self.row.width());
        let (mut apart, mut before, mut next) = (0.0, 0, None);
        for slot in &layout.slots {
            apart += slot.gap;
            let centre = slot.x - apart + f64::from(slot.width) * slot.scale / 2.0;
            if slot.separator {
                if x > centre {
                    return None;
                }
                next.get_or_insert_with(|| slot.widget.clone());
                continue;
            }
            let Some(item) = self.item_of(&slot.widget) else {
                continue;
            };
            if item.kind != Kind::App || item.key == id {
                continue;
            }
            if item.pinned.get() && x > centre {
                before += 1;
            } else {
                next.get_or_insert_with(|| slot.widget.clone());
            }
        }
        Some((before, next.or_else(|| Some(self.plate.clone().upcast()))))
    }

    fn open_gap(self: &Rc<Self>, before: Option<gtk::Widget>) {
        if *self.gap.borrow() == before {
            return;
        }
        if let Some(closing) = self.gap.replace(before.clone()) {
            self.move_apart(&closing, false);
        }
        if let Some(opening) = before {
            // Icons growing under a pointer the drag has left behind would
            // bend the row out of shape.
            self.zoom_to(false);
            self.move_apart(&opening, true);
        }
    }

    fn move_apart(self: &Rc<Self>, widget: &gtk::Widget, opening: bool) {
        let from = self.gaps.borrow_mut().remove(widget).map_or(0.0, |gap| {
            gap.animation.pause();
            gap.shown.get()
        });
        let shown = Rc::new(Cell::new(from));
        let animation = self.animate(widget, &shown, opening);
        if !opening {
            let (weak, key) = (Rc::downgrade(self), widget.clone());
            animation.connect_done(move |_| {
                if let Some(dock) = weak.upgrade() {
                    let mut gaps = dock.gaps.borrow_mut();
                    if gaps.get(&key).is_some_and(|gap| !gap.coming) {
                        gaps.remove(&key);
                    }
                }
            });
        }
        self.gaps.borrow_mut().insert(
            widget.clone(),
            Arrival {
                shown,
                coming: opening,
                animation: animation.clone(),
            },
        );
        animation.play();
    }

    fn animate(
        self: &Rc<Self>,
        widget: &gtk::Widget,
        shown: &Rc<Cell<f64>>,
        up: bool,
    ) -> adw::TimedAnimation {
        let (value, weak) = (Rc::clone(shown), Rc::downgrade(self));
        let animation = adw::TimedAnimation::new(
            widget,
            shown.get(),
            if up { 1.0 } else { 0.0 },
            motion::at_speed(GROW_MSEC),
            adw::CallbackAnimationTarget::new(move |along| {
                value.set(along);
                if let Some(dock) = weak.upgrade() {
                    dock.row.queue_allocate();
                }
            }),
        );
        animation.set_easing(adw::Easing::EaseOutCubic);
        animation
    }

    pub(super) fn gap_before(&self, widget: &gtk::Widget) -> f64 {
        self.gaps
            .borrow()
            .get(widget)
            .map_or(0.0, |gap| gap.shown.get())
    }

    pub(super) fn carry(self: &Rc<Self>, widget: &gtk::Widget) {
        self.zoom_to(false);
        self.let_go.set(None);
        widget.set_opacity(0.0);
        let shown = Rc::new(Cell::new(1.0));
        let animation = self.animate(widget, &shown, false);
        self.carried.replace(Some((
            widget.clone(),
            Arrival {
                shown,
                coming: false,
                animation: animation.clone(),
            },
        )));
        animation.play();
    }

    pub(super) fn dragging(&self) -> bool {
        self.gap.borrow().is_some()
            || self
                .carried
                .borrow()
                .as_ref()
                .is_some_and(|(_, carried)| !carried.coming)
    }

    pub(super) fn left_in_place(&self, widget: &gtk::Widget) -> f64 {
        self.carried
            .borrow()
            .as_ref()
            .filter(|(carried, _)| carried == widget)
            .map_or(1.0, |(_, carried)| carried.shown.get())
    }

    pub(super) fn dropped(self: &Rc<Self>) {
        let carried = self
            .carried
            .borrow_mut()
            .take_if(|(widget, carried)| !carried.coming && self.item_of(widget).is_some());
        if let Some((widget, carried)) = carried {
            carried.animation.pause();
            self.land(&widget);
            self.gap.take();
            for (_, gap) in self.gaps.take() {
                gap.animation.pause();
            }
            self.row.queue_allocate();
        } else {
            self.open_gap(None);
        }
    }

    pub(super) fn put_back(self: &Rc<Self>) {
        let Some((widget, carried)) = self.carried.take() else {
            return;
        };
        carried.animation.pause();
        widget.set_opacity(1.0);
        if self.item_of(&widget).is_none() {
            // Gone from the dock: it leaves from where it was left.
            self.carried.replace(Some((
                widget,
                Arrival {
                    coming: true,
                    ..carried
                },
            )));
            return;
        }
        let animation = self.animate(&widget, &carried.shown, true);
        let (weak, key) = (Rc::downgrade(self), widget.clone());
        animation.connect_done(move |_| {
            if let Some(dock) = weak.upgrade() {
                let mut carried = dock.carried.borrow_mut();
                if carried
                    .as_ref()
                    .is_some_and(|(widget, back)| *widget == key && back.coming)
                {
                    carried.take();
                }
            }
        });
        self.carried.replace(Some((
            widget,
            Arrival {
                shown: carried.shown,
                coming: true,
                animation: animation.clone(),
            },
        )));
        animation.play();
    }

    fn land(self: &Rc<Self>, widget: &gtk::Widget) {
        widget.set_opacity(1.0);
        let Some(let_go) = self.let_go.take() else {
            return;
        };
        if let Some(landing) = self.landing.take() {
            landing.animation.pause();
        }
        let along = Rc::new(Cell::new(0.0));
        let animation = self.animate(widget, &along, true);
        animation.set_duration(motion::at_speed(LAND_MSEC));
        let weak = Rc::downgrade(self);
        animation.connect_done(move |_| {
            if let Some(dock) = weak.upgrade() {
                dock.landing.take();
            }
        });
        self.landing.replace(Some(Landing {
            widget: widget.clone(),
            let_go,
            from: Cell::new(None),
            along,
            animation: animation.clone(),
        }));
        animation.play();
    }

    pub(super) fn landing_offset(&self, slot: &Slot, y: f64) -> (f64, f64) {
        let landing = self.landing.borrow();
        let Some(landing) = landing
            .as_ref()
            .filter(|landing| landing.widget == slot.widget)
        else {
            return (0.0, 0.0);
        };
        let (x, y) = landing.from.get().unwrap_or_else(|| {
            let (width, height) = (
                f64::from(slot.width) * slot.scale,
                f64::from(slot.height) * slot.scale,
            );
            let from = (
                landing.let_go.0 - (slot.x + width / 2.0),
                landing.let_go.1 - (y + height / 2.0),
            );
            landing.from.set(Some(from));
            from
        });
        let left = 1.0 - landing.along.get();
        (x * left, y * left)
    }
}
