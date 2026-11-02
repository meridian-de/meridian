//! meridian-frames-v1: the images a display that is only memory is drawn
//! into, handed to what encodes it frame by frame as they are drawn.

use std::time::Duration;

use wayland_server::{Client, DataInit, DisplayHandle, New, Resource, backend::ClientId};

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
    stream_session::Wanted,
};

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, MeridianFramesV1, _>(1, ManagerGlobal);
}

#[derive(Debug)]
struct ManagerGlobal;

impl Binds<MeridianFramesV1> for ManagerGlobal {
    fn bind(
        &self,
        state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<MeridianFramesV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        let manager = data_init.init(resource, Manager);
        if let Some(gpu) = state.backend.gpu_device() {
            manager.device(gpu.to_ne_bytes().to_vec());
        }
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
        let (id, shown, made) = match request {
            meridian_frames_v1::Request::GetOutput { id, output } => {
                (id, Output::from_resource(&output), false)
            }
            meridian_frames_v1::Request::TakeSession {
                id,
                width,
                height,
                millihertz,
                scale,
            } => {
                let shown = wanted(width, height, millihertz, scale).and_then(|wanted| {
                    state
                        .take_session(wanted)
                        .inspect_err(|error| {
                            tracing::warn!("no display for a stream: {error:#}");
                        })
                        .ok()
                });
                (id, shown, true)
            }
            _ => return,
        };
        let taker = data_init.init(
            id,
            Taker {
                output: shown.clone(),
            },
        );
        if made && let Some(shown) = &shown {
            taker.display(shown.name());
        }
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

fn wanted(width: u32, height: u32, millihertz: u32, scale: u32) -> Option<Wanted> {
    const MOST_SIDE: u32 = 16_384;
    let in_reason = (1..=MOST_SIDE).contains(&width)
        && (1..=MOST_SIDE).contains(&height)
        && (1000..=1_000_000).contains(&millihertz)
        && (30..=1200).contains(&scale);
    in_reason.then(|| Wanted {
        size: (width.cast_signed(), height.cast_signed()).into(),
        millihertz: millihertz.cast_signed(),
        scale: f64::from(scale) / 120.0,
    })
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
            meridian_output_frames_v1::Request::Fit {
                width,
                height,
                millihertz,
                scale,
            } => {
                if let Some(wanted) = wanted(width, height, millihertz, scale)
                    && state.shell.stream_display.as_ref() == Some(output)
                    && let Err(error) = state.fit_stream_display(output, wanted)
                {
                    tracing::warn!("the stream's display stays as it is: {error:#}");
                }
            }
            _ => {}
        }
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &MeridianOutputFramesV1) {
        state.frame_takers.retain(|taker| taker != resource);
        if let Some(output) = &self.output {
            if state.backend.take_frames_back(output, resource) {
                state.queue_frame();
            }
            state.stream_left(output);
        }
    }
}

impl State {
    fn pointer_is_locked(&self) -> bool {
        self.seat.constraints.iter().any(|constraint| {
            constraint.is_active() && matches!(constraint.object, Object::Locked(_))
        })
    }

    pub(crate) fn nobody_watches(&self, output: &Output) -> bool {
        self.shell.stream_display.as_ref() == Some(output)
            && !self.frame_takers.iter().any(|taker| {
                taker
                    .data::<Taker>()
                    .and_then(|taker| taker.output.as_ref())
                    == Some(output)
            })
    }

    pub(crate) fn stop_stream(&mut self) {
        let Some(output) = self.shell.stream_display.clone() else {
            return;
        };
        let takers = std::mem::take(&mut self.frame_takers);
        for taker in takers {
            if taker
                .data::<Taker>()
                .and_then(|taker| taker.output.as_ref())
                == Some(&output)
            {
                if self.backend.take_frames_back(&output, &taker) {
                    self.queue_frame();
                }
                taker.stopped();
            } else {
                self.frame_takers.push(taker);
            }
        }
        self.stream_left(&output);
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
