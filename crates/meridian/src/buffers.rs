//! How clients hand over what they draw, beyond shared memory: buffers on
//! the GPU (linux-dmabuf) and when the GPU is done with them (linux-drm-
//! syncobj), buffers of a single pixel, shown at a size of their choosing
//! (viewporter) as at scales between whole ones (fractional-scale), and when
//! it was shown (presentation-time).

use std::os::fd::OwnedFd;

use smithay::{
    backend::allocator::{Buffer as _, dmabuf::Dmabuf},
    reexports::{
        calloop::{EventSource, Interest},
        wayland_server::{
            Client, DisplayHandle, Resource,
            protocol::{wl_buffer::WlBuffer, wl_surface::WlSurface},
        },
    },
    utils::{Buffer, Size},
    wayland::{
        compositor::{
            Blocker, BufferAssignment, CompositorHandler, SurfaceAttributes, add_blocker,
            add_pre_commit_hook, with_states,
        },
        dmabuf::{DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier, get_dmabuf},
    },
};

use crate::{backend::Gpu, state::State, syncobj};

#[derive(Debug)]
pub struct Buffers {
    dmabuf: DmabufState,
    _dmabuf_global: DmabufGlobal,
}

impl Buffers {
    /// Explicit sync is offered with `syncobj_device` to import timelines
    /// on, when it can wait for them.
    pub fn new(display: &DisplayHandle, gpu: &Gpu, syncobj_device: Option<OwnedFd>) -> Self {
        let mut dmabuf = DmabufState::new();
        let global = match gpu.dmabuf_feedback() {
            Some(feedback) => {
                dmabuf.create_global_with_default_feedback::<State>(display, &feedback)
            }
            None => dmabuf.create_global::<State>(display, gpu.dmabuf_formats()),
        };
        if let Some(device) = syncobj_device {
            syncobj::create_global(display, device);
        }
        crate::shm::create_global(display, &gpu.renderer.memory_formats());
        crate::single_pixel::create_global(display);
        crate::viewporter::create_global(display);
        crate::scales::fractional::create_global(display);
        crate::presentation::create_global(display);
        Self {
            dmabuf,
            _dmabuf_global: global,
        }
    }
}

/// The size of a buffer in memory, on the GPU or of a single pixel.
pub fn dimensions(buffer: &WlBuffer) -> Option<Size<i32, Buffer>> {
    if let Some(shm) = crate::shm::buffer_of(buffer) {
        return Some(shm.size());
    }
    if let Ok(dmabuf) = get_dmabuf(buffer) {
        return Some(dmabuf.size());
    }
    crate::single_pixel::pixel_of(buffer).map(|_| Size::from((1, 1)))
}

impl State {
    pub(crate) fn wait_for_buffers_drawn(surface: &WlSurface) {
        add_pre_commit_hook::<Self, _>(surface, |state, _, surface| {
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
                && let Some(dmabuf) = buffer.as_ref().and_then(|buffer| get_dmabuf(buffer).ok())
                // Drawn already, it is taken at once.
                && let Ok((blocker, source)) = dmabuf.generate_blocker(Interest::READ)
            {
                state.block_until(surface, client, source, blocker);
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
            let display = state.display.clone();
            state
                .client_compositor_state(&client)
                .blocker_cleared(state, &display);
            Ok(())
        });
        if waiting.is_ok() {
            add_blocker(surface, blocker);
        }
        waiting.is_ok()
    }
}

impl DmabufHandler for State {
    fn dmabuf_state(&mut self) -> &mut DmabufState {
        &mut self.buffers.dmabuf
    }

    fn dmabuf_imported(
        &mut self,
        _global: &DmabufGlobal,
        dmabuf: Dmabuf,
        notifier: ImportNotifier,
    ) {
        if self.backend.gpu_mut().import_dmabuf(&dmabuf) {
            let _ = notifier.successful::<State>();
        } else {
            notifier.failed();
        }
    }
}
