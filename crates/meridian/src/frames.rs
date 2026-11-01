//! meridian-frames-v1: the images a display that is only memory is drawn
//! into, handed to what encodes it frame by frame as they are drawn.

use std::time::Duration;

use wayland_server::{Client, DataInit, DisplayHandle, New, backend::ClientId};

use crate::{
    dispatch::{Binds, Requests},
    outputs::Output,
    protocols::frames::{
        meridian_frames_v1::{self, MeridianFramesV1},
        meridian_output_frames_v1::{self, MeridianOutputFramesV1},
    },
    seat::constraints::Object,
    security::unsandboxed,
    state::State,
};

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, MeridianFramesV1, _>(1, ManagerGlobal);
}

#[derive(Debug)]
struct ManagerGlobal;

impl Binds<MeridianFramesV1> for ManagerGlobal {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<MeridianFramesV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Manager);
    }

    fn can_view(&self, client: &Client) -> bool {
        unsandboxed(client)
    }
}

#[derive(Debug)]
struct Manager;

impl Requests<MeridianFramesV1> for Manager {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        _resource: &MeridianFramesV1,
        request: meridian_frames_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        let meridian_frames_v1::Request::GetOutput { id, output } = request else {
            return;
        };
        let shown = Output::from_resource(&output);
        let taker = data_init.init(
            id,
            Taker {
                output: shown.clone(),
            },
        );
        if shown.is_some_and(|shown| state.backend.give_frames(&shown, &taker)) {
            if state.pointer_is_locked() {
                taker.pointer_held(1);
            }
            state.frame_takers.push(taker);
            state.queue_frame();
        } else {
            taker.stopped();
        }
    }
}

#[derive(Debug)]
struct Taker {
    output: Option<Output>,
}

impl Requests<MeridianOutputFramesV1> for Taker {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        _resource: &MeridianOutputFramesV1,
        request: meridian_output_frames_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        let Some(output) = &self.output else {
            return;
        };
        match request {
            meridian_output_frames_v1::Request::Release { serial } => {
                if state.backend.frame_released(output, serial) {
                    state.queue_frame();
                }
            }
            meridian_output_frames_v1::Request::Steer {
                period_ns,
                shift_ns,
            } => state.backend.steer_frames(output, period_ns, shift_ns),
            _ => {}
        }
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &MeridianOutputFramesV1) {
        state.frame_takers.retain(|taker| taker != resource);
        if let Some(output) = &self.output
            && state.backend.take_frames_back(output, resource)
        {
            state.queue_frame();
        }
    }
}

impl State {
    fn pointer_is_locked(&self) -> bool {
        self.seat.constraints.iter().any(|constraint| {
            constraint.is_active() && matches!(constraint.object, Object::Locked(_))
        })
    }

    pub(crate) fn tell_pointer_held(&mut self) {
        let held = self.pointer_is_locked();
        if self.pointer_held_told != held {
            self.pointer_held_told = held;
            for taker in &self.frame_takers {
                taker.pointer_held(u32::from(held));
            }
        }
    }
}

pub(crate) fn tell_frame(
    taker: &MeridianOutputFramesV1,
    fence: Option<std::os::fd::BorrowedFd<'_>>,
    serial: u32,
    image: u32,
    at: Duration,
) {
    if let Some(fence) = fence {
        taker.fence(fence);
    }
    let seconds = at.as_secs();
    taker.frame(
        serial,
        image,
        (seconds >> 32) as u32,
        seconds as u32,
        at.subsec_nanos(),
    );
}
