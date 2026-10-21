//! input-timestamps: when each pointer, touch and key event happened, to
//! the microsecond libinput stamps it with, for apps that time motion more
//! finely than the events' milliseconds, as a fling's speed is.

use std::sync::Mutex;

use wayland_protocols::wp::input_timestamps::zv1::server::{
    zwp_input_timestamps_manager_v1::{self, ZwpInputTimestampsManagerV1},
    zwp_input_timestamps_v1::{self, ZwpInputTimestampsV1},
};
use wayland_server::{Client, DataInit, DisplayHandle, New, Resource};

use super::{events::InputTime, keyboard::KeyboardData, pointer::PointerData, touch::TouchData};
use crate::{
    dispatch::{Binds, Requests},
    state::State,
};

const VERSION: u32 = 1;

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, ZwpInputTimestampsManagerV1, _>(VERSION, Manager);
}

#[derive(Debug, Default)]
pub(super) struct Stamps(Mutex<Vec<ZwpInputTimestampsV1>>);

impl Stamps {
    pub(super) fn stamp(&self, time: InputTime) {
        let mut stamps = self.0.lock().expect("the timestamp objects");
        stamps.retain(Resource::is_alive);
        let micros = time.micros();
        let seconds = micros / 1_000_000;
        #[expect(
            clippy::cast_possible_truncation,
            reason = "split into its 32-bit halves"
        )]
        let (high, low) = ((seconds >> 32) as u32, seconds as u32);
        #[expect(clippy::cast_possible_truncation, reason = "under a second")]
        let nanoseconds = (micros % 1_000_000 * 1000) as u32;
        for stamped in stamps.iter() {
            stamped.timestamp(high, low, nanoseconds);
        }
    }

    fn add(&self, stamped: ZwpInputTimestampsV1) {
        self.0.lock().expect("the timestamp objects").push(stamped);
    }
}

#[derive(Debug)]
struct Manager;

impl Binds<ZwpInputTimestampsManagerV1> for Manager {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<ZwpInputTimestampsManagerV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Manager);
    }
}

impl Requests<ZwpInputTimestampsManagerV1> for Manager {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &ZwpInputTimestampsManagerV1,
        request: zwp_input_timestamps_manager_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        // One whose device is gone stays inert.
        match request {
            zwp_input_timestamps_manager_v1::Request::GetPointerTimestamps { id, pointer } => {
                let stamped = data_init.init(id, Stamped);
                if let Some(data) = pointer.data::<PointerData>() {
                    data.stamps.add(stamped);
                }
            }
            zwp_input_timestamps_manager_v1::Request::GetKeyboardTimestamps { id, keyboard } => {
                let stamped = data_init.init(id, Stamped);
                if let Some(data) = keyboard.data::<KeyboardData>() {
                    data.stamps.add(stamped);
                }
            }
            zwp_input_timestamps_manager_v1::Request::GetTouchTimestamps { id, touch } => {
                let stamped = data_init.init(id, Stamped);
                if let Some(data) = touch.data::<TouchData>() {
                    data.stamps.add(stamped);
                }
            }
            _ => {}
        }
    }
}

#[derive(Debug)]
struct Stamped;

impl Requests<ZwpInputTimestampsV1> for Stamped {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &ZwpInputTimestampsV1,
        _request: zwp_input_timestamps_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
    }
}
