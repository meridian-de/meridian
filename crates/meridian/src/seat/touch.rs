//! Touch: each finger on the surface it came down on, wherever it goes,
//! until it is lifted, and the drag a finger holds.

use wayland_server::{
    Client, DataInit, DisplayHandle, Resource,
    backend::ClientId,
    protocol::{
        wl_surface::WlSurface,
        wl_touch::{self, WlTouch},
    },
};

use super::{events::InputTime, serials, timestamps::Stamps};
use crate::{
    dispatch::Requests,
    geometry::{Logical, Point},
    grabs::FingerGrab,
    render::SurfaceHit,
    selection::drag::DragGrab,
    serial::Serial,
    state::State,
    window::WindowId,
};

/// The first finger down while no other was, for as long as a finger is
/// down: a client may begin a drag with its serial.
#[derive(Debug, Clone)]
pub struct TouchPress {
    pub serial: Serial,
    pub slot: u32,
    pub focus: SurfaceHit,
    pub location: Point<f64, Logical>,
}

#[derive(Default)]
pub struct Touch {
    resources: Vec<WlTouch>,
    fingers: Vec<(u32, SurfaceHit)>,
    press: Option<TouchPress>,
    last_down: Option<(Serial, WlSurface)>,
    grab: Option<DragGrab>,
    window: Option<(u32, FingerGrab)>,
    /// The surfaces told of fingers since the last frame.
    unframed: Vec<WlSurface>,
}

impl Touch {
    /// The press `serial` was sent with, while a finger is still down.
    pub fn held_press(&self, serial: Serial) -> Option<&TouchPress> {
        self.press.as_ref().filter(|press| press.serial == serial)
    }

    pub fn press(&self) -> Option<&TouchPress> {
        self.press.as_ref()
    }

    pub fn last_down(&self) -> Option<&(Serial, WlSurface)> {
        self.last_down.as_ref()
    }

    pub fn grab(&self) -> Option<&DragGrab> {
        self.grab.as_ref()
    }

    /// Whether a finger moves or resizes a window.
    pub fn holds_window(&self) -> bool {
        self.window.is_some()
    }

    /// The window a finger moves, if one does.
    pub fn moved_window(&self) -> Option<WindowId> {
        match &self.window {
            Some((_, FingerGrab::Move(grab))) => Some(grab.window),
            _ => None,
        }
    }

    /// Whether the client of `surface` hears touch at all.
    pub fn heard_by(&self, surface: &WlSurface) -> bool {
        self.touches_of(surface).next().is_some()
    }

    fn touches_of<'a>(&'a self, surface: &'a WlSurface) -> impl Iterator<Item = &'a WlTouch> {
        self.resources
            .iter()
            .filter(move |touch| touch.id().same_client_as(&surface.id()))
    }

    fn unframed(&mut self, surface: &WlSurface) {
        if !self
            .unframed
            .iter()
            .any(|told| told.id().same_client_as(&surface.id()))
        {
            self.unframed.push(surface.clone());
        }
    }
}

impl State {
    pub(crate) fn touch_down_on(
        &mut self,
        slot: u32,
        hit: SurfaceHit,
        location: Point<f64, Logical>,
        time: InputTime,
    ) {
        if self.seat.touch.grab.is_some() {
            return;
        }
        let serial = Serial::next();
        let (surface, origin) = &hit;
        let at = (location - *origin).upscale(crate::compositor::client_scale_of(surface));
        let touch = &mut self.seat.touch;
        for wl_touch in touch.touches_of(surface) {
            stamp(wl_touch, time);
            wl_touch.down(
                serial.into(),
                time.millis(),
                surface,
                slot.cast_signed(),
                at.x,
                at.y,
            );
        }
        serials::note(surface, serial);
        touch.unframed(surface);
        touch.last_down = Some((serial, surface.clone()));
        if touch.fingers.is_empty() {
            touch.press = Some(TouchPress {
                serial,
                slot,
                focus: hit.clone(),
                location,
            });
        }
        touch.fingers.retain(|&(held, _)| held != slot);
        let surface = hit.0.clone();
        touch.fingers.push((slot, hit));
        self.text_input_pressed(&surface);
    }

