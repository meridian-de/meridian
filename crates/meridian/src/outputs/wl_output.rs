//! `wl_output`: a display told to clients, one global for each in the
//! layout.

use std::sync::Mutex;

use wayland_server::{
    Client, DataInit, DisplayHandle, New, Resource,
    backend::{ClientId, GlobalId, ObjectId},
    protocol::wl_output::{self, WlOutput},
};

use super::output::{Inner, Mode, Output, Subpixel, WeakOutput, client_scale};
use crate::{
    dispatch::{Binds, Requests},
    geometry::{Logical, Point, Transform, wl_transform},
    state::State,
};

const VERSION: u32 = 4;

/// Tells clients of a display come into the layout, unless they were.
pub fn advertise(display: &DisplayHandle, output: &Output) {
    let mut inner = output.inner();
    if inner.global.is_some() {
        return;
    }
    inner.globals_given += 1;
    let given = inner.globals_given;
    let of = Of {
        output: output.downgrade(),
        given,
    };
    let global = display.create_global::<State, WlOutput, _>(VERSION, Global(of));
    inner.global = Some((global, given));
}

/// Takes a display out of what clients are told of: each surface on it is
/// told it left, and the `wl_output` and `xdg_output` objects of it are
/// left inert. Answers with its global, to take away once clients had
/// time to see it go.
pub fn withdraw(output: &Output) -> Option<GlobalId> {
    output.leave_all();
    let mut inner = output.inner();
    inner.wl_outputs.clear();
    inner.xdg_outputs.clear();
    inner.global.take().map(|(global, _)| global)
}

pub(super) fn output_of(output: &WlOutput) -> Option<Output> {
    output.data::<Object>()?.of.output()
}

#[derive(Debug, Clone)]
struct Of {
    output: WeakOutput,
    given: u64,
}

impl Of {
    fn output(&self) -> Option<Output> {
        self.output.upgrade().filter(|output| {
            output
                .inner()
                .global
                .as_ref()
                .is_some_and(|(_, given)| *given == self.given)
        })
    }
}

#[derive(Debug)]
struct Global(Of);

impl Binds<WlOutput> for Global {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        client: &Client,
        resource: New<WlOutput>,
        data_init: &mut DataInit<'_, State>,
    ) {
        let object = data_init.init(
            resource,
            Object {
                of: self.0.clone(),
                told_scale: Mutex::new(0),
            },
        );
        // One bound as the display left the layout is of nothing.
        let Some(output) = self.0.output() else {
            return;
        };
        let mut inner = output.inner();
        send_geometry(&object, &inner);
        if let Some(mode) = inner.current_mode {
            send_mode(&object, &inner, mode);
        }
        retell_scale(&object, &inner);
        if object.version() >= 4 {
            object.name(inner.name.clone());
            object.description(inner.description.clone());
        }
        if object.version() >= 2 {
            object.done();
        }
        inner.wl_outputs.push(object.downgrade());
        let entered = inner
            .entered
            .values()
            .filter_map(|surface| surface.upgrade().ok())
            .filter(|surface| surface.client().as_ref() == Some(client));
        for surface in entered {
            surface.enter(&object);
        }
    }

    fn can_view(&self, _client: &Client) -> bool {
        true
    }
}

#[derive(Debug)]
struct Object {
    of: Of,
    told_scale: Mutex<i32>,
}

impl Requests<WlOutput> for Object {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &WlOutput,
        _request: wl_output::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
    }

    fn destroyed(&self, _state: &mut State, _client: ClientId, resource: &WlOutput) {
        if let Some(output) = self.of.output() {
            output
                .inner()
                .wl_outputs
                .retain(|object| object.id() != resource.id());
        }
    }
}

pub(super) struct Told {
    mode: Option<Mode>,
    location: Point<i32, Logical>,
    transform: Transform,
}

impl Told {
    pub(super) fn of(inner: &Inner) -> Self {
        Self {
            mode: inner.current_mode,
            location: inner.location,
            transform: inner.transform,
        }
    }
}

pub(super) fn tell_changes(inner: &Inner, before: &Told, told_xdg: &[ObjectId]) {
    let now = Told::of(inner);
    let mode = now.mode.filter(|_| now.mode != before.mode);
    let geometry = now.location != before.location || now.transform != before.transform;
    for object in inner
        .wl_outputs
        .iter()
        .filter_map(|object| object.upgrade().ok())
    {
        if let Some(mode) = mode {
            send_mode(&object, inner, mode);
        }
        if geometry {
            send_geometry(&object, inner);
        }
        let rescaled = retell_scale(&object, inner);
        let told = mode.is_some() || geometry || rescaled || told_xdg.contains(&object.id());
        if told && object.version() >= 2 {
            object.done();
        }
    }
}

fn retell_scale(object: &WlOutput, inner: &Inner) -> bool {
    let Some(data) = object.data::<Object>() else {
        return false;
    };
    // Xwayland's pixels are already scaled by its client scale.
    let scale = (f64::from(inner.integer_scale()) / client_scale(object))
        .max(1.0)
        .ceil() as i32;
    let mut told = data.told_scale.lock().expect("a wl_output's scale");
    if std::mem::replace(&mut *told, scale) == scale {
        return false;
    }
    if object.version() >= 2 {
        object.scale(scale);
    }
    true
}

fn send_geometry(object: &WlOutput, inner: &Inner) {
    let physical = &inner.physical;
    object.geometry(
        inner.location.x,
        inner.location.y,
        physical.size.w,
        physical.size.h,
        physical.subpixel.into(),
        physical.make.clone(),
        physical.model.clone(),
        wl_transform(inner.transform),
    );
}

fn send_mode(object: &WlOutput, inner: &Inner, mode: Mode) {
    let mut flags = wl_output::Mode::Current;
    if inner.preferred_mode == Some(mode) {
        flags |= wl_output::Mode::Preferred;
    }
    object.mode(flags, mode.size.w, mode.size.h, mode.refresh);
}

impl From<Subpixel> for wl_output::Subpixel {
    fn from(subpixel: Subpixel) -> Self {
        match subpixel {
            Subpixel::Unknown => Self::Unknown,
            Subpixel::None => Self::None,
            Subpixel::HorizontalRgb => Self::HorizontalRgb,
            Subpixel::HorizontalBgr => Self::HorizontalBgr,
            Subpixel::VerticalRgb => Self::VerticalRgb,
            Subpixel::VerticalBgr => Self::VerticalBgr,
        }
    }
}
