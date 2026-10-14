//! Touch: a finger on a client's surface reaches it as touch; on a window's
//! frame or titlebar, one finger at a time works it as the pointer would, so
//! it moves, resizes, maximizes and closes windows the same way.

use smithay::{
    backend::input::{ButtonState, InputTime},
    input::touch::{DownEvent, MotionEvent, UpEvent},
    utils::{Logical, Point, SERIAL_COUNTER},
};

use crate::{
    control::{Response, TouchAction},
    pointer::BTN_LEFT,
    render::SurfaceHit,
    state::State,
};

/// What a finger down works.
#[derive(Debug, Clone)]
pub enum Finger {
    /// A frame or titlebar, through the pointer's left button.
    Pointer,
    /// A client's surface, whose origin in the layout stays where it was
    /// when the finger came down, and where the finger is.
    Surface(SurfaceHit, Point<f64, Logical>),
    Nothing,
}

impl State {
    pub(crate) fn add_touchscreen(&mut self) {
        if self.touchscreens == 0 {
            self.seat.add_touch();
        }
        self.touchscreens += 1;
        self.reconsider_tablet_mode();
    }

    pub(crate) fn remove_touchscreen(&mut self) {
        self.touchscreens = self.touchscreens.saturating_sub(1);
        if self.touchscreens == 0 {
            self.cancel_touches();
            self.seat.remove_touch();
        }
        self.reconsider_tablet_mode();
    }

    pub(crate) fn touch_down(&mut self, id: u32, at: Point<f64, Logical>, time: InputTime) {
        self.seat_used();
        if self.touches.contains_key(&id) || self.finger_places.contains_key(&id) {
            return;
        }
        self.finger_places.insert(id, at);
        if !self.touch_gesture_down(id, at, time) {
            self.deliver_down(id, at, time);
        }
    }

    pub(crate) fn deliver_down(&mut self, id: u32, at: Point<f64, Logical>, time: InputTime) {
        let finger = self.finger_at(at);
        match &finger {
            Finger::Pointer => {
                self.pointer_moved(at, time);
                self.pointer_button(BTN_LEFT, ButtonState::Pressed, time);
            }
            Finger::Surface(hit, _) => {
                if let Some(touch) = self.seat.get_touch() {
                    let event = DownEvent {
                        slot: Some(id).into(),
                        location: at,
                        serial: SERIAL_COUNTER.next_serial(),
                        time,
                    };
                    touch.down(self, Some(hit.clone()), &event);
                }
                self.text_loupe_down(id, &hit.0, at);
            }
            Finger::Nothing => {}
        }
        self.touches.insert(id, finger);
        self.pressed_by_finger(true);
    }

    pub(crate) fn touch_moved(&mut self, id: u32, at: Point<f64, Logical>, time: InputTime) {
        self.seat_used();
        if let Some(place) = self.finger_places.get_mut(&id) {
            *place = at;
        }
        if !self.touch_gesture_moved(id, at, time) {
            self.deliver_moved(id, at, time);
        }
    }

    pub(crate) fn deliver_moved(&mut self, id: u32, at: Point<f64, Logical>, time: InputTime) {
        match self.touches.get_mut(&id) {
            Some(Finger::Pointer) => self.pointer_moved(at, time),
            Some(Finger::Surface(hit, last)) => {
                *last = at;
                let hit = hit.clone();
                self.touch_motion(id, hit.clone(), at, time);
                self.text_loupe_moved(id, &hit.0, at);
            }
            Some(Finger::Nothing) | None => {}
        }
    }

    fn touch_motion(&mut self, id: u32, hit: SurfaceHit, at: Point<f64, Logical>, time: InputTime) {
        // A finger carrying a drag is over whatever is under it now.
        let carrying = self
            .shell
            .drag_finger
            .as_mut()
            .filter(|(slot, _)| *slot == Some(id).into());
        let hit = if let Some((_, finger)) = carrying {
            *finger = at;
            self.queue_frame();
            self.surface_under(at)
        } else {
            Some(hit)
        };
        if let Some(touch) = self.seat.get_touch() {
            let event = MotionEvent {
                slot: Some(id).into(),
                location: at,
                time,
            };
            touch.motion(self, hit, &event);
        }
    }

    pub(crate) fn touch_up(&mut self, id: u32, time: InputTime) {
        self.seat_used();
        self.finger_places.remove(&id);
        if !self.touch_gesture_up(id, time) {
            self.deliver_up(id, time);
        }
    }

