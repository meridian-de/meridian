//! `wl_compositor` and `wl_subcompositor`: surfaces, their double-buffered
//! state and their commits, subsurfaces and regions.
//!
//! A commit makes a content update of a surface's pending state. A
//! synchronized subsurface's updates wait for its parent's next commit and
//! are applied with it; every other update is applied once what blocks it
//! is through, in the order each surface committed.

mod cache;
mod region;
mod subsurface;
mod surface;
mod transaction;
mod tree;

use std::{
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use wayland_server::{
    Client, DataInit, DisplayHandle, New, Resource,
    backend::protocol::ProtocolError,
    protocol::{
        wl_compositor::{self, WlCompositor},
        wl_subcompositor::WlSubcompositor,
        wl_surface::WlSurface,
    },
};

use crate::{
    dispatch::{Binds, Requests},
    geometry::{Logical, Rectangle},
    state::{ClientState, State},
};

#[cfg(test)]
pub use self::region::RectangleKind;
pub use self::{
    cache::Cacheable,
    region::{RegionAttributes, region_of},
    surface::{
        BufferAssignment, Damage, SurfaceAttributes, SurfaceData, add_blocker,
        add_destruction_hook, add_pre_commit_hook, attaches, get_role, give_role,
        remove_pre_commit_hook, send_surface_state, set_role_object, with_states,
    },
    transaction::{Barrier, Blocker, BlockerState},
    tree::{
        TraversalAction, get_parent, is_sync_subsurface, with_surface_tree_downward,
        with_surface_tree_upward,
    },
};
use self::{
    region::Region,
    subsurface::Subcompositor,
    surface::Surface,
    transaction::{Crowded, MAX_WAITING, MAX_WAITING_FOR_CLIENT, Queue, Transaction},
};

const VERSION: u32 = 6;

pub fn create_globals(display: &DisplayHandle) {
    display.create_global::<State, WlCompositor, _>(VERSION, Global);
    display.create_global::<State, WlSubcompositor, _>(1, Global);
}

/// What a surface is to the compositor, given once for its whole life.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Subsurface,
    XdgToplevel,
    XdgPopup,
    Layer,
    Lock,
    Xwayland,
    InputPopup,
    Cursor,
    ToolCursor,
    DragIcon,
}

/// A pre-commit hook, to take away again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HookId(u64);

impl HookId {
    fn next() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

/// What a client's surfaces share: the scale its coordinates are at, and
/// its updates waiting to be applied.
#[derive(Debug)]
pub struct ClientCompositor {
    scale: Mutex<f64>,
    waiting: Mutex<Queue>,
}

impl Default for ClientCompositor {
    fn default() -> Self {
        Self {
            scale: Mutex::new(1.0),
            waiting: Mutex::new(Queue::default()),
        }
    }
}

impl ClientCompositor {
    /// Sets how many of Meridian's logical pixels make one of the client's,
    /// for Xwayland, whose X11 clients see the scale of its pixels.
    pub fn set_client_scale(&self, scale: f64) {
        *self.scale.lock().expect("a client's scale") = scale;
    }

