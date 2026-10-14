//! Presses on the keys, read on the grid for fingers and the pointer alike:
//! the key a finger came down on types as it lifts, however far it drifted
//! meanwhile, and another finger coming down types it at once, as thumbs
//! roll from key to key. Moved across the keys, a finger swipes instead.
//! Held on a letter, it offers the letter's accents, and slid onto one and
//! lifted types it; lifted where it was, the accents stay to be tapped, but
//! for a letter's digit, which is offered first and typed. Held on shift or
//! a modifier, it holds that for the keys other fingers type.

use std::{rc::Rc, time::Duration};

use adw::prelude::*;
use gtk::gdk;
use meridian_glass::{Corners, Glass, Tier};
use meridian_typing::{Key as Pressed, Modifiers, Named};

use super::{Keys, holds, mark};
use crate::layout::Action;

/// Two taps on shift this close together keep it on.
pub const DOUBLE_TAP: Duration = Duration::from_millis(400);
/// Backspace held deletes again after this, then every `REPEAT`.
pub const REPEAT_DELAY: Duration = Duration::from_millis(400);
pub const REPEAT: Duration = Duration::from_millis(60);
const LONG_PRESS: Duration = Duration::from_millis(400);
const SWIPE_DOWN: f64 = 60.0;
const CURSOR_STEP: f64 = 16.0;
const NEAR: f64 = 8.0;

/// A finger, or the pointer's button, down on the keys.
pub struct Press {
    sequence: Option<gdk::EventSequence>,
    key: Option<usize>,
    from: (f64, f64),
    moved: i32,
    done: bool,
    held: Option<glib::SourceId>,
    offering: bool,
}

/// The accents a letter held offers, over it.
pub struct Offered {
    popover: gtk::Popover,
    choices: Vec<(gtk::Button, String)>,
    picked: Option<usize>,
    first: Option<usize>,
}

impl Press {
    fn forget_holding(&mut self) {
        if let Some(source) = self.held.take() {
            source.remove();
        }
    }
}

