//! xdg-toplevel-tag: what an app calls a window of its, which stays as its
//! title changes, for window rules to tell its windows apart. The
//! description it may give is for people, and Meridian shows none.

use std::sync::Mutex;

use smithay::{
    reexports::{
        wayland_protocols::xdg::toplevel_tag::v1::server::xdg_toplevel_tag_manager_v1::{
            self, XdgToplevelTagManagerV1,
        },
        wayland_server::{Client, DataInit, DisplayHandle, New, protocol::wl_surface::WlSurface},
    },
    wayland::{Dispatch2, GlobalDispatch2},
};

use crate::compositor::with_states;
use crate::state::State;

const VERSION: u32 = 1;

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, XdgToplevelTagManagerV1, _>(VERSION, Tags);
}

#[derive(Debug, Default)]
struct Tag(Mutex<String>);

/// The tag of the toplevel `surface` is, empty while it has none.
pub fn tag_of(surface: &WlSurface) -> String {
    with_states(surface, |states| {
        states
            .data_map
            .get::<Tag>()
            .map(|tag| tag.0.lock().expect("the tag").clone())
            .unwrap_or_default()
    })
}

#[derive(Debug)]
struct Tags;

impl GlobalDispatch2<XdgToplevelTagManagerV1, State> for Tags {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<XdgToplevelTagManagerV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Tags);
    }
}

impl Dispatch2<XdgToplevelTagManagerV1, State> for Tags {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &XdgToplevelTagManagerV1,
        request: xdg_toplevel_tag_manager_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        let xdg_toplevel_tag_manager_v1::Request::SetToplevelTag { toplevel, tag } = request else {
            return;
        };
        // A toplevel already destroyed has no surface left to tag.
        let Some(toplevel) = crate::xdg::Toplevel::from_object(&toplevel) else {
            return;
        };
        with_states(toplevel.wl_surface(), |states| {
            states.data_map.insert_if_missing_threadsafe(Tag::default);
            if let Some(held) = states.data_map.get::<Tag>() {
                *held.0.lock().expect("the tag") = tag;
            }
        });
    }
}
