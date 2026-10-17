//! How clients hand over what they draw, beyond shared memory: buffers on
//! the GPU (linux-dmabuf) and when the GPU is done with them (linux-drm-
//! syncobj), buffers of a single pixel, shown at a size of their choosing
//! (viewporter) as at scales between whole ones (fractional-scale), and when
//! it was shown (presentation-time).

use std::os::fd::OwnedFd;

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use smithay::{
    backend::allocator::{
        Buffer as _,
        dmabuf::{Dmabuf, DmabufSource},
    },
    reexports::{
        calloop::{EventSource, Interest},
        wayland_server::{
            Client, DataInit, DisplayHandle, Resource,
            protocol::{
                wl_buffer::{self, WlBuffer},
                wl_surface::WlSurface,
            },
        },
    },
    utils::{Buffer, Size},
    wayland::Dispatch2,
};

use crate::compositor::{
    Blocker, BlockerState, BufferAssignment, SurfaceAttributes, add_blocker, add_pre_commit_hook,
    with_states,
};
use crate::{
    backend::Gpu,
    dmabuf::{self, dmabuf_of},
    state::State,
    syncobj,
};

/// Offers every way of handing buffers over. Explicit sync is offered with
/// `syncobj_device` to import timelines on, when it can wait for them.
pub fn create_globals(display: &DisplayHandle, gpu: &Gpu, syncobj_device: Option<OwnedFd>) {
    dmabuf::create_global(display, gpu.dmabuf_formats(), gpu.dmabuf_feedback());
    if let Some(device) = syncobj_device {
        syncobj::create_global(display, device);
    }
    crate::shm::create_global(display, &gpu.renderer.memory_formats());
    crate::single_pixel::create_global(display);
    crate::viewporter::create_global(display);
    crate::scales::fractional::create_global(display);
    crate::presentation::create_global(display);
}

/// A buffer refused as it was made, its client ended for it.
#[derive(Debug)]
pub struct Refused;

impl Dispatch2<WlBuffer, State> for Refused {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &WlBuffer,
        _request: wl_buffer::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
    }
}

/// The size of a buffer in memory, on the GPU or of a single pixel.
pub fn dimensions(buffer: &WlBuffer) -> Option<Size<i32, Buffer>> {
    if let Some(shm) = crate::shm::buffer_of(buffer) {
        return Some(shm.size());
    }
    if let Some(dmabuf) = dmabuf_of(buffer) {
        return Some(dmabuf.size());
    }
    crate::single_pixel::pixel_of(buffer).map(|_| Size::from((1, 1)))
}

struct Unwritten(Dmabuf);

impl Blocker for Unwritten {
    fn state(&self) -> BlockerState {
        let written = self.0.handles().all(|plane| {
            let mut fds = [PollFd::new(&plane, PollFlags::IN)];
            matches!(poll(&mut fds, Some(&Timespec::default())), Ok(1))
        });
        if written {
            BlockerState::Released
        } else {
            BlockerState::Pending
        }
    }
}

impl State {
    pub(crate) fn wait_for_buffers_drawn(surface: &WlSurface) {
        add_pre_commit_hook(surface, |state, surface| {
            let buffer = with_states(surface, |states| {
                if syncobj::is_explicit(states) {
                    return None;
                }
                match &states
                    .cached_state
                    .get::<SurfaceAttributes>()
                    .pending()
                    .buffer
                {
                    Some(BufferAssignment::NewBuffer(buffer)) => Some(buffer.clone()),
                    _ => None,
                }
            });
            if let Some(client) = surface.client()
                && let Some(dmabuf) = buffer.as_ref().and_then(dmabuf_of)
                // Drawn already, it is taken at once.
                && let Ok(source) = DmabufSource::new(dmabuf.clone(), Interest::READ)
            {
                state.block_until(surface, client, source, Unwritten(dmabuf.clone()));
            }
        });
    }

    pub(crate) fn block_until<S>(
        &self,
        surface: &WlSurface,
        client: Client,
        source: S,
        blocker: impl Blocker + Send + 'static,
    ) -> bool
    where
        S: EventSource<Event = (), Ret = std::io::Result<()>> + 'static,
    {
        let id = surface.id().protocol_id();
        let waiting = self.loop_handle.insert_source(source, move |(), _, state| {
            state
                .backend
                .log_event("drawn", format_args!("surface={id}"));
            crate::compositor::blocker_cleared(state, &client);
            Ok(())
        });
        if waiting.is_ok() {
            add_blocker(surface, blocker);
        }
        waiting.is_ok()
    }
}
