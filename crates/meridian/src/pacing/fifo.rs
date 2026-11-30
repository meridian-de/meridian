//! fifo: a content update held back until the one before it was on screen
//! for a refresh, as games presenting in FIFO mode ask.

use wayland_protocols::wp::fifo::v1::server::{
    wp_fifo_manager_v1::{self, WpFifoManagerV1},
    wp_fifo_v1::{self, WpFifoV1},
};
use wayland_server::{
    Client, DataInit, DisplayHandle, New, Resource, protocol::wl_surface::WlSurface,
};

use crate::{
    compositor::{
        Barrier, Cacheable, SurfaceData, add_blocker, add_destruction_hook, add_pre_commit_hook,
        is_sync_subsurface, with_states,
    },
    dispatch::{Binds, Requests},
    extension::attach,
    state::State,
};

const VERSION: u32 = 1;

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, WpFifoManagerV1, _>(VERSION, Manager);
}

#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct Asked {
    set: bool,
    wait: bool,
}

impl Cacheable for Asked {
    fn commit(&mut self) -> Self {
        std::mem::take(self)
    }
}

#[derive(Debug, Default)]
pub(crate) struct Raised(Option<Barrier>);

impl Cacheable for Raised {
    fn commit(&mut self) -> Self {
        Self(self.0.clone())
    }

    fn merge_into(mut self, into: &mut Self) {
        let Some(barrier) = self.0.take() else {
            return;
        };
        if into.0.as_ref() == Some(&barrier) || barrier.is_signaled() {
            return;
        }
        if let Some(lowered) = into.0.replace(barrier) {
            lowered.signal();
        }
    }
}

/// Lowers the barrier a surface's update on screen raised, at a refresh:
/// whether there was one.
pub fn lower(states: &SurfaceData) -> bool {
    states
        .cached_state
        .get::<Raised>()
        .current()
        .0
        .take()
        .inspect(Barrier::signal)
        .is_some()
}

/// Whether the barrier a surface's update on screen raised is still up.
pub fn raised(states: &SurfaceData) -> bool {
    states
        .cached_state
        .get::<Raised>()
        .current()
        .0
        .as_ref()
        .is_some_and(|barrier| !barrier.is_signaled())
}

fn hold(_state: &mut State, surface: &WlSurface) {
    let waiting = with_states(surface, |states| {
        let asked = *states.cached_state.get::<Asked>().pending();
        let mut raised = states.cached_state.get::<Raised>();
        let waiting = asked.wait.then(|| raised.pending().0.take()).flatten();
        if asked.set {
            raised.pending().0 = Some(Barrier::new(false));
        }
        waiting
    });
    // A synchronized subsurface goes with its parent's update, never held
    // on its own.
    if let Some(barrier) = waiting
        && !barrier.is_signaled()
        && !is_sync_subsurface(surface)
    {
        add_blocker(surface, barrier);
    }
}

#[derive(Debug)]
struct Holding;

#[derive(Debug)]
struct Manager;

impl Binds<WpFifoManagerV1> for Manager {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<WpFifoManagerV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Manager);
    }

    fn can_view(&self, _client: &Client) -> bool {
        true
    }
}

impl Requests<WpFifoManagerV1> for Manager {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &WpFifoManagerV1,
        request: wp_fifo_manager_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        let wp_fifo_manager_v1::Request::GetFifo { id, surface } = request else {
            return;
        };
        let object = data_init.init(id, Fifo(surface.clone()));
        if !attach(&surface, &object) {
            resource.post_error(
                wp_fifo_manager_v1::Error::AlreadyExists,
                "the surface has a fifo object",
            );
            return;
        }
        let first = with_states(&surface, |states| {
            states.data_map.insert_if_missing(|| Holding)
        });
        if first {
            add_pre_commit_hook(&surface, hold);
            state.fifo_surfaces += 1;
            add_destruction_hook(&surface, |state, _| state.fifo_surfaces -= 1);
        }
    }
}

#[derive(Debug)]
struct Fifo(WlSurface);

impl Requests<WpFifoV1> for Fifo {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        resource: &WpFifoV1,
        request: wp_fifo_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        let ask: fn(&mut Asked) = match request {
            wp_fifo_v1::Request::SetBarrier => |asked| asked.set = true,
            wp_fifo_v1::Request::WaitBarrier => |asked| asked.wait = true,
            // What the object asked of updates already made stays.
            _ => return,
        };
        if !self.0.is_alive() {
            resource.post_error(
                wp_fifo_v1::Error::SurfaceDestroyed,
                "the surface was destroyed",
            );
            return;
        }
        with_states(&self.0, |states| {
            ask(states.cached_state.get::<Asked>().pending());
        });
    }
}
