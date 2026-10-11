//! Icons making room while an app is dragged along the dock: an icon taken
//! up gives up its place, and the others move apart where it would drop.

use std::{cell::Cell, rc::Rc};

use adw::prelude::*;
use gtk::gdk;

use super::{
    Arrival, Dock, Landing, Slot,
    items::{Item, Kind},
    laid_out_anew,
};
use crate::motion::{self, Spring, Sprung};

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
                let app = has(String::static_type()) && !files && !names_no_app(motion.drop());
                let gap = if app && !dock.over_trash(x) {
                    dock.gap_at(x)
                } else {
                    None
                };
                // Over its own place, an icon taken up keeps it rather than
                // giving it up for a gap beside it.
                let home = dock.at_home(gap.as_ref());
                dock.keep_place(home);
                dock.open_gap(gap.filter(|_| !home));
                dock.mark_drop_target(files.then(|| dock.app_at(x)).flatten().as_deref());
            }
        });
        let weak = Rc::downgrade(self);
        motion.connect_leave(move |_| {
            if let Some(dock) = weak.upgrade() {
                dock.keep_place(false);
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

    /// Whether a gap before `gap` is where the icon taken up was: before the
    /// icon after it, or none, past the pinned apps, for one not pinned.
    fn at_home(&self, gap: Option<&gtk::Widget>) -> bool {
        let carried = self.carried.borrow();
        let Some(item) = carried
            .as_ref()
            .filter(|(_, carried)| !carried.coming)
            .and_then(|(widget, _)| self.item_of(widget))
        else {
            return false;
        };
        if !item.pinned.get() {
            return gap.is_none();
        }
        let widget: &gtk::Widget = item.button.upcast_ref();
        let after_apps = self.after_apps();
        let after = self
            .row
            .children()
            .into_iter()
            .skip_while(|child| child != widget)
            .skip(1)
            .filter(WidgetExt::should_layout)
            .find(|child| {
                *child == after_apps
                    || self
                        .item_of(child)
                        .is_some_and(|item| item.kind == Kind::App)
            });
        gap == Some(&after.unwrap_or(after_apps))
    }

    pub(super) fn after_apps(&self) -> gtk::Widget {
        let end = self.apps_end.borrow().clone();
        std::iter::successors(end.and_then(|end| end.next_sibling()), |widget| {
            widget.next_sibling()
        })
        .find(|widget| {
            widget.should_layout()
                && self
                    .arrivals
                    .borrow()
                    .get(widget)
                    .is_none_or(|arrival| arrival.coming)
                && !self
                    .item_of(widget)
                    .is_some_and(|item| item.kind == Kind::App)
        })
        .unwrap_or_else(|| self.plate.clone().upcast())
    }

    fn keep_place(&self, kept: bool) {
        if self.keeps_place.replace(kept) == kept {
            return;
        }
        if let Some((_, carried)) = self
            .carried
            .borrow()
            .as_ref()
            .filter(|(_, carried)| !carried.coming)
        {
            shift(&carried.shown, kept, || ());
        }
    }

    /// Where app `id` dropped at `x` goes: after how many of the pinned
    /// apps, and before which icon, the plate standing for the end of the
    /// row. Past the apps, anywhere on the dock, it goes after the pinned
    /// ones, but for a running app not pinned, which keeps its place there
    /// and gets none. Icons are taken where they would be without the gaps,
    /// so that a gap opening does not move where it is. Nowhere without the
    /// apps on the dock.
    pub(super) fn drop_place(&self, x: f64, id: &str) -> Option<(usize, Option<gtk::Widget>)> {
        if !self.has_applet("apps") {
            return None;
        }
        let layout = self.lay_out(self.row.width());
        let after_apps = self.after_apps();
        let (mut apart, mut before, mut next) = (0.0, 0, None);
        for slot in &layout.slots {
            apart += slot.gap;
            let centre = slot.x - apart + f64::from(slot.width) * slot.scale / 2.0;
            if slot.widget == after_apps {
                next.get_or_insert_with(|| slot.widget.clone());
                if x > centre {
                    let unpinned = self
                        .all_items()
                        .iter()
                        .any(|item| item.key == id && item.kind == Kind::App && !item.pinned.get());
                    return (!unpinned).then_some((before, next));
                }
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
        Some((before, Some(next.unwrap_or(after_apps))))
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
        let shown = {
            let mut gaps = self.gaps.borrow_mut();
            let gap = gaps.entry(widget.clone()).or_insert_with(|| Arrival {
                shown: laid_out_anew(&self.row, widget),
                coming: opening,
            });
            gap.coming = opening;
            gap.shown.clone()
        };
        let (weak, key) = (Rc::downgrade(self), widget.clone());
        shift(&shown, opening, move || {
            if let Some(dock) = weak.upgrade()
                && !opening
            {
                dock.gaps.borrow_mut().remove(&key);
            }
        });
    }

    pub(super) fn gap_before(&self, widget: &gtk::Widget) -> f64 {
        self.gaps
            .borrow()
            .get(widget)
            .map_or(0.0, |gap| gap.shown.value())
    }

    pub(super) fn carry(self: &Rc<Self>, widget: &gtk::Widget) {
        self.zoom_to(false);
        self.let_go.set(None);
        widget.set_opacity(0.0);
        let shown = laid_out_anew(&self.row, widget);
        shown.set(1.0);
        self.keeps_place.set(true);
        self.carried.replace(Some((
            widget.clone(),
            Arrival {
                shown,
                coming: false,
            },
        )));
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
            .map_or(1.0, |(_, carried)| carried.shown.value())
    }

    pub(super) fn dropped(self: &Rc<Self>) {
        let carried = self
            .carried
            .borrow_mut()
            .take_if(|(widget, carried)| !carried.coming && self.item_of(widget).is_some());
        if let Some((widget, carried)) = carried {
            carried.shown.stop();
            self.land(&widget);
            self.gap.take();
            for (_, gap) in self.gaps.take() {
                gap.shown.stop();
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
        widget.set_opacity(1.0);
        if self.item_of(&widget).is_none() {
            // Gone from the dock: it leaves from where it was left.
            carried.shown.stop();
            self.carried.replace(Some((
                widget,
                Arrival {
                    coming: true,
                    ..carried
                },
            )));
            return;
        }
        let shown = carried.shown.clone();
        self.carried.replace(Some((
            widget.clone(),
            Arrival {
                coming: true,
                ..carried
            },
        )));
        let weak = Rc::downgrade(self);
        shift(&shown, true, move || {
            if let Some(dock) = weak.upgrade() {
                dock.carried
                    .borrow_mut()
                    .take_if(|(back, carried)| *back == widget && carried.coming);
            }
        });
    }

    fn land(self: &Rc<Self>, widget: &gtk::Widget) {
        widget.set_opacity(1.0);
        let Some(let_go) = self.let_go.take() else {
            return;
        };
        if let Some(landing) = self.landing.take() {
            landing.along.stop();
        }
        let along = laid_out_anew(&self.row, widget);
        self.landing.replace(Some(Landing {
            widget: widget.clone(),
            let_go,
            from: Cell::new(None),
            along: along.clone(),
        }));
        let weak = Rc::downgrade(self);
        shift(&along, true, move || {
            if let Some(dock) = weak.upgrade() {
                dock.landing.take();
            }
        });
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
        let left = 1.0 - landing.along.value();
        (x * left, y * left)
    }
}

fn shift(shown: &Sprung, up: bool, done: impl FnOnce() + 'static) {
    shown.to(
        if up { 1.0 } else { 0.0 },
        motion::travelling(Spring::SWIFT),
        done,
    );
}

fn names_no_app(drop: Option<gdk::Drop>) -> bool {
    drop.and_then(|drop| drop.drag())
        .and_then(|drag| drag.content().value(String::static_type()).ok())
        .and_then(|value| value.get::<String>().ok())
        .is_some_and(|key| gio_unix::DesktopAppInfo::new(&key).is_none())
}
