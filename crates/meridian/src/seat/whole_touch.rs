//! meridian-whole-touch-v1: every finger for a surface standing in for another
//! machine, while it has the keyboard and the shortcuts. Five fingers held still
//! are the way out for a client with no keyboard, and back in.

use std::{collections::HashMap, time::Duration};

use calloop::{
    RegistrationToken,
    timer::{TimeoutAction, Timer},
};
use wayland_server::{
    Client, DataInit, DisplayHandle, New, Resource, backend::ClientId,
    protocol::wl_surface::WlSurface,
};

use crate::{
    dispatch::{Binds, Requests},
    geometry::{Logical, Point},
    protocols::whole_touch::{
        meridian_whole_touch_surface_v1::{self, MeridianWholeTouchSurfaceV1},
        meridian_whole_touch_v1::{self, MeridianWholeTouchV1},
    },
    security::unsandboxed,
    state::State,
};

const FINGERS: usize = 5;
const HELD_FOR: Duration = Duration::from_secs(1);
const NEAR: f64 = 24.0;

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, MeridianWholeTouchV1, _>(1, ManagerGlobal);
}

#[derive(Debug)]
struct ManagerGlobal;

impl Binds<MeridianWholeTouchV1> for ManagerGlobal {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<MeridianWholeTouchV1>,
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

impl Requests<MeridianWholeTouchV1> for Manager {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        _resource: &MeridianWholeTouchV1,
        request: meridian_whole_touch_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        if let meridian_whole_touch_v1::Request::Take { id, surface } = request {
            let taken = data_init.init(id, Taken { surface });
            state.whole_touch.surfaces.push(taken);
        }
    }
}

#[derive(Debug)]
struct Taken {
    surface: WlSurface,
}

impl Requests<MeridianWholeTouchSurfaceV1> for Taken {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &MeridianWholeTouchSurfaceV1,
        _request: meridian_whole_touch_surface_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
    }

    fn destroyed(
        &self,
        state: &mut State,
        _client: ClientId,
        resource: &MeridianWholeTouchSurfaceV1,
    ) {
        state.whole_touch.surfaces.retain(|taken| taken != resource);
    }
}

#[derive(Debug, Default)]
pub struct WholeTouch {
    surfaces: Vec<MeridianWholeTouchSurfaceV1>,
    held: Option<Held>,
}

#[derive(Debug)]
struct Held {
    from: HashMap<u32, Point<f64, Logical>>,
    timer: RegistrationToken,
}

impl State {
    fn focus_takes_whole_touch(&self) -> bool {
        self.keyboard_focus().is_some_and(|surface| {
            self.whole_touch.surfaces.iter().any(|taken| {
                taken
                    .data::<Taken>()
                    .is_some_and(|taken| taken.surface == surface)
            })
        })
    }

    pub(crate) fn touch_is_whole(&self) -> bool {
        self.shortcuts_inhibited() && self.focus_takes_whole_touch()
    }

    pub(crate) fn follow_held_fingers(&mut self) {
        let wandered = self.whole_touch.held.as_ref().is_some_and(|held| {
            held.from.len() != self.finger_places.len()
                || held.from.iter().any(|(id, from)| {
                    self.finger_places
                        .get(id)
                        .is_none_or(|at| (at.x - from.x).hypot(at.y - from.y) > NEAR)
                })
        });
        if wandered && let Some(held) = self.whole_touch.held.take() {
            self.loop_handle.remove(held.timer);
        }
        if self.whole_touch.held.is_some()
            || self.finger_places.len() != FINGERS
            || !self.focus_takes_whole_touch()
        {
            return;
        }
        let timer =
            self.loop_handle
                .insert_source(Timer::from_duration(HELD_FOR), |_, (), state| {
                    state.fingers_held();
                    TimeoutAction::Drop
                });
        match timer {
            Ok(timer) => {
                self.whole_touch.held = Some(Held {
                    from: self.finger_places.clone(),
                    timer,
                });
            }
            Err(error) => tracing::warn!("five fingers cannot be waited on: {error}"),
        }
    }

    fn fingers_held(&mut self) {
        self.whole_touch.held = None;
        self.restore_shortcuts();
        self.withdraw_touches();
    }
}