impl Keys {
    pub(super) fn follows_fingers(self: &Rc<Self>) {
        let fingers = gtk::EventControllerLegacy::new();
        fingers.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        fingers.connect_event(move |_, event| {
            let Some(keys) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            if keys.finger(event) {
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        self.grid.add_controller(fingers);
    }

    fn finger(self: &Rc<Self>, event: &gdk::Event) -> bool {
        let Some(at) = event.position() else {
            return false;
        };
        let touch = |event: &gdk::Event| Some(event.event_sequence());
        match event.event_type() {
            gdk::EventType::TouchBegin => self.begin(touch(event), at),
            gdk::EventType::ButtonPress if primary(event) => self.begin(None, at),
            gdk::EventType::TouchUpdate => self.moved(touch(event).as_ref(), at),
            gdk::EventType::MotionNotify => self.moved(None, at),
            gdk::EventType::TouchEnd => self.end(touch(event).as_ref(), false),
            gdk::EventType::ButtonRelease if primary(event) => self.end(None, false),
            gdk::EventType::TouchCancel => self.end(touch(event).as_ref(), true),
            _ => return false,
        }
        true
    }

    fn begin(self: &Rc<Self>, sequence: Option<gdk::EventSequence>, at: (f64, f64)) {
        // A finger down beside the accents only puts them away.
        if self.put_accents_away() {
            return;
        }
        // The keys under the other fingers type now, before this one's,
        // but for shift and the modifiers, which go on holding.
        let rolled: Vec<(usize, i32)> = self
            .presses
            .borrow_mut()
            .iter_mut()
            .filter(|press| !press.done && !self.holds(press.key))
            .filter_map(|press| {
                press.done = true;
                press.forget_holding();
                Some((press.key?, press.moved))
            })
            .collect();
        for (key, moved) in rolled {
            self.let_go_of_key(key);
            self.type_key(key, moved);
        }
        let key = self.key_at(at);
        let mut press = Press {
            sequence: sequence.clone(),
            key,
            from: at,
            moved: 0,
            done: false,
            held: None,
            offering: false,
        };
        if let Some(index) = key {
            let action = self.placed.borrow()[index].key.action.clone();
            self.press_key(index, matches!(action, Action::Text { .. }));
            if action == Action::Backspace {
                press.done = true;
                self.start_deleting();
            } else if !self.placed.borrow()[index].key.offers().is_empty() {
                let weak = Rc::downgrade(self);
                press.held = Some(glib::timeout_add_local_once(LONG_PRESS, move || {
                    if let Some(keys) = weak.upgrade() {
                        keys.held_long(sequence.as_ref());
                    }
                }));
            }
        }
        self.presses.borrow_mut().push(press);
        if self.holds(key) {
            self.relabel();
        }
    }

    fn moved(self: &Rc<Self>, sequence: Option<&gdk::EventSequence>, at: (f64, f64)) {
        let mut presses = self.presses.borrow_mut();
        // A swipe is one finger's.
        let [press] = presses.as_mut_slice() else {
            return;
        };
        if press.sequence.as_ref() != sequence {
            return;
        }
        if press.offering {
            let from = press.from;
            drop(presses);
            self.slide_over_accents(from, at);
            return;
        }
        if press.done {
            return;
        }
        let (dx, dy) = (at.0 - press.from.0, at.1 - press.from.1);
        if dx.hypot(dy) > NEAR {
            press.forget_holding();
        }
        let on_space = press
            .key
            .is_some_and(|key| self.placed.borrow()[key].key.action == Action::Space);
        if on_space {
            let steps = (dx / CURSOR_STEP).trunc() as i32;
            while press.moved != steps {
                let (named, step) = if press.moved < steps {
                    (Named::Right, 1)
                } else {
                    (Named::Left, -1)
                };
                self.seat.press(Pressed::Named(named), Modifiers::NONE);
                press.moved += step;
            }
            return;
        }
        let swiped_down = dy > SWIPE_DOWN && dy > 2.0 * dx.abs();
        let swiped_left = -dx > f64::from(self.grid.width()) / 3.0 && dx.abs() > 2.0 * dy.abs();
        if !swiped_down && !swiped_left {
            return;
        }
        press.done = true;
        press.forget_holding();
        let key = press.key;
        drop(presses);
        if let Some(key) = key {
            self.let_go_of_key(key);
        }
        if swiped_down {
            meridian_face::tell_meridian("on-screen-keyboard off");
        } else {
            self.seat
                .press(Pressed::Named(Named::BackSpace), Modifiers::CONTROL);
        }
    }

    fn end(self: &Rc<Self>, sequence: Option<&gdk::EventSequence>, cancelled: bool) {
        let press = {
            let mut presses = self.presses.borrow_mut();
            let Some(at) = presses
                .iter()
                .position(|press| press.sequence.as_ref() == sequence)
            else {
                return;
            };
            presses.remove(at)
        };
        let Press {
            key,
            moved,
            done,
            mut held,
            offering,
            ..
        } = press;
        if let Some(source) = held.take() {
            source.remove();
        }
        if offering {
            if cancelled {
                self.put_accents_away();
            } else {
                self.type_picked_accent();
            }
            return;
        }
        let Some(key) = key else {
            return;
        };
        self.let_go_of_key(key);
        if self.placed.borrow()[key].key.action == Action::Backspace {
            self.stop_repeating();
        }
        if !cancelled && !done {
            self.type_key(key, moved);
        }
        if self.holds(Some(key)) {
            self.relabel();
        }
    }

    fn holds(&self, key: Option<usize>) -> bool {
        key.and_then(|key| {
            self.placed
                .borrow()
                .get(key)
                .map(|placed| holds(&placed.key.action))
        })
        .unwrap_or(false)
    }

    pub(super) fn held_down(&self) -> Vec<Action> {
        let placed = self.placed.borrow();
        self.presses
            .borrow()
            .iter()
            .filter_map(|press| placed.get(press.key?))
            .map(|placed| placed.key.action.clone())
            .filter(holds)
            .collect()
    }

    pub(super) fn use_held_down(&self) {
        let placed = self.placed.borrow();
        for press in self.presses.borrow_mut().iter_mut() {
            if press
                .key
                .and_then(|key| placed.get(key))
                .is_some_and(|placed| holds(&placed.key.action))
            {
                press.done = true;
            }
        }
    }

    fn type_key(self: &Rc<Self>, key: usize, moved: i32) {
        let Some(action) = self
            .placed
            .borrow()
            .get(key)
            .map(|placed| placed.key.action.clone())
        else {
            return;
        };
        if action == Action::Space && moved != 0 {
            return;
        }
        self.act(&action);
    }

    pub(super) fn let_go_of_presses(&self) {
        for mut press in self.presses.take() {
            press.forget_holding();
        }
        self.put_accents_away();
        self.previewed.set(None);
        self.preview_card.popdown();
    }

    fn key_at(&self, at: (f64, f64)) -> Option<usize> {
        let (dx, dy) = self.window.surface_transform();
        let point = self.window.compute_point(
            &self.grid,
            &gtk::graphene::Point::new((at.0 - dx) as f32, (at.1 - dy) as f32),
        )?;
        let (x, y) = (f64::from(point.x()), f64::from(point.y()));
        self.placed
            .borrow()
            .iter()
            .enumerate()
            .filter_map(|(index, placed)| {
                let bounds = placed.button.compute_bounds(&self.grid)?;
                let (left, top) = (f64::from(bounds.x()), f64::from(bounds.y()));
                let (right, bottom) = (
                    left + f64::from(bounds.width()),
                    top + f64::from(bounds.height()),
                );
                let away_x = (left - x).max(x - right).max(0.0);
                let away_y = (top - y).max(y - bottom).max(0.0);
                Some((index, away_x.hypot(away_y)))
            })
            .filter(|&(_, away)| away <= NEAR)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(index, _)| index)
    }

    fn press_key(&self, key: usize, previewed: bool) {
        let placed = self.placed.borrow();
        let Some(placed) = placed.get(key) else {
            return;
        };
        mark(&placed.button, "pressed", true);
        if !previewed {
            return;
        }
        let Some(bounds) = placed.button.compute_bounds(&self.plate) else {
            return;
        };
        // As wide as the key and a little more, as tall as it again, its
        // bottom half way down the key: above the finger pressing it.
        let (width, height) = (f64::from(bounds.width()), f64::from(bounds.height()));
        self.preview.set_label(&placed.text());
        self.preview.set_size_request(
            (width * 1.25).max(48.0).round() as i32,
            (height * 1.4).round() as i32,
        );
        self.preview_card
            .set_pointing_to(Some(&super::rectangle(&bounds)));
        self.preview_card
            .set_offset(0, (height / 2.0).round() as i32);
        self.previewed.set(Some(key));
        self.preview_card.popup();
    }

    fn let_go_of_key(&self, key: usize) {
        if let Some(placed) = self.placed.borrow().get(key) {
            mark(&placed.button, "pressed", false);
        }
        if self.previewed.get() == Some(key) {
            self.previewed.set(None);
            self.preview_card.popdown();
        }
    }

    fn held_long(self: &Rc<Self>, sequence: Option<&gdk::EventSequence>) {
        let key = {
            let mut presses = self.presses.borrow_mut();
            let Some(press) = presses
                .iter_mut()
                .find(|press| press.sequence.as_ref() == sequence && !press.done)
            else {
                return;
            };
            press.held = None;
            press.done = true;
            press.offering = true;
            press.key
        };
        let Some(key) = key else {
            return;
        };
        self.let_go_of_key(key);
        let Some((offers, digit, bounds)) = self.placed.borrow().get(key).and_then(|placed| {
            Some((
                placed.key.offers(),
                placed.key.digit.is_some(),
                placed.button.compute_bounds(&self.grid)?,
            ))
        }) else {
            return;
        };
        let row = gtk::Box::builder()
            .css_classes(["accents", "keyboard-card-face"])
            .build();
        // Taking no grab, which would end the finger still holding the
        // letter; the keys put it away as another finger comes down.
        let popover = gtk::Popover::builder()
            .child(&row)
            .has_arrow(false)
            .autohide(false)
            .position(gtk::PositionType::Top)
            .pointing_to(&super::rectangle(&bounds))
            .css_classes(["accents", "keyboard-card"])
            .build();
        popover.set_parent(&self.grid);
        let upper = self.upper();
        let mut choices = Vec::new();
        for accent in offers {
            let text = if upper {
                accent.to_uppercase()
            } else {
                accent.to_owned()
            };
            let choice = gtk::Button::builder()
                .label(&text)
                .css_classes(["key"])
                .focusable(false)
                .build();
            let (weak, tapped) = (Rc::downgrade(self), text.clone());
            choice.connect_clicked(move |_| {
                if let Some(keys) = weak.upgrade() {
                    keys.put_accents_away();
                    keys.type_text(&tapped);
                }
            });
            row.append(&choice);
            choices.push((choice, text));
        }
        let weak = Rc::downgrade(self);
        popover.connect_closed(move |popover| {
            popover.unparent();
            // Closed with the keys, as their page turns.
            if let Some(keys) = weak.upgrade() {
                let mut offered = keys.offered.borrow_mut();
                if offered
                    .as_ref()
                    .is_some_and(|offered| offered.popover == *popover)
                {
                    offered.take();
                }
            }
        });
        self.put_accents_away();
        popover.popup();
        Glass::shared().make(&row, Corners::Radius(16), Tier::Menu);
        let first = digit.then_some(0);
        if let Some((choice, _)) = first.and_then(|first| choices.get(first)) {
            mark(choice, "pressed", true);
        }
        self.offered.replace(Some(Offered {
            popover,
            choices,
            picked: first,
            first,
        }));
    }

    fn slide_over_accents(&self, from: (f64, f64), at: (f64, f64)) {
        let mut offered = self.offered.borrow_mut();
        let Some(offered) = offered.as_mut() else {
            return;
        };
        let slid = (at.0 - from.0).hypot(at.1 - from.1) > NEAR;
        let picked = if slid {
            offered.choice_at(at)
        } else {
            offered.first
        };
        if picked == offered.picked {
            return;
        }
        for (index, (choice, _)) in offered.choices.iter().enumerate() {
            mark(choice, "pressed", Some(index) == picked);
        }
        offered.picked = picked;
    }

    fn type_picked_accent(self: &Rc<Self>) {
        let text = self.offered.borrow().as_ref().and_then(|offered| {
            let (_, text) = offered.choices.get(offered.picked?)?;
            Some(text.clone())
        });
        if let Some(text) = text {
            self.put_accents_away();
            self.type_text(&text);
        }
    }

    pub(super) fn put_accents_away(&self) -> bool {
        let Some(offered) = self.offered.take() else {
            return false;
        };
        offered.popover.popdown();
        true
    }
}

impl Offered {
    fn choice_at(&self, at: (f64, f64)) -> Option<usize> {
        let popup = self
            .popover
            .native()?
            .surface()?
            .downcast::<gdk::Popup>()
            .ok()?;
        let (dx, dy) = self.popover.surface_transform();
        let left = f64::from(popup.position_x()) + dx;
        let top = f64::from(popup.position_y()) + dy;
        self.choices
            .iter()
            .enumerate()
            .filter_map(|(index, (choice, _))| {
                let bounds = choice.compute_bounds(&self.popover)?;
                let bottom = top + f64::from(bounds.y() + bounds.height());
                if at.1 > bottom + f64::from(bounds.height()) {
                    return None;
                }
                let from = left + f64::from(bounds.x());
                let to = from + f64::from(bounds.width());
                Some((index, (from - at.0).max(at.0 - to).max(0.0)))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(index, _)| index)
    }
}

fn primary(event: &gdk::Event) -> bool {
    event
        .downcast_ref::<gdk::ButtonEvent>()
        .is_some_and(|button| button.button() == gdk::BUTTON_PRIMARY)
}
