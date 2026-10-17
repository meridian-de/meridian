//! xdg-output: where a display sits in the layout and how big it is there,
//! which `wl_output` leaves out.

use std::sync::Mutex;

use smithay::{
    reexports::{
        wayland_protocols::xdg::xdg_output::zv1::server::{
            zxdg_output_manager_v1::{self, ZxdgOutputManagerV1},
            zxdg_output_v1::{self, ZxdgOutputV1},
        },
        wayland_server::{
            Client, DataInit, DisplayHandle, New, Resource, Weak,
            backend::{ClientId, ObjectId},
            protocol::wl_output::WlOutput,
        },
    },
    utils::{Logical, Rectangle},
    wayland::{Dispatch2, GlobalDispatch2},
};

use super::{
    output::{Inner, Output, WeakOutput, client_scale},
    wl_output::output_of,
};
use crate::state::State;

const VERSION: u32 = 3;

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, ZxdgOutputManagerV1, _>(VERSION, Global);
}

#[derive(Debug)]
struct Global;

impl GlobalDispatch2<ZxdgOutputManagerV1, State> for Global {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<ZxdgOutputManagerV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Manager);
    }
}

#[derive(Debug)]
struct Manager;

impl Dispatch2<ZxdgOutputManagerV1, State> for Manager {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &ZxdgOutputManagerV1,
        request: zxdg_output_manager_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        let zxdg_output_manager_v1::Request::GetXdgOutput {
            id,
            output: wl_output,
        } = request
        else {
            return;
        };
        let output = output_of(&wl_output);
        let object = data_init.init(
            id,
            Object {
                output: output.as_ref().map(Output::downgrade).unwrap_or_default(),
                wl_output: wl_output.downgrade(),
                told: Mutex::new(None),
            },
        );
        // One of a display gone is told nothing, as its wl_output is not.
        let Some(output) = output else {
            return;
        };
        let mut inner = output.inner();
        retell(&object, &inner);
        if object.version() >= 2 {
            object.name(inner.name.clone());
            object.description(inner.description.clone());
        }
        if object.version() >= 3 {
            if wl_output.version() >= 2 {
                wl_output.done();
            }
        } else {
            object.done();
        }
        inner.xdg_outputs.push(object.downgrade());
    }
}

#[derive(Debug)]
struct Object {
    output: WeakOutput,
    wl_output: Weak<WlOutput>,
    told: Mutex<Option<Rectangle<i32, Logical>>>,
}

impl Dispatch2<ZxdgOutputV1, State> for Object {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &ZxdgOutputV1,
        _request: zxdg_output_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
    }

    fn destroyed(&self, _state: &mut State, _client: ClientId, resource: &ZxdgOutputV1) {
        if let Some(output) = self.output.upgrade() {
            output
                .inner()
                .xdg_outputs
                .retain(|object| object.id() != resource.id());
        }
    }
}

pub(super) fn tell_changes(inner: &Inner) -> Vec<ObjectId> {
    let mut told = Vec::new();
    for object in inner
        .xdg_outputs
        .iter()
        .filter_map(|object| object.upgrade().ok())
    {
        if !retell(&object, inner) {
            continue;
        }
        if object.version() < 3 {
            object.done();
        }
        if let Some(data) = object.data::<Object>() {
            told.push(data.wl_output.id());
        }
    }
    told
}

fn retell(object: &ZxdgOutputV1, inner: &Inner) -> bool {
    let Some(data) = object.data::<Object>() else {
        return false;
    };
    let now = inner.logical_for(client_scale(object));
    let (location, size) = (now.loc, now.size);
    let mut told = data.told.lock().expect("an xdg_output's place");
    let before = told.replace(now);
    if before.is_none_or(|before| before.loc != location) {
        object.logical_position(location.x, location.y);
    }
    if before.is_none_or(|before| before.size != size) {
        object.logical_size(size.w, size.h);
    }
    before != Some(now)
}