    pub(crate) fn touch_motion_of(
        &mut self,
        slot: u32,
        location: Point<f64, Logical>,
        time: InputTime,
    ) {
        if let Some((held, mut grab)) = self.seat.touch.window.take() {
            if held == slot {
                match &mut grab {
                    FingerGrab::Move(grab) => self.drag_window(grab, location),
                    FingerGrab::Resize(grab) => self.resize_held(grab, location),
                }
            }
            // Ended meanwhile if another took its place.
            if self.seat.touch.window.is_none() {
                self.seat.touch.window = Some((held, grab));
            } else {
                self.let_go_of_window(grab);
            }
            if held == slot {
                return;
            }
        }
        if let Some(grab) = self
            .seat
            .touch
            .grab
            .as_ref()
            .filter(|grab| grab.finger == Some(slot))
        {
            let session = grab.session;
            if let Some(keep) = grab.keep.clone() {
                self.send_touch_motion(slot, &keep, location, time);
            }
            let under = self.surface_under(location);
            self.drag_motion(session, under, location, time.millis());
            return;
        }
        let Some((_, hit)) = self
            .seat
            .touch
            .fingers
            .iter()
            .find(|&&(held, _)| held == slot)
            .cloned()
        else {
            return;
        };
        self.send_touch_motion(slot, &hit, location, time);
    }

    fn send_touch_motion(
        &mut self,
        slot: u32,
        (surface, origin): &SurfaceHit,
        location: Point<f64, Logical>,
        time: InputTime,
    ) {
        let at = (location - *origin).upscale(crate::compositor::client_scale_of(surface));
        let touch = &mut self.seat.touch;
        for wl_touch in touch.touches_of(surface) {
            stamp(wl_touch, time);
            wl_touch.motion(time.millis(), slot.cast_signed(), at.x, at.y);
        }
        touch.unframed(surface);
    }

    pub(crate) fn touch_up_of(&mut self, slot: u32, time: InputTime) {
        if self
            .seat
            .touch
            .window
            .as_ref()
            .is_some_and(|&(held, _)| held == slot)
        {
            if let Some((_, grab)) = self.seat.touch.window.take() {
                self.let_go_of_window(grab);
            }
            if self.seat.touch.fingers.is_empty() && self.seat.touch.grab.is_none() {
                self.seat.touch.press = None;
            }
            return;
        }
        if self
            .seat
            .touch
            .grab
            .as_ref()
            .is_some_and(|grab| grab.finger == Some(slot))
        {
            let mut grab = self.seat.touch.grab.take().expect("the finger's drag");
            if let Some((surface, _)) = &grab.keep {
                self.send_touch_up(slot, surface, time);
            }
            grab.dropping = true;
            self.drag_let_go(grab.session, grab.dropping);
            if self.seat.touch.fingers.is_empty() {
                self.seat.touch.press = None;
            }
            return;
        }
        let touch = &mut self.seat.touch;
        let Some(at) = touch.fingers.iter().position(|&(held, _)| held == slot) else {
            return;
        };
        let (_, (surface, _)) = touch.fingers.remove(at);
        self.send_touch_up(slot, &surface, time);
    }

    fn send_touch_up(&mut self, slot: u32, surface: &WlSurface, time: InputTime) {
        let serial = Serial::next();
        let touch = &mut self.seat.touch;
        for wl_touch in touch.touches_of(surface) {
            stamp(wl_touch, time);
            wl_touch.up(serial.into(), time.millis(), slot.cast_signed());
        }
        serials::note(surface, serial);
        touch.unframed(surface);
        if touch.fingers.is_empty() && touch.grab.is_none() {
            touch.press = None;
        }
    }

