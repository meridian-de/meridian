//! Pictures of displays over ext-image-copy-capture, copied by the
//! compositor straight into GPU buffers GTK draws from.

use std::{
    future::Future,
    sync::{Arc, Mutex},
    task::{Poll, Waker},
};

use meridian_capture::{Buffer, CaptureError, Constraints, Picture};
use wayland_client::{
    Connection, Dispatch, QueueHandle, WEnum, delegate_noop,
    globals::GlobalList,
    protocol::{wl_output::Transform, wl_shm::WlShm},
};
use wayland_protocols::{
    ext::{
        image_capture_source::v1::client::{
            ext_image_capture_source_v1::ExtImageCaptureSourceV1,
            ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1,
        },
        image_copy_capture::v1::client::{
            ext_image_copy_capture_frame_v1::{self, ExtImageCopyCaptureFrameV1},
            ext_image_copy_capture_manager_v1::{ExtImageCopyCaptureManagerV1, Options},
            ext_image_copy_capture_session_v1::{self, ExtImageCopyCaptureSessionV1},
        },
    },
    wp::linux_dmabuf::zv1::client::{
        zwp_linux_buffer_params_v1::ZwpLinuxBufferParamsV1, zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
    },
};

use super::{State, Wayland};

pub(super) struct Capture {
    sources: ExtOutputImageCaptureSourceManagerV1,
    copy: ExtImageCopyCaptureManagerV1,
    dmabuf: Option<ZwpLinuxDmabufV1>,
    shm: WlShm,
}

pub(super) fn capture(globals: &GlobalList, handle: &QueueHandle<State>) -> Option<Capture> {
    Some(Capture {
        sources: globals.bind(handle, 1..=1, ()).ok()?,
        copy: globals.bind(handle, 1..=1, ()).ok()?,
        dmabuf: globals.bind(handle, 3..=4, ()).ok(),
        shm: globals.bind(handle, 1..=1, ()).ok()?,
    })
}

struct Copying {
    dmabuf: Option<ZwpLinuxDmabufV1>,
    shm: WlShm,
    progress: Mutex<Progress>,
}

#[derive(Default)]
struct Progress {
    constraints: Constraints,
    source: Option<ExtImageCaptureSourceV1>,
    session: Option<ExtImageCopyCaptureSessionV1>,
    buffer: Option<Buffer>,
    transform: Option<Transform>,
    copied: Option<Result<(), CaptureError>>,
    waker: Option<Waker>,
}

impl Progress {
    fn finish(&mut self, outcome: Result<(), CaptureError>) {
        if let Some(session) = self.session.take() {
            session.destroy();
        }
        if let Some(source) = self.source.take() {
            source.destroy();
        }
        if outcome.is_err()
            && let Some(buffer) = self.buffer.take()
        {
            buffer.proxy.destroy();
        }
        self.copied = Some(outcome);
        if let Some(waker) = self.waker.take() {
            waker.wake();
        }
    }
}

impl Wayland {
    /// A picture of what the display plugged in at `connector` shows now,
    /// with the pointer when `pointer`; none when the compositor gives no
    /// pictures of outputs, or has no such display.
    pub fn picture_output(
        &self,
        connector: &str,
        pointer: bool,
    ) -> Option<impl Future<Output = Result<Picture, CaptureError>> + use<>> {
        let capture = self.capture.as_ref()?;
        let output = self.display.output(connector)?;
        let handle = self.state.borrow().handle.clone();
        let copying = Arc::new(Copying {
            dmabuf: capture.dmabuf.clone(),
            shm: capture.shm.clone(),
            progress: Mutex::default(),
        });
        let source = capture.sources.create_source(&output, &handle, ());
        let options = if pointer {
            Options::PaintCursors
        } else {
            Options::empty()
        };
        let session = capture
            .copy
            .create_session(&source, options, &handle, Arc::clone(&copying));
        {
            let mut progress = lock(&copying);
            progress.source = Some(source);
            progress.session = Some(session);
        }
        self.flush();
        Some(futures_util::future::poll_fn(move |context| {
            let mut progress = lock(&copying);
            match progress.copied.take() {
                Some(Ok(())) => {
                    let transform = progress.transform.unwrap_or(Transform::Normal);
                    let buffer = progress.buffer.take().ok_or(CaptureError::Gone)?;
                    Poll::Ready(
                        buffer
                            .texture()
                            .map(|texture| Picture { texture, transform }),
                    )
                }
                Some(Err(error)) => Poll::Ready(Err(error)),
                None => {
                    progress.waker = Some(context.waker().clone());
                    Poll::Pending
                }
            }
        }))
    }
}

fn lock(copying: &Copying) -> std::sync::MutexGuard<'_, Progress> {
    copying
        .progress
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Dispatch<ExtImageCopyCaptureSessionV1, Arc<Copying>> for State {
    fn event(
        state: &mut Self,
        session: &ExtImageCopyCaptureSessionV1,
        event: ext_image_copy_capture_session_v1::Event,
        copying: &Arc<Copying>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let mut progress = lock(copying);
        if progress.copied.is_some() || progress.buffer.is_some() {
            return;
        }
        match progress.constraints.hear(event) {
            None => {}
            Some(Err(error)) => progress.finish(Err(error)),
            Some(Ok(())) => {
                let handle = &state.handle;
                let gpu = copying
                    .dmabuf
                    .as_ref()
                    .and_then(|dmabuf| Buffer::gpu(dmabuf, &progress.constraints, handle));
                let buffer = match gpu {
                    Some(buffer) => buffer,
                    None => match Buffer::shared(&copying.shm, &progress.constraints, handle) {
                        Ok(buffer) => buffer,
                        Err(error) => {
                            progress.finish(Err(error));
                            return;
                        }
                    },
                };
                let frame = session.create_frame(handle, Arc::clone(copying));
                frame.attach_buffer(&buffer.proxy);
                frame.damage_buffer(0, 0, buffer.width, buffer.height);
                frame.capture();
                progress.buffer = Some(buffer);
            }
        }
    }
}

impl Dispatch<ExtImageCopyCaptureFrameV1, Arc<Copying>> for State {
    fn event(
        _: &mut Self,
        frame: &ExtImageCopyCaptureFrameV1,
        event: ext_image_copy_capture_frame_v1::Event,
        copying: &Arc<Copying>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let mut progress = lock(copying);
        match event {
            ext_image_copy_capture_frame_v1::Event::Transform {
                transform: WEnum::Value(transform),
            } => progress.transform = Some(transform),
            ext_image_copy_capture_frame_v1::Event::Ready => {
                frame.destroy();
                progress.finish(Ok(()));
            }
            ext_image_copy_capture_frame_v1::Event::Failed { reason } => {
                frame.destroy();
                progress.finish(Err(CaptureError::Failed(reason)));
            }
            _ => {}
        }
    }
}

delegate_noop!(State: ExtOutputImageCaptureSourceManagerV1);
delegate_noop!(State: ExtImageCaptureSourceV1);
delegate_noop!(State: ExtImageCopyCaptureManagerV1);
delegate_noop!(State: ignore ZwpLinuxDmabufV1);
delegate_noop!(State: ignore ZwpLinuxBufferParamsV1);