    pub(crate) fn deliver_up(&mut self, id: u32, time: InputTime) {
        match self.touches.remove(&id) {
            Some(Finger::Pointer) => self.pointer_button(BTN_LEFT, ButtonState::Released, time),
            Some(Finger::Surface(..)) => {
                self.text_loupe_up(id);
                if let Some(touch) = self.seat.get_touch() {
                    let event = UpEvent {
                        slot: Some(id).into(),
                        serial: SERIAL_COUNTER.next_serial(),
                        time,
                    };
                    touch.up(self, &event);
                }
            }
            Some(Finger::Nothing) | None => {}
        }
    }

    /// Takes a finger back from what it worked. Clients can only be told
    /// that all their touches were canceled, so every finger on a surface
    /// goes. The seat only cancels fingers with something new since the
    /// last frame, so each is told again where it is first.
    pub(crate) fn touch_cancelled(&mut self, id: u32) {
        if self.touch_gesture_cancelled(id) {
            self.finger_places.clear();
            return;
        }
        self.finger_places.remove(&id);
        self.withdraw_touch(id);
    }

    fn withdraw_touch(&mut self, id: u32) {
        match self.touches.get(&id) {
            Some(Finger::Pointer) => {
                self.touches.remove(&id);
                self.pointer_button(BTN_LEFT, ButtonState::Released, InputTime::now());
            }
            Some(Finger::Surface(..)) => {
                let mut lifted = Vec::new();
                self.touches.retain(|&id, finger| match finger {
                    Finger::Surface(hit, at) => {
                        lifted.push((id, hit.clone(), *at));
                        false
                    }
                    _ => true,
                });
                let time = InputTime::now();
                for (id, hit, at) in lifted {
                    self.touch_motion(id, hit, at, time);
                    self.text_loupe_up(id);
                }
                if let Some(touch) = self.seat.get_touch() {
                    touch.cancel(self);
                }
            }
            Some(Finger::Nothing) => {
                self.touches.remove(&id);
            }
            None => {}
        }
    }

    pub(crate) fn touch_frame(&mut self) {
        if let Some(touch) = self.seat.get_touch() {
            touch.frame(self);
        }
    }

    pub(crate) fn inject_touch(&mut self, action: TouchAction) -> Response {
        if self.touchscreens == 0 {
            return Response::error("there is no touchscreen");
        }
        let time = InputTime::now();
        match action {
            TouchAction::Down { finger, x, y } => self.touch_down(finger, (x, y).into(), time),
            TouchAction::Move { finger, x, y } => self.touch_moved(finger, (x, y).into(), time),
            TouchAction::Up { finger } => self.touch_up(finger, time),
            TouchAction::Cancel { finger } => self.touch_cancelled(finger),
        }
        self.touch_frame();
        Response::Done
    }

    pub(crate) fn cancel_touches(&mut self) {
        let held = self.finger_places.keys().copied().collect::<Vec<_>>();
        if let Some(&id) = held.first() {
            self.touch_gesture_cancelled(id);
        }
        self.finger_places.clear();
        self.withdraw_touches();
    }

    pub(crate) fn withdraw_touches(&mut self) {
        let ids: Vec<u32> = self.touches.keys().copied().collect();
        for id in ids {
            self.withdraw_touch(id);
        }
    }

    pub(crate) fn finger_at(&mut self, at: Point<f64, Logical>) -> Finger {
        if self.locked() {
            if let Some((_, hit)) = self.keyboard_over_lock_under(at) {
                return Finger::Surface(hit, at);
            }
            let hit = self.lock_surface_under(at);
            if hit.is_some() {
                self.press_lock(at);
            }
            return hit.map_or(Finger::Nothing, |hit| Finger::Surface(hit, at));
        }
        if let Some(hit) = self.shell.method_popup_under(at) {
            return Finger::Surface(hit, at);
        }
        if let Some((layer, hit)) = self.layer_above(at) {
            self.press_layer(&layer);
            return Finger::Surface(hit, at);
        }
        if self.overview_active() {
            return self.pointer_finger();
        }
        if self.resize_target_at(at).is_some() {
            return self.pointer_finger();
        }
        match self.window_under(at) {
            Some((_, None)) => self.pointer_finger(),
            Some((id, Some(hit))) => {
                self.focus(Some(id));
                if self.shell.modal_child(id).is_some() {
                    Finger::Nothing
                } else {
                    Finger::Surface(hit, at)
                }
            }
            None => match self.layer_below(at) {
                Some((layer, hit)) => {
                    self.press_layer(&layer);
                    Finger::Surface(hit, at)
                }
                None => Finger::Nothing,
            },
        }
    }

    fn pointer_finger(&self) -> Finger {
        let held = self
            .seat
            .get_pointer()
            .is_some_and(|pointer| pointer.is_grabbed())
            || self.pressed_button.is_some()
            || self
                .touches
                .values()
                .any(|finger| matches!(finger, Finger::Pointer));
        if held {
            Finger::Nothing
        } else {
            Finger::Pointer
        }
    }
}