    pub(crate) fn touch_frame_end(&mut self) {
        let touch = &mut self.seat.touch;
        for surface in std::mem::take(&mut touch.unframed) {
            for wl_touch in touch.touches_of(&surface) {
                wl_touch.frame();
            }
        }
    }

    pub(crate) fn touch_cancel_all(&mut self) {
        let touch = &mut self.seat.touch;
        let mut told: Vec<WlSurface> = Vec::new();
        for (_, (surface, _)) in std::mem::take(&mut touch.fingers) {
            if told
                .iter()
                .any(|other| other.id().same_client_as(&surface.id()))
            {
                continue;
            }
            for wl_touch in touch.touches_of(&surface) {
                wl_touch.cancel();
            }
            told.push(surface);
        }
        if let Some((surface, _)) = touch.grab.as_ref().and_then(|grab| grab.keep.as_ref())
            && !told
                .iter()
                .any(|other| other.id().same_client_as(&surface.id()))
        {
            for wl_touch in touch.touches_of(surface) {
                wl_touch.cancel();
            }
        }
        touch.unframed.clear();
        touch.press = None;
        let window = touch.window.take();
        if let Some(grab) = touch.grab.take() {
            self.drag_let_go(grab.session, false);
        }
        if let Some((_, grab)) = window {
            self.let_go_of_window(grab);
        }
    }

    pub(crate) fn hold_window_by_finger(&mut self, slot: u32, grab: FingerGrab) {
        self.take_finger_from_client(slot);
        if let Some((_, held)) = self.seat.touch.window.replace((slot, grab)) {
            self.let_go_of_window(held);
        }
    }

    pub(crate) fn take_finger_from_client(&mut self, slot: u32) {
        let touch = &mut self.seat.touch;
        let client = touch
            .fingers
            .iter()
            .find(|&&(held, _)| held == slot)
            .map(|(_, (surface, _))| surface.clone());
        if let Some(surface) = client {
            for wl_touch in touch.touches_of(&surface) {
                wl_touch.cancel();
            }
            touch
                .fingers
                .retain(|(_, (other, _))| !other.id().same_client_as(&surface.id()));
            touch
                .unframed
                .retain(|other| !other.id().same_client_as(&surface.id()));
        }
    }

    fn let_go_of_window(&mut self, grab: FingerGrab) {
        match grab {
            FingerGrab::Move(grab) => {
                self.drop_window(grab.window, grab.origin);
                self.follow_display(grab.window);
            }
            FingerGrab::Resize(grab) => {
                let neighbours: Vec<_> = grab.neighbours.iter().map(|&(id, ..)| id).collect();
                self.end_resize(grab.window, &neighbours);
            }
        }
    }

    pub(crate) fn set_touch_grab(&mut self, grab: DragGrab) {
        if grab.keep.is_none()
            && let Some(slot) = grab.finger
        {
            self.take_finger_from_client(slot);
        }
        let touch = &mut self.seat.touch;
        touch.fingers.retain(|&(slot, _)| Some(slot) != grab.finger);
        if let Some(held) = touch.grab.replace(grab) {
            self.drag_let_go(held.session, false);
        }
    }

    pub(crate) fn unset_touch_grab(&mut self) {
        if let Some(grab) = self.seat.touch.grab.take() {
            self.drag_let_go(grab.session, false);
        }
    }

    pub(super) fn touch_bound(&mut self, wl_touch: WlTouch) {
        self.seat.touch.resources.push(wl_touch);
    }
}

fn stamp(wl_touch: &WlTouch, time: InputTime) {
    if let Some(data) = wl_touch.data::<TouchData>() {
        data.stamps.stamp(time);
    }
}

#[derive(Debug, Default)]
pub(super) struct TouchData {
    pub(super) stamps: Stamps,
}

impl Requests<WlTouch> for TouchData {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &WlTouch,
        _request: wl_touch::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &WlTouch) {
        state.seat.touch.resources.retain(|touch| touch != resource);
    }
}
