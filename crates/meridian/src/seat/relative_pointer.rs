//! relative-pointer: how far the pointer moved, accelerated and not, for
//! the app it is over, as games read it whether or not it can move.

use wayland_protocols::wp::relative_pointer::zv1::server::{
    zwp_relative_pointer_manager_v1::{self, ZwpRelativePointerManagerV1},
    zwp_relative_pointer_v1::{self, ZwpRelativePointerV1},
};
use wayland_server::{Client, DataInit, DisplayHandle, New, Resource, backend::ClientId};

use super::{events::InputTime, pointer::PointerGrab};
use crate::{
    dispatch::{Binds, Requests},
    geometry::{Logical, Point},
    render::SurfaceHit,
    state::State,
};

const VERSION: u32 = 1;

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, ZwpRelativePointerManagerV1, _>(VERSION, ManagerGlobal);
}

impl State {
    pub(crate) fn pointer_relative_motion(
        &self,
        under: Option<&SurfaceHit>,
        delta: Point<f64, Logical>,
        unaccelerated: Point<f64, Logical>,
        time: InputTime,
    ) {
        let to = match self.seat.pointer.grab() {
            Some(PointerGrab::Pick(_)) => None,
            Some(PointerGrab::Drag(grab)) => grab.keep.as_ref(),
            _ => under,
        };
        let Some((surface, _)) = to else {
            return;
        };
        let scale = crate::compositor::client_scale_of(surface);
        let micros = time.micros();
        let (high, low) = ((micros >> 32) as u32, micros as u32);
        for relative in self
            .seat
            .relative_pointers
            .iter()
            .filter(|relative| relative.id().same_client_as(&surface.id()))
        {
            relative.relative_motion(
                high,
                low,
                delta.x * scale,
                delta.y * scale,
                unaccelerated.x * scale,
                unaccelerated.y * scale,
            );
        }
    }
}

#[derive(Debug)]
struct ManagerGlobal;

impl Binds<ZwpRelativePointerManagerV1> for ManagerGlobal {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<ZwpRelativePointerManagerV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Manager);
    }

    fn can_view(&self, _client: &Client) -> bool {
        true
    }
}

#[derive(Debug)]
struct Manager;

impl Requests<ZwpRelativePointerManagerV1> for Manager {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        _resource: &ZwpRelativePointerManagerV1,
        request: zwp_relative_pointer_manager_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        if let zwp_relative_pointer_manager_v1::Request::GetRelativePointer { id, .. } = request {
            let relative = data_init.init(id, RelativePointer);
            state.seat.relative_pointers.push(relative);
        }
    }
}

#[derive(Debug)]
struct RelativePointer;

impl Requests<ZwpRelativePointerV1> for RelativePointer {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &ZwpRelativePointerV1,
        _request: zwp_relative_pointer_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &ZwpRelativePointerV1) {
        state
            .seat
            .relative_pointers
            .retain(|relative| relative != resource);
    }
}
