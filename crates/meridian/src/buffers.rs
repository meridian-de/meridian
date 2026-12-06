//! How clients hand over what they draw, beyond shared memory: buffers on
//! the GPU (linux-dmabuf) and when the GPU is done with them (linux-drm-
//! syncobj), buffers of a single pixel, shown at a size of their choosing
//! (viewporter) as at scales between whole ones (fractional-scale), and when
//! it was shown (presentation-time).

use std::{
    os::fd::{AsFd, OwnedFd},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use calloop::EventSource;
use meridian_vulkan::Access;
use wayland_server::{
    Client, DataInit, DisplayHandle, Resource,
    protocol::{
        wl_buffer::{self, WlBuffer},
        wl_surface::WlSurface,
    },
};

use crate::{
    backend::Gpu,
    compositor::{
        Blocker, BlockerState, BufferAssignment, SurfaceAttributes, add_blocker,
        add_pre_commit_hook, with_states,
    },
    dispatch::Requests,
    dmabuf::{self, Dmabuf, Written, dmabuf_of},
    geometry::{Buffer, Size},
    state::State,
    syncobj,
};

/// Offers every way of handing buffers over: dmabufs only on a GPU, and
/// explicit sync with them, with `syncobj_device` to import timelines on,
/// when it can wait for them.
pub fn create_globals(display: &DisplayHandle, gpu: &Gpu, syncobj_device: Option<OwnedFd>) {
    if gpu.node().is_some() {
        dmabuf::create_global(display, gpu.dmabuf_formats(), gpu.dmabuf_feedback());
        if let Some(device) = syncobj_device {
            syncobj::create_global(display, device);
        }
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

impl Requests<WlBuffer> for Refused {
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

struct Unwritten(Dmabuf, Arc<DrawnAfter>);

impl Blocker for Unwritten {
    fn state(&self) -> BlockerState {
        if self.0.written() {
            BlockerState::Released
        } else {
            BlockerState::Pending
        }
    }

    fn can_hand_to_gpu(&self, within: Duration) -> bool {
        self.1.within(within)
    }

    fn hand_to_gpu(&self, within: Duration) -> bool {
        self.1.within(within)
    }
}

#[derive(Debug, Default)]
pub(crate) struct DrawnAfter(Mutex<([Duration; KEPT], usize)>);

const KEPT: usize = 4;

impl DrawnAfter {
    pub(crate) fn of(surface: &WlSurface) -> Arc<Self> {
        with_states(surface, |states| {
            Arc::clone(states.data_map.get_or_insert(Arc::<Self>::default))
        })
    }

    fn drawn(&self, after: Duration) {
        let mut kept = self.0.lock().expect("the times buffers were drawn");
        let (times, next) = &mut *kept;
        times[*next] = after;
        *next = (*next + 1) % KEPT;
    }

    pub(crate) fn within(&self, within: Duration) -> bool {
        let kept = self.0.lock().expect("the times buffers were drawn");
        kept.0.iter().all(|after| *after <= within)
    }
}

pub(crate) fn fence_planes(dmabuf: &Dmabuf, sync_file: &OwnedFd) -> bool {
    dmabuf.planes().iter().all(|plane| {
        meridian_vulkan::import_sync_file(plane.fd.as_fd(), sync_file.as_fd(), Access::Write)
            .is_ok()
    })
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
                && let Some(source) = Written::new(dmabuf)
            {
                let drawn_after = DrawnAfter::of(surface);
                let blocker = Unwritten(dmabuf.clone(), Arc::clone(&drawn_after));
                state.block_until(surface, client, source, blocker, drawn_after);
            }
        });
    }

    pub(crate) fn block_until<S>(
        &mut self,
        surface: &WlSurface,
        client: Client,
        source: S,
        blocker: impl Blocker + Send + 'static,
        drawn_after: Arc<DrawnAfter>,
    ) -> bool
    where
        S: EventSource<Event = (), Ret = std::io::Result<()>> + 'static,
    {
        let id = surface.id().protocol_id();
        let committed = Instant::now();
        let held = client.clone();
        let waiting = self.loop_handle.insert_source(source, move |(), _, state| {
            drawn_after.drawn(committed.elapsed());
            state
                .backend
                .log_event("drawn", format_args!("surface={id}"));
            crate::compositor::blocker_cleared(state, &client);
            Ok(())
        });
        if waiting.is_err() {
            return false;
        }
        add_blocker(surface, blocker);
        if !self.unfinished.iter().any(|seen| seen.id() == held.id()) {
            self.unfinished.push(held);
        }
        true
    }

    pub(crate) fn take_unfinished(&mut self) -> bool {
        let within = self.refresh();
        let mut any = false;
        for client in std::mem::take(&mut self.unfinished) {
            let (taken, waiting) = crate::compositor::take_unfinished(self, &client, within);
            any |= taken;
            if waiting && !self.unfinished.iter().any(|seen| seen.id() == client.id()) {
                self.unfinished.push(client);
            }
        }
        any
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::DrawnAfter;

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn buffers_lately_drawn_within_a_time_are_until_one_of_the_last_few_is_not() {
        let drawn = DrawnAfter::default();
        assert!(drawn.within(8 * MS), "none drawn late yet");
        drawn.drawn(3 * MS);
        drawn.drawn(20 * MS);
        assert!(!drawn.within(8 * MS));
        for _ in 0..3 {
            drawn.drawn(4 * MS);
        }
        assert!(!drawn.within(8 * MS), "still among the last few");
        drawn.drawn(4 * MS);
        assert!(drawn.within(8 * MS));
    }
}
