//! How clients hand over what they draw, beyond shared memory: buffers on
//! the GPU (linux-dmabuf) and when the GPU is done with them (linux-drm-
//! syncobj), buffers of a single pixel, shown at a size of their choosing
//! (viewporter) as at scales between whole ones (fractional-scale), and when
//! it was shown (presentation-time).

use smithay::{
    backend::{allocator::dmabuf::Dmabuf, drm::DrmDeviceFd},
    reexports::{
        calloop::{EventSource, Interest},
        wayland_server::{Client, DisplayHandle, Resource, protocol::wl_surface::WlSurface},
    },
    utils::{ClockSource, Monotonic},
    wayland::{
        compositor::{
            Blocker, BufferAssignment, CompositorHandler, SurfaceAttributes, add_blocker,
            add_pre_commit_hook, with_states,
        },
        dmabuf::{DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier, get_dmabuf},
        drm_syncobj::{
            DrmSyncobjCachedState, DrmSyncobjHandler, DrmSyncobjState, supports_syncobj_eventfd,
        },
        fractional_scale::FractionalScaleManagerState,
        presentation::PresentationState,
        single_pixel_buffer::SinglePixelBufferState,
        viewporter::ViewporterState,
    },
};
use tracing::warn;

use crate::{backend::Gpu, state::State};

#[derive(Debug)]
pub struct Buffers {
    dmabuf: DmabufState,
    _dmabuf_global: DmabufGlobal,
    syncobj: Option<DrmSyncobjState>,
    _single_pixel: SinglePixelBufferState,
    _viewporter: ViewporterState,
    _fractional_scale: FractionalScaleManagerState,
    _presentation: PresentationState,
}

impl Buffers {
    /// Explicit sync is offered with `syncobj_device` to import timelines
    /// on, when it can wait for them.
    pub fn new(display: &DisplayHandle, gpu: &Gpu, syncobj_device: Option<DrmDeviceFd>) -> Self {
        let mut dmabuf = DmabufState::new();
        let global = match gpu.dmabuf_feedback() {
            Some(feedback) => {
                dmabuf.create_global_with_default_feedback::<State>(display, &feedback)
            }
            None => dmabuf.create_global::<State>(display, gpu.dmabuf_formats()),
        };
        let syncobj = syncobj_device
            .filter(supports_syncobj_eventfd)
            .map(|device| DrmSyncobjState::new::<State>(display, device));
        Self {
            dmabuf,
            _dmabuf_global: global,
            syncobj,
            _single_pixel: SinglePixelBufferState::new::<State>(display),
            _viewporter: ViewporterState::new::<State>(display),
            _fractional_scale: FractionalScaleManagerState::new::<State>(display),
            _presentation: PresentationState::new::<State>(display, Monotonic::ID as u32),
        }
    }
}

impl DrmSyncobjHandler for State {
    fn drm_syncobj_state(&mut self) -> Option<&mut DrmSyncobjState> {
        self.buffers.syncobj.as_mut()
    }
}

impl State {
    pub(crate) fn wait_for_buffers_drawn(surface: &WlSurface) {
        add_pre_commit_hook::<Self, _>(surface, |state, _, surface| {
            let (buffer, acquire) = with_states(surface, |states| {
                let buffer = match &states
                    .cached_state
                    .get::<SurfaceAttributes>()
                    .pending()
                    .buffer
                {
                    Some(BufferAssignment::NewBuffer(buffer)) => Some(buffer.clone()),
                    _ => None,
                };
                let mut syncobj = states.cached_state.get::<DrmSyncobjCachedState>();
                let acquire = buffer
                    .is_some()
                    .then(|| syncobj.pending().acquire_point.clone())
                    .flatten();
                (buffer, acquire)
            });
            let Some(client) = surface.client() else {
                return;
            };
            if let Some(acquire) = acquire {
                match acquire.generate_blocker() {
                    Ok((blocker, source)) => state.block_until(surface, client, source, blocker),
                    Err(error) => warn!("cannot wait for a buffer to be drawn: {error}"),
                }
            } else if let Some(dmabuf) = buffer.as_ref().and_then(|buffer| get_dmabuf(buffer).ok())
                // Drawn already, it is taken at once.
                && let Ok((blocker, source)) = dmabuf.generate_blocker(Interest::READ)
            {
                state.block_until(surface, client, source, blocker);
            }
        });
    }

    fn block_until<S>(
        &self,
        surface: &WlSurface,
        client: Client,
        source: S,
        blocker: impl Blocker + Send + 'static,
    ) where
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
