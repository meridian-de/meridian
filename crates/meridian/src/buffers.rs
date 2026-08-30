//! How clients hand over what they draw, beyond shared memory: buffers on
//! the GPU (linux-dmabuf), buffers of a single pixel, shown at a size of
//! their choosing (viewporter), and when it was shown (presentation-time).

use smithay::{
    backend::allocator::dmabuf::Dmabuf,
    reexports::wayland_server::DisplayHandle,
    utils::{ClockSource, Monotonic},
    wayland::{
        dmabuf::{DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier},
        presentation::PresentationState,
        single_pixel_buffer::SinglePixelBufferState,
        viewporter::ViewporterState,
    },
};

use crate::{backend::headless::Headless, state::State};

#[derive(Debug)]
pub struct Buffers {
    dmabuf: DmabufState,
    _dmabuf_global: DmabufGlobal,
    _single_pixel: SinglePixelBufferState,
    _viewporter: ViewporterState,
    _presentation: PresentationState,
}

impl Buffers {
    pub fn new(display: &DisplayHandle, backend: &Headless) -> Self {
        let mut dmabuf = DmabufState::new();
        let global = match backend.dmabuf_feedback() {
            Some(feedback) => {
                dmabuf.create_global_with_default_feedback::<State>(display, &feedback)
            }
            None => dmabuf.create_global::<State>(display, backend.dmabuf_formats()),
        };
        Self {
            dmabuf,
            _dmabuf_global: global,
            _single_pixel: SinglePixelBufferState::new::<State>(display),
            _viewporter: ViewporterState::new::<State>(display),
            _presentation: PresentationState::new::<State>(display, Monotonic::ID as u32),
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
        if self.backend.import_dmabuf(&dmabuf) {
            let _ = notifier.successful::<State>();
        } else {
            notifier.failed();
        }
    }
}
