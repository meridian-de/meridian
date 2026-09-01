//! ext-image-copy-capture: clients copy what an output or a window shows into
//! buffers of their own, frame after frame. A frame after the first waits
//! until there is something new to show.

pub mod screencopy;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::{
    backend::Capture,
    control::Image,
    security::unsandboxed,
    state::State,
    window::{Window, WindowId},
};
use smithay::{
    backend::renderer::buffer_dimensions,
    output::{Output, WeakOutput},
    reexports::wayland_server::{
        DisplayHandle,
        protocol::{wl_buffer::WlBuffer, wl_shm},
    },
    utils::{Buffer as BufferCoords, Rectangle, Size, Transform},
    wayland::{
        foreign_toplevel_list::ForeignToplevelHandle,
        image_capture_source::{
            ImageCaptureSource, ImageCaptureSourceHandler, ImageCaptureSourceState,
            OutputCaptureSourceHandler, OutputCaptureSourceState, ToplevelCaptureSourceHandler,
            ToplevelCaptureSourceState,
        },
        image_copy_capture::{
            BufferConstraints, CaptureFailureReason, Frame, FrameRef, ImageCopyCaptureHandler,
            ImageCopyCaptureState, Session, SessionRef,
        },
        shm::with_buffer_contents_mut,
    },
};

#[derive(Debug, Clone)]
enum Target {
    Output(WeakOutput),
    Window(WindowId),
}

#[derive(Debug, Default)]
struct Shown {
    changed: AtomicBool,
    commits: AtomicU64,
}

#[derive(Debug)]
pub struct Captures {
    _sources: ImageCaptureSourceState,
    output_sources: OutputCaptureSourceState,
    window_sources: ToplevelCaptureSourceState,
    copy: ImageCopyCaptureState,
    sessions: Vec<Session>,
    waiting: Vec<(SessionRef, Frame)>,
}

impl Captures {
    pub fn new(display: &DisplayHandle) -> Self {
        screencopy::create_global(display);
        Self {
            _sources: ImageCaptureSourceState::new(),
            output_sources: OutputCaptureSourceState::new_with_filter::<State, _>(
                display,
                unsandboxed,
            ),
            window_sources: ToplevelCaptureSourceState::new_with_filter::<State, _>(
                display,
                unsandboxed,
            ),
            copy: ImageCopyCaptureState::new_with_filter::<State, _>(display, unsandboxed),
            sessions: Vec::new(),
            waiting: Vec::new(),
        }
    }
}

fn target(session: &SessionRef) -> Option<Target> {
    session.source().user_data().get::<Target>().cloned()
}

fn shown(session: &SessionRef) -> &Shown {
    session.user_data().insert_if_missing_threadsafe(|| Shown {
        changed: AtomicBool::new(true),
        commits: AtomicU64::new(0),
    });
    session.user_data().get::<Shown>().expect("inserted above")
}

fn window_size(window: &Window) -> Size<i32, BufferCoords> {
    let size = window.surface.geometry().size;
    (size.w.max(1), size.h.max(1)).into()
}

fn output_size(output: &Output) -> Size<i32, BufferCoords> {
    let size = output
        .current_mode()
        .map(|mode| mode.size)
        .unwrap_or_default();
    (size.w.max(1), size.h.max(1)).into()
}

fn constraints(size: Size<i32, BufferCoords>) -> BufferConstraints {
    BufferConstraints {
        size,
        shm: vec![wl_shm::Format::Argb8888, wl_shm::Format::Xrgb8888],
        dma: None,
    }
}

/// Copies a picture into a client's shared memory buffer; false when the
/// buffer is not one or too small for it.
pub fn write_into(buffer: &WlBuffer, image: &Image) -> bool {
    let written = with_buffer_contents_mut(buffer, |pointer, length, data| {
        let (width, height) = (image.width as usize, image.height as usize);
        let stride = usize::try_from(data.stride).unwrap_or(0);
        let offset = usize::try_from(data.offset).unwrap_or(0);
        let rows = usize::try_from(data.height).unwrap_or(0).min(height);
        let columns = usize::try_from(data.width).unwrap_or(0).min(width);
        if stride < columns * 4 || offset + stride * rows > length {
            return false;
        }
        for (y, source) in image.pixels.chunks_exact(width * 4).take(rows).enumerate() {
            // RGBA as read back to the little-endian ARGB words of the buffer.
            let row: Vec<u8> = source[..columns * 4]
                .chunks_exact(4)
                .flat_map(|pixel| [pixel[2], pixel[1], pixel[0], pixel[3]])
                .collect();
            // SAFETY: the pool is mapped for `length` bytes while this runs,
            // and the row ends within it, as checked above. The memory is
            // shared with the client, so it is written through the pointer
            // rather than a slice that would claim it alone.
            unsafe {
                std::ptr::copy_nonoverlapping(
                    row.as_ptr(),
                    pointer.add(offset + y * stride),
                    row.len(),
                );
            }
        }
        true
    });
    written.unwrap_or(false)
}

fn deliver(frame: Frame, image: &Image, transform: Transform, since: std::time::Duration) {
    if write_into(&frame.buffer(), image) {
        frame.success(transform, None, since);
    } else {
        frame.fail(CaptureFailureReason::BufferConstraints);
    }
}

impl State {
    pub(crate) fn outputs_drawn(&mut self, changed: &[Output]) {
        for session in &self.captures.sessions {
            if let Some(Target::Output(output)) = target(session)
                && output
                    .upgrade()
                    .is_some_and(|output| changed.contains(&output))
            {
                shown(session).changed.store(true, Ordering::Relaxed);
            }
        }
        let waiting = std::mem::take(&mut self.captures.waiting);
        for (session, frame) in waiting {
            if let Some((session, frame)) = self.fill_frame(session, frame) {
                self.captures.waiting.push((session, frame));
            }
        }
    }

