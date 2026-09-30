//! tearing-control: lets a surface present immediately after drawing
//! without waiting for the next refresh, for low-latency games. Only a window
//! in front over all of its output, fullscreen or covering it, is shown so.

use std::sync::atomic::{AtomicBool, Ordering};

use smithay::{
    output::Output,
    reexports::{
        wayland_protocols::wp::tearing_control::v1::server::{
            wp_tearing_control_manager_v1::{self, WpTearingControlManagerV1},
            wp_tearing_control_v1::{self, PresentationHint, WpTearingControlV1},
        },
        wayland_server::{
            Client, DataInit, DisplayHandle, New, Resource, WEnum, Weak, backend::ClientId,
            protocol::wl_surface::WlSurface,
        },
    },
    wayland::{
        Dispatch2, GlobalDispatch2,
        compositor::{Cacheable, with_states},
    },
};

use crate::{shell::output_area, state::State};

#[derive(Debug, Clone, Copy, Default)]
struct Hint {
    tearing: bool,
}

impl Cacheable for Hint {
    fn commit(&mut self, _display: &DisplayHandle) -> Self {
        *self
    }

    fn merge_into(self, into: &mut Self, _display: &DisplayHandle) {
        *into = self;
    }
}

/// Whether a surface has a tearing control, of which it may have one.
#[derive(Debug, Default)]
struct Controlled(AtomicBool);

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, WpTearingControlManagerV1, _>(1, ManagerGlobal);
}

/// Whether the surface asked to be shown as soon as it is drawn.
pub fn wants_tearing(surface: &WlSurface) -> bool {
    with_states(surface, |states| {
        states.cached_state.get::<Hint>().current().tearing
    })
}

impl State {
    /// Whether an output shows what it shows as soon as it is drawn: its
    /// front window is over all of it, fullscreen or covering it, and asked
    /// to be.
    pub fn tearing(&self, output: &Output) -> bool {
        let area = output_area(output);
        self.shell
            .windows
            .iter()
            .rev()
            .find(|window| self.shell.shows(window) && window.frame().overlaps(area))
            .is_some_and(|window| {
                (window.fullscreen() || window.covering.is_some())
                    && wants_tearing(window.wl_surface())
            })
    }
}

#[derive(Debug)]
struct ManagerGlobal;

impl GlobalDispatch2<WpTearingControlManagerV1, State> for ManagerGlobal {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<WpTearingControlManagerV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Manager);
    }
}

#[derive(Debug)]
struct Manager;

impl Dispatch2<WpTearingControlManagerV1, State> for Manager {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        resource: &WpTearingControlManagerV1,
        request: wp_tearing_control_manager_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        let wp_tearing_control_manager_v1::Request::GetTearingControl { id, surface } = request
        else {
            return;
        };
        let taken = with_states(&surface, |states| {
            states
                .data_map
                .get_or_insert_threadsafe(Controlled::default)
                .0
                .swap(true, Ordering::Relaxed)
        });
        if taken {
            resource.post_error(
                wp_tearing_control_manager_v1::Error::TearingControlExists,
                "the surface already has a tearing control",
            );
            return;
        }
        data_init.init(id, Control(surface.downgrade()));
    }
}

#[derive(Debug)]
struct Control(Weak<WlSurface>);

impl Control {
    fn set(&self, tearing: bool) {
        if let Ok(surface) = self.0.upgrade() {
            with_states(&surface, |states| {
                states.cached_state.get::<Hint>().pending().tearing = tearing;
            });
        }
    }
}

impl Dispatch2<WpTearingControlV1, State> for Control {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &WpTearingControlV1,
        request: wp_tearing_control_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        match request {
            wp_tearing_control_v1::Request::SetPresentationHint { hint } => {
                self.set(hint == WEnum::Value(PresentationHint::Async));
            }
            wp_tearing_control_v1::Request::Destroy => self.set(false),
            _ => {}
        }
    }

    fn destroyed(&self, _state: &mut State, _client: ClientId, _resource: &WpTearingControlV1) {
        if let Ok(surface) = self.0.upgrade() {
            with_states(&surface, |states| {
                if let Some(controlled) = states.data_map.get::<Controlled>() {
                    controlled.0.store(false, Ordering::Relaxed);
                }
            });
        }
    }
}
