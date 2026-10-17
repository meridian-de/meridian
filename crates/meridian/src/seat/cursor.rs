//! Surfaces clients draw the cursor with, for the pointer or a tablet tool:
//! the point of the image that is the pointer's, moved as the client
//! attaches buffers at an offset.

use std::sync::Mutex;

use crate::compositor::{Role, SurfaceAttributes, get_role, with_states};
use smithay::{
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Logical, Point},
};

#[derive(Debug, Default)]
struct Hotspot(Mutex<Point<i32, Logical>>);

pub fn set_hotspot(surface: &WlSurface, hotspot: Point<i32, Logical>) {
    with_states(surface, |states| {
        let data = &states.data_map;
        data.insert_if_missing_threadsafe(Hotspot::default);
        if let Some(held) = data.get::<Hotspot>() {
            *held.0.lock().expect("the cursor's hotspot") = hotspot;
        }
    });
}

pub fn hotspot(surface: &WlSurface) -> Point<i32, Logical> {
    with_states(surface, |states| {
        states
            .data_map
            .get::<Hotspot>()
            .map(|held| *held.0.lock().expect("the cursor's hotspot"))
            .unwrap_or_default()
    })
}

/// A cursor surface's buffer attached at an offset moves the image that
/// way, the pointer staying where it is: the hotspot moves the other way.
/// The offset is in the client's coordinates, `client_scale` times
/// logical.
pub fn committed(surface: &WlSurface, client_scale: f64) {
    if !matches!(get_role(surface), Some(Role::Cursor | Role::ToolCursor)) {
        return;
    }
    with_states(surface, |states| {
        let moved = states
            .cached_state
            .get::<SurfaceAttributes>()
            .current()
            .buffer_delta
            .take();
        if let (Some(moved), Some(held)) = (moved, states.data_map.get::<Hotspot>()) {
            *held.0.lock().expect("the cursor's hotspot") -=
                moved.to_f64().downscale(client_scale).to_i32_round();
        }
    });
}
