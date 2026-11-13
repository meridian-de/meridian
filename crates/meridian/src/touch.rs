//! Touch: a finger on a client's surface reaches it as touch; on a window's
//! frame or titlebar, one finger at a time works it as the pointer would, so
//! it moves, resizes, maximizes and closes windows the same way. On the
//! surface of a client that takes no touch, a finger works the pointer as
//! on a phone: a tap clicks, a drag scrolls, and held still first, a drag
//! holds the button, to select or carry.

use std::time::Duration;

use calloop::{
    RegistrationToken,
    timer::{TimeoutAction, Timer},
};

use crate::{
    control::{Response, TouchAction},
    geometry::{Logical, Point},
    pointer::BTN_LEFT,
    render::SurfaceHit,
    seat::events::{Axis, AxisFrame, AxisRelativeDirection, AxisSource, ButtonState, InputTime},
    state::State,
};

/// How long a finger stays still to hold the button, and how far it goes
/// before it scrolls instead, as GTK has them.
const LONG_PRESS: Duration = Duration::from_millis(500);
pub(crate) const NEAR: f64 = 8.0;

/// What a finger down works.
#[derive(Debug, Clone)]
pub enum Finger {
    /// A frame or titlebar, through the pointer's left button.
    Pointer,
    /// A client's surface that takes no touch, through the pointer.
    Untouched(Untouched),
    /// A client's surface, whose origin in the layout stays where it was
    /// when the finger came down, and where the finger is.
    Surface(SurfaceHit, Point<f64, Logical>),
    Nothing,
}