    fn fill_frame(&mut self, session: SessionRef, frame: Frame) -> Option<(SessionRef, Frame)> {
        let since = self.started.elapsed();
        match target(&session) {
            Some(Target::Output(output)) => {
                let Some(output) = output.upgrade().filter(|output| self.lit(output)) else {
                    frame.fail(CaptureFailureReason::Stopped);
                    return None;
                };
                if buffer_dimensions(&frame.buffer()) != Some(output_size(&output)) {
                    frame.fail(CaptureFailureReason::BufferConstraints);
                    return None;
                }
                let shown = shown(&session);
                if !shown.changed.swap(false, Ordering::Relaxed) {
                    return Some((session, frame));
                }
                let transform = output.current_transform();
                let size = output_size(&output);
                let region = Rectangle::from_size((size.w, size.h).into());
                let done = Box::new(move |image: Result<Image, &str>| match image {
                    Ok(image) => deliver(frame, &image, transform, since),
                    Err(_) => frame.fail(CaptureFailureReason::Unknown),
                });
                let cursor = session.draw_cursor();
                self.backend.capture(
                    &output,
                    Capture {
                        region,
                        cursor,
                        done,
                    },
                );
                None
            }
            // Nothing of a window leaves the session while it is locked.
            Some(Target::Window(_)) if self.locked() => Some((session, frame)),
            Some(Target::Window(id)) => {
                let Some(window) = self.shell.window(id).filter(|window| window.mapped) else {
                    frame.fail(CaptureFailureReason::Stopped);
                    return None;
                };
                if buffer_dimensions(&frame.buffer()) != Some(window_size(window)) {
                    frame.fail(CaptureFailureReason::BufferConstraints);
                    return None;
                }
                let shown = shown(&session);
                let first = shown.changed.swap(false, Ordering::Relaxed);
                if !first && shown.commits.load(Ordering::Relaxed) == window.commits {
                    return Some((session, frame));
                }
                shown.commits.store(window.commits, Ordering::Relaxed);
                match self.backend.gpu_mut().window_image(window) {
                    Some(image) => deliver(frame, &image, Transform::Normal, since),
                    None => frame.fail(CaptureFailureReason::Unknown),
                }
                None
            }
            None => {
                frame.fail(CaptureFailureReason::Stopped);
                None
            }
        }
    }

    pub(crate) fn captures_changed(&mut self) {
        let shell = &self.shell;
        let heads = &self.heads;
        self.captures
            .sessions
            .retain(|session| match target(session) {
                Some(Target::Output(output)) => output
                    .upgrade()
                    .is_some_and(|output| heads.iter().any(|head| head.output == output)),
                Some(Target::Window(id)) => {
                    let Some(window) = shell.window(id).filter(|window| window.mapped) else {
                        return false;
                    };
                    let size = window_size(window);
                    if session
                        .current_constraints()
                        .is_none_or(|current| current.size != size)
                    {
                        session.update_constraints(constraints(size));
                    }
                    true
                }
                None => false,
            });
    }

    fn window_of(&self, handle: &ForeignToplevelHandle) -> Option<WindowId> {
        self.toplevels.window_of(handle)
    }
}

impl ImageCaptureSourceHandler for State {}

impl OutputCaptureSourceHandler for State {
    fn output_capture_source_state(&mut self) -> &mut OutputCaptureSourceState {
        &mut self.captures.output_sources
    }

    fn output_source_created(&mut self, source: ImageCaptureSource, output: &Output) {
        let output = output.downgrade();
        source
            .user_data()
            .insert_if_missing_threadsafe(|| Target::Output(output));
    }
}

impl ToplevelCaptureSourceHandler for State {
    fn toplevel_capture_source_state(&mut self) -> &mut ToplevelCaptureSourceState {
        &mut self.captures.window_sources
    }

    fn toplevel_source_created(
        &mut self,
        source: ImageCaptureSource,
        toplevel: ForeignToplevelHandle,
    ) {
        if let Some(id) = self.window_of(&toplevel) {
            source
                .user_data()
                .insert_if_missing_threadsafe(|| Target::Window(id));
        }
    }
}

impl ImageCopyCaptureHandler for State {
    fn image_copy_capture_state(&mut self) -> &mut ImageCopyCaptureState {
        &mut self.captures.copy
    }

    fn capture_constraints(&mut self, source: &ImageCaptureSource) -> Option<BufferConstraints> {
        let size = match source.user_data().get::<Target>()? {
            Target::Output(output) => output_size(&output.upgrade()?),
            Target::Window(id) => window_size(self.shell.window(*id)?),
        };
        Some(constraints(size))
    }

    fn new_session(&mut self, session: Session) {
        shown(&session);
        self.captures.sessions.push(session);
    }

    fn frame(&mut self, session: &SessionRef, frame: Frame) {
        if let Some(waiting) = self.fill_frame(session.clone(), frame) {
            self.captures.waiting.push(waiting);
        }
    }

    fn frame_aborted(&mut self, frame: FrameRef) {
        self.captures
            .waiting
            .retain(|(_, waiting)| *waiting != frame);
    }

    fn session_destroyed(&mut self, session: SessionRef) {
        self.captures
            .waiting
            .retain(|(waiting, _)| *waiting != session);
        self.captures.sessions.retain(|kept| *kept != session);
    }
}
