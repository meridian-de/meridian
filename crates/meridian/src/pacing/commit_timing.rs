//! commit-timing: a content update held back until a time, as video
//! players and Vulkan's FIFO mode ask.

use std::{sync::Mutex, time::Duration};

use smithay::{
    reexports::{
        wayland_protocols::wp::commit_timing::v1::server::{
            wp_commit_timer_v1::{self, WpCommitTimerV1},
            wp_commit_timing_manager_v1::{self, WpCommitTimingManagerV1},
        },
        wayland_server::{
            Client, DataInit, DisplayHandle, New, Resource, protocol::wl_surface::WlSurface,
        },
    },
    wayland::{
        Dispatch2, GlobalDispatch2,
        compositor::{SurfaceData, with_states},
    },
};

use crate::{extension::attach, state::State};

const VERSION: u32 = 1;

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, WpCommitTimingManagerV1, _>(VERSION, Manager);
}

#[derive(Debug, Default)]
struct Timestamp(Mutex<Option<Duration>>);

/// Takes the time the update being committed is not to be shown before,
/// if one was set.
pub fn take_timestamp(states: &SurfaceData) -> Option<Duration> {
    states
        .data_map
        .get::<Timestamp>()?
        .0
        .lock()
        .expect("the surface's timestamp")
        .take()
}

#[derive(Debug)]
struct Manager;

impl GlobalDispatch2<WpCommitTimingManagerV1, State> for Manager {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<WpCommitTimingManagerV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Manager);
    }
}

impl Dispatch2<WpCommitTimingManagerV1, State> for Manager {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        resource: &WpCommitTimingManagerV1,
        request: wp_commit_timing_manager_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        let wp_commit_timing_manager_v1::Request::GetTimer { id, surface } = request else {
            return;
        };
        let object = data_init.init(id, Timer(surface.clone()));
        if !attach(&surface, &object) {
            resource.post_error(
                wp_commit_timing_manager_v1::Error::CommitTimerExists,
                "the surface has a commit timer",
            );
        }
    }
}

#[derive(Debug)]
struct Timer(WlSurface);

impl Dispatch2<WpCommitTimerV1, State> for Timer {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        resource: &WpCommitTimerV1,
        request: wp_commit_timer_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        // Timestamps already set stay with their updates.
        let wp_commit_timer_v1::Request::SetTimestamp {
            tv_sec_hi,
            tv_sec_lo,
            tv_nsec,
        } = request
        else {
            return;
        };
        if !self.0.is_alive() {
            resource.post_error(
                wp_commit_timer_v1::Error::SurfaceDestroyed,
                "the surface was destroyed",
            );
            return;
        }
        if tv_nsec >= 1_000_000_000 {
            resource.post_error(
                wp_commit_timer_v1::Error::InvalidTimestamp,
                format!("{tv_nsec} nanoseconds are a second or more"),
            );
            return;
        }
        let seconds = (u64::from(tv_sec_hi) << 32) | u64::from(tv_sec_lo);
        let set = with_states(&self.0, |states| {
            states
                .data_map
                .insert_if_missing_threadsafe(Timestamp::default);
            let timestamp = states
                .data_map
                .get::<Timestamp>()
                .expect("the surface's timestamp");
            let mut timestamp = timestamp.0.lock().expect("the surface's timestamp");
            let set = timestamp.is_some();
            if !set {
                *timestamp = Some(Duration::new(seconds, tv_nsec));
            }
            set
        });
        if set {
            resource.post_error(
                wp_commit_timer_v1::Error::TimestampExists,
                "the update being committed has a timestamp",
            );
        }
    }
}
