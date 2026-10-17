//! pointer-gestures: swipes, pinches and holds on a touchpad, for the app
//! the pointer is over, as it zooms and goes back and forth.

use smithay::{
    reexports::{
        wayland_protocols::wp::pointer_gestures::zv1::server::{
            zwp_pointer_gesture_hold_v1::{self, ZwpPointerGestureHoldV1},
            zwp_pointer_gesture_pinch_v1::{self, ZwpPointerGesturePinchV1},
            zwp_pointer_gesture_swipe_v1::{self, ZwpPointerGestureSwipeV1},
            zwp_pointer_gestures_v1::{self, ZwpPointerGesturesV1},
        },
        wayland_server::{
            Client, DataInit, DisplayHandle, New, Resource, backend::ClientId,
            protocol::wl_surface::WlSurface,
        },
    },
    utils::SERIAL_COUNTER,
    wayland::{Dispatch2, GlobalDispatch2},
};

use super::{events::InputTime, pointer::PointerGrab};
use crate::{gestures::Gesture, state::State};

const VERSION: u32 = 3;

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, ZwpPointerGesturesV1, _>(VERSION, ManagerGlobal);
}

#[derive(Debug, Default)]
pub struct Gestures {
    swipes: Vec<ZwpPointerGestureSwipeV1>,
    pinches: Vec<ZwpPointerGesturePinchV1>,
    holds: Vec<ZwpPointerGestureHoldV1>,
    over: Option<WlSurface>,
}

fn of<'a, R: Resource>(objects: &'a [R], surface: &'a WlSurface) -> impl Iterator<Item = &'a R> {
    objects
        .iter()
        .filter(move |object| object.id().same_client_as(&surface.id()))
}

impl State {
    pub(crate) fn send_gesture(&mut self, gesture: Gesture, time: InputTime) {
        let picking = matches!(self.seat.pointer.grab(), Some(PointerGrab::Pick(_)));
        let begins = matches!(
            gesture,
            Gesture::SwipeBegin { .. } | Gesture::PinchBegin { .. } | Gesture::HoldBegin { .. }
        );
        if begins {
            self.seat.gestures.over = (!picking)
                .then(|| self.seat.pointer.current_focus().cloned())
                .flatten();
        }
        let Some(surface) = self.seat.gestures.over.clone().filter(WlSurface::is_alive) else {
            return;
        };
        let scale = crate::compositor::client_scale_of(&surface);
        let gestures = &self.seat.gestures;
        let serial = || -> u32 { SERIAL_COUNTER.next_serial().into() };
        let millis = time.millis();
        match gesture {
            Gesture::SwipeBegin { fingers } => {
                let serial = serial();
                for swipe in of(&gestures.swipes, &surface) {
                    swipe.begin(serial, millis, &surface, fingers);
                }
            }
            Gesture::SwipeUpdate { delta } => {
                for swipe in of(&gestures.swipes, &surface) {
                    swipe.update(millis, delta.x * scale, delta.y * scale);
                }
            }
            Gesture::SwipeEnd { cancelled } => {
                let serial = serial();
                for swipe in of(&gestures.swipes, &surface) {
                    swipe.end(serial, millis, i32::from(cancelled));
                }
            }
            Gesture::PinchBegin { fingers } => {
                let serial = serial();
                for pinch in of(&gestures.pinches, &surface) {
                    pinch.begin(serial, millis, &surface, fingers);
                }
            }
            Gesture::PinchUpdate {
                delta,
                scale: spread,
                rotation,
            } => {
                for pinch in of(&gestures.pinches, &surface) {
                    pinch.update(millis, delta.x * scale, delta.y * scale, spread, rotation);
                }
            }
            Gesture::PinchEnd { cancelled } => {
                let serial = serial();
                for pinch in of(&gestures.pinches, &surface) {
                    pinch.end(serial, millis, i32::from(cancelled));
                }
            }
            Gesture::HoldBegin { fingers } => {
                let serial = serial();
                for hold in of(&gestures.holds, &surface) {
                    hold.begin(serial, millis, &surface, fingers);
                }
            }
            Gesture::HoldEnd { cancelled } => {
                let serial = serial();
                for hold in of(&gestures.holds, &surface) {
                    hold.end(serial, millis, i32::from(cancelled));
                }
            }
        }
        if matches!(
            gesture,
            Gesture::SwipeEnd { .. } | Gesture::PinchEnd { .. } | Gesture::HoldEnd { .. }
        ) {
            self.seat.gestures.over = None;
        }
    }
}

#[derive(Debug)]
struct ManagerGlobal;

impl GlobalDispatch2<ZwpPointerGesturesV1, State> for ManagerGlobal {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<ZwpPointerGesturesV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Manager);
    }
}

#[derive(Debug)]
struct Manager;

impl Dispatch2<ZwpPointerGesturesV1, State> for Manager {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        _resource: &ZwpPointerGesturesV1,
        request: zwp_pointer_gestures_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        let gestures = &mut state.seat.gestures;
        match request {
            zwp_pointer_gestures_v1::Request::GetSwipeGesture { id, .. } => {
                gestures.swipes.push(data_init.init(id, GestureData));
            }
            zwp_pointer_gestures_v1::Request::GetPinchGesture { id, .. } => {
                gestures.pinches.push(data_init.init(id, GestureData));
            }
            zwp_pointer_gestures_v1::Request::GetHoldGesture { id, .. } => {
                gestures.holds.push(data_init.init(id, GestureData));
            }
            _ => {}
        }
    }
}

#[derive(Debug)]
struct GestureData;

impl Dispatch2<ZwpPointerGestureSwipeV1, State> for GestureData {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &ZwpPointerGestureSwipeV1,
        _request: zwp_pointer_gesture_swipe_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &ZwpPointerGestureSwipeV1) {
        state.seat.gestures.swipes.retain(|swipe| swipe != resource);
    }
}

impl Dispatch2<ZwpPointerGesturePinchV1, State> for GestureData {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &ZwpPointerGesturePinchV1,
        _request: zwp_pointer_gesture_pinch_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &ZwpPointerGesturePinchV1) {
        state
            .seat
            .gestures
            .pinches
            .retain(|pinch| pinch != resource);
    }
}

impl Dispatch2<ZwpPointerGestureHoldV1, State> for GestureData {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &ZwpPointerGestureHoldV1,
        _request: zwp_pointer_gesture_hold_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &ZwpPointerGestureHoldV1) {
        state.seat.gestures.holds.retain(|hold| hold != resource);
    }
}