    pub fn client_scale(&self) -> f64 {
        *self.scale.lock().expect("a client's scale")
    }
}

/// The scale a client's coordinates are at.
pub fn client_scale(client: &Client) -> f64 {
    client
        .get_data::<ClientState>()
        .map_or(1.0, |data| data.compositor.client_scale())
}

/// The scale the coordinates of a surface's client are at.
pub fn client_scale_of(surface: &WlSurface) -> f64 {
    surface.client().map_or(1.0, |client| client_scale(&client))
}

pub(crate) fn from_client_rect(
    rect: Rectangle<i32, Logical>,
    scale: f64,
) -> Rectangle<i32, Logical> {
    from_client(rect.loc.x, rect.loc.y, rect.size.w, rect.size.h, scale)
}

pub(crate) fn to_client_rect(rect: Rectangle<i32, Logical>, scale: f64) -> Rectangle<i32, Logical> {
    rect.to_f64().upscale(scale).to_i32_round()
}

fn from_client(x: i32, y: i32, width: i32, height: i32, scale: f64) -> Rectangle<i32, Logical> {
    let scaled = |value: i32| f64::from(value) / scale;
    Rectangle::<f64, Logical>::new(
        (scaled(x), scaled(y)).into(),
        (scaled(width), scaled(height)).into(),
    )
    .to_i32_round()
}

/// Applies the updates of `client` that waited and are through: to be
/// called once something they waited for is. Reports whether any update ran.
pub fn blocker_cleared(state: &mut State, client: &Client) -> bool {
    let Some(data) = client.get_data::<ClientState>() else {
        return false;
    };
    let ready = data
        .compositor
        .waiting
        .lock()
        .expect("a client's waiting updates")
        .take_ready();
    let applied = !ready.is_empty();
    if applied {
        state.backend.update_let_through();
    }
    for transaction in ready {
        surface::apply(state, transaction);
    }
    applied
}

/// Applies the updates of `client` that are ready, and those that wait
/// only for GPU work on their buffers that lately ended within `within`,
/// which the GPU work reading them waits for in their place: whether any
/// was, and whether the client still has updates waiting.
pub fn take_unfinished(state: &mut State, client: &Client, within: Duration) -> (bool, bool) {
    let Some(data) = client.get_data::<ClientState>() else {
        return (false, false);
    };
    let (ready, waiting) = {
        let mut waiting = data
            .compositor
            .waiting
            .lock()
            .expect("a client's waiting updates");
        (waiting.take_unfinished(within), !waiting.is_empty())
    };
    let any = !ready.is_empty();
    for transaction in ready {
        surface::apply(state, transaction);
    }
    (any, waiting)
}

const NO_MEMORY: u32 = 2;

fn queue(state: &mut State, client: Option<&Client>, transaction: Transaction) {
    let Some(client) = client else {
        return;
    };
    let Some(data) = client.get_data::<ClientState>() else {
        return;
    };
    let (ready, crowded) = {
        let mut waiting = data
            .compositor
            .waiting
            .lock()
            .expect("a client's waiting updates");
        waiting.push(transaction);
        (waiting.take_ready(), waiting.crowded().cloned())
    };
    if let Some(crowded) = crowded {
        let message = match crowded {
            Crowded::Surface(surface) => format!(
                "more than {MAX_WAITING} updates of wl_surface@{} wait",
                surface.protocol_id()
            ),
            Crowded::Client => format!("more than {MAX_WAITING_FOR_CLIENT} updates wait"),
        };
        client.kill(
            &state.display,
            ProtocolError {
                code: NO_MEMORY,
                object_id: 1,
                object_interface: "wl_display".to_owned(),
                message,
            },
        );
        return;
    }
    if !ready.is_empty() {
        state.backend.update_let_through();
    }
    for transaction in ready {
        surface::apply(state, transaction);
    }
}

#[derive(Debug)]
struct Global;

impl Binds<WlCompositor> for Global {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<WlCompositor>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Compositor);
    }

    fn can_view(&self, _client: &Client) -> bool {
        true
    }
}

impl Binds<WlSubcompositor> for Global {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<WlSubcompositor>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Subcompositor);
    }

    fn can_view(&self, _client: &Client) -> bool {
        true
    }
}

#[derive(Debug)]
struct Compositor;

impl Requests<WlCompositor> for Compositor {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        _resource: &WlCompositor,
        request: wl_compositor::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        match request {
            wl_compositor::Request::CreateSurface { id } => {
                let surface = data_init.init(id, Surface::new());
                state.new_surface(&surface);
            }
            wl_compositor::Request::CreateRegion { id } => {
                data_init.init(id, Region::default());
            }
            _ => {}
        }
    }
}