/// A finger working the pointer on a client that takes no touch: where it
/// came down and was last, and what it does so far.
#[derive(Debug, Clone)]
pub struct Untouched {
    from: Point<f64, Logical>,
    last: Point<f64, Logical>,
    doing: Doing,
    long_press: Option<RegistrationToken>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Doing {
    Resting,
    Scrolling,
    Holding,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Pressing {
    Finger,
    Pen,
}

impl State {
    pub(crate) fn add_touchscreen(&mut self) {
        if self.touchscreens == 0 {
            self.seat.set_touch(true);
        }
        self.touchscreens += 1;
    }

    pub(crate) fn remove_touchscreen(&mut self) {
        self.touchscreens = self.touchscreens.saturating_sub(1);
        if self.touchscreens == 0 {
            self.cancel_touches();
            self.seat.set_touch(false);
        }
    }

    pub(crate) fn touch_down(&mut self, id: u32, at: Point<f64, Logical>, time: InputTime) {
        if self.dark_touch_down(id, at, time) {
            return;
        }
        self.seat_used();
        self.rest_pointer();
        self.backend.log_event(
            "input",
            format_args!("touch down id={id} x={:.1} y={:.1}", at.x, at.y),
        );
        if self.touches.contains_key(&id) || self.finger_places.contains_key(&id) {
            return;
        }
        self.put_pointer_away(time);
        self.finger_places.insert(id, at);
        if self.touch_gesture_down(id, at, time) {
            self.pressed_by_finger(None);
        } else {
            self.deliver_down(id, at, time);
        }
    }

    pub(crate) fn deliver_down(&mut self, id: u32, at: Point<f64, Logical>, time: InputTime) {
        let mut finger = if self.close_menus_elsewhere(at, time) {
            Finger::Nothing
        } else {
            self.finger_at(at)
        };
        match &finger {
            Finger::Pointer => {
                // Its press is known as a finger's, which reaches further.
                self.touches.insert(id, Finger::Pointer);
                self.take_pointer_for_finger();
                self.pointer_moved(at, time);
                self.pointer_button(BTN_LEFT, ButtonState::Pressed, time);
            }
            Finger::Untouched(_) => {
                self.take_pointer_for_finger();
                self.pointer_moved(at, time);
            }
            Finger::Surface(hit, _) => {
                self.touch_down_on(id, hit.clone(), at, time);
                self.text_loupe_down(id, &hit.0, at);
            }
            Finger::Nothing => {}
        }
        let reached = match &finger {
            Finger::Surface(hit, _) => Some(hit.0.clone()),
            Finger::Untouched(_) => self.seat.pointer.focus_hit().map(|hit| hit.0.clone()),
            Finger::Pointer | Finger::Nothing => None,
        };
        if let Finger::Untouched(untouched) = &mut finger {
            untouched.long_press = self
                .loop_handle
                .insert_source(Timer::from_duration(LONG_PRESS), move |_, (), state| {
                    state.held_long(id);
                    TimeoutAction::Drop
                })
                .ok();
        }
        self.touches.insert(id, finger);
        self.pressed_by_finger(reached.as_ref());
    }

    pub(crate) fn touch_moved(&mut self, id: u32, at: Point<f64, Logical>, time: InputTime) {
        if self.dark_touch_moved(id, at) {
            return;
        }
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
            Some(Finger::Untouched(untouched)) => {
                let (from, last) = (untouched.from, untouched.last);
                untouched.last = at;
                match untouched.doing {
                    Doing::Resting if (at.x - from.x).hypot(at.y - from.y) > NEAR => {
                        untouched.doing = Doing::Scrolling;
                        if let Some(token) = untouched.long_press.take() {
                            self.loop_handle.remove(token);
                        }
                        self.finger_scrolled(last - at, false, time);
                    }
                    Doing::Resting => {}
                    Doing::Scrolling => self.finger_scrolled(last - at, false, time),
                    Doing::Holding => self.pointer_moved(at, time),
                }
            }
            Some(Finger::Surface(hit, last)) => {
                *last = at;
                let surface = hit.0.clone();
                self.touch_motion(id, at, time);
                self.text_loupe_moved(id, &surface, at);
            }
            Some(Finger::Nothing) | None => {}
        }
    }

    fn touch_motion(&mut self, id: u32, at: Point<f64, Logical>, time: InputTime) {
        // The icon of a drag a finger carries follows it.
        if let Some((_, finger)) = self
            .shell
            .drag_finger
            .as_mut()
            .filter(|(slot, _)| *slot == id)
        {
            *finger = at;
            self.queue_frame();
        }
        self.touch_motion_of(id, at, time);
    }

    pub(crate) fn touch_up(&mut self, id: u32, time: InputTime) {
        if self.dark_touch_up(id, time) {
            return;
        }
        self.seat_used();
        self.backend
            .log_event("input", format_args!("touch up id={id}"));
        self.finger_places.remove(&id);
        if !self.touch_gesture_up(id, time) {
            self.deliver_up(id, time);
        }
    }

    pub(crate) fn deliver_up(&mut self, id: u32, time: InputTime) {
        match self.touches.remove(&id) {
            Some(Finger::Pointer) => {
                self.pointer_button(BTN_LEFT, ButtonState::Released, time);
                self.put_pointer_away(time);
            }
            Some(Finger::Untouched(untouched)) => {
                self.untouched_lifted(untouched, time);
                self.put_pointer_away(time);
            }
            Some(Finger::Surface(..)) => {
                self.text_loupe_up(id);
                self.touch_up_of(id, time);
            }
            Some(Finger::Nothing) | None => {}
        }
    }

    /// Takes a finger back from what it worked. Clients can only be told
    /// that all their touches were canceled, so every finger on a surface
    /// goes.
    pub(crate) fn touch_cancelled(&mut self, id: u32) {
        if self.dark_touch_cancelled(id) {
            return;
        }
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
                self.overview_press_withdrawn();
                self.pointer_button(BTN_LEFT, ButtonState::Released, InputTime::now());
                self.put_pointer_away(InputTime::now());
            }
            Some(Finger::Untouched(_)) => {
                if let Some(Finger::Untouched(mut untouched)) = self.touches.remove(&id) {
                    // Taken back, a tap is no click.
                    if untouched.doing == Doing::Resting {
                        untouched.doing = Doing::Scrolling;
                    }
                    self.untouched_lifted(untouched, InputTime::now());
                    self.put_pointer_away(InputTime::now());
                }
            }
            Some(Finger::Surface(..)) => {
                let mut lifted = Vec::new();
                self.touches.retain(|&id, finger| {
                    let on_surface = matches!(finger, Finger::Surface(..));
                    if on_surface {
                        lifted.push(id);
                    }
                    !on_surface
                });
                for id in lifted {
                    self.text_loupe_up(id);
                }
                self.touch_cancel_all();
            }
            Some(Finger::Nothing) => {
                self.touches.remove(&id);
            }
            None => {}
        }
    }

    pub(crate) fn touch_frame(&mut self) {
        self.touch_frame_end();
    }

    pub(crate) fn inject_touch(&mut self, action: TouchAction, ago: Duration) -> Response {
        if self.touchscreens == 0 {
            return Response::error("there is no touchscreen");
        }
        let micros = u64::try_from(ago.as_micros()).unwrap_or(u64::MAX);
        let time = InputTime::from_micros(InputTime::now().micros().saturating_sub(micros));
        match action {
            TouchAction::Down { finger, x, y } => self.touch_down(finger, (x, y).into(), time),
            TouchAction::Move { finger, x, y } => self.touch_moved(finger, (x, y).into(), time),
            TouchAction::Up { finger } => self.touch_up(finger, time),
            TouchAction::Cancel { finger } => self.touch_cancelled(finger),
        }
        self.touch_frame();
        Response::Done
    }

    fn held_long(&mut self, id: u32) {
        let Some(Finger::Untouched(untouched)) = self.touches.get_mut(&id) else {
            return;
        };
        untouched.long_press = None;
        if untouched.doing == Doing::Resting {
            untouched.doing = Doing::Holding;
            self.pointer_button(BTN_LEFT, ButtonState::Pressed, InputTime::now());
        }
    }

    fn untouched_lifted(&mut self, mut untouched: Untouched, time: InputTime) {
        if let Some(token) = untouched.long_press.take() {
            self.loop_handle.remove(token);
        }
        match untouched.doing {
            Doing::Resting => {
                self.pointer_button(BTN_LEFT, ButtonState::Pressed, time);
                self.pointer_button(BTN_LEFT, ButtonState::Released, time);
            }
            Doing::Scrolling => self.finger_scrolled(Point::from((0.0, 0.0)), true, time),
            Doing::Holding => self.pointer_button(BTN_LEFT, ButtonState::Released, time),
        }
    }

    fn finger_scrolled(&mut self, by: Point<f64, Logical>, lifted: bool, time: InputTime) {
        let mut frame = AxisFrame::new(time).source(AxisSource::Finger);
        for (axis, value) in [(Axis::Horizontal, by.x), (Axis::Vertical, by.y)] {
            frame = frame
                .value(axis, value)
                .relative_direction(axis, AxisRelativeDirection::Inverted);
            if lifted {
                frame = frame.stop(axis);
            }
        }
        self.pointer_axis(frame);
        self.pointer_frame();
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
        self.pressed_at(at, Pressing::Finger)
    }

    pub(crate) fn pressed_at(&mut self, at: Point<f64, Logical>, by: Pressing) -> Finger {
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
        if self.press_rotate_button(at) {
            return Finger::Nothing;
        }
        if let Some((layer, hit)) = self.layer_above(at) {
            self.press_layer(&layer);
            return self.surface_finger(hit, at, by);
        }
        if self.overview_active() {
            return self.pointer_finger();
        }
        if self.press_lost_stream(at) {
            return Finger::Nothing;
        }
        if self
            .resize_target_at(at, crate::pointer::FINGER_BORDER)
            .is_some()
        {
            return self.pointer_finger();
        }
        match self.window_under(at) {
            Some((_, None)) => self.pointer_finger(),
            Some((id, Some(hit))) => {
                self.focus(Some(id));
                if self.shell.modal_child(id).is_some() {
                    Finger::Nothing
                } else {
                    self.surface_finger(hit, at, by)
                }
            }
            None => match self.layer_below(at) {
                Some((layer, hit)) => {
                    self.press_layer(&layer);
                    self.surface_finger(hit, at, by)
                }
                None => Finger::Nothing,
            },
        }
    }

    fn surface_finger(&self, hit: SurfaceHit, at: Point<f64, Logical>, by: Pressing) -> Finger {
        if by == Pressing::Pen || self.seat.touch.heard_by(&hit.0) {
            Finger::Surface(hit, at)
        } else {
            match self.pointer_finger() {
                Finger::Pointer => Finger::Untouched(Untouched {
                    from: at,
                    last: at,
                    doing: Doing::Resting,
                    long_press: None,
                }),
                other => other,
            }
        }
    }

    fn pointer_finger(&self) -> Finger {
        let held = self.seat.pointer.is_grabbed()
            || self.pressed_button.is_some()
            || self
                .touches
                .values()
                .any(|finger| matches!(finger, Finger::Pointer | Finger::Untouched(_)));
        if held {
            Finger::Nothing
        } else {
            Finger::Pointer
        }
    }
}
