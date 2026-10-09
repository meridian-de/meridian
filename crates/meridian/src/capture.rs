//! ext-image-copy-capture: clients copy what an output or a window shows into
//! buffers of their own, frame after frame, drawn into on the GPU. A frame
//! after the first waits until there is something new to show, and tells
//! what changed. The cursor can be had apart from the picture, as its own
//! image and where it is.

pub mod screencopy;

use std::{
    cell::RefCell,
    rc::Rc,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use crate::{
    backend::{BufferCopy, Capture, CaptureInto, Drawn, Gpu},
    control::Image,
    render::{self, CursorImage},
    security::unsandboxed,
    state::State,
    window::{Window, WindowId},
};
use smithay::{
    backend::{
        allocator::{Fourcc, Modifier},
        renderer::{Color32F, buffer_dimensions, damage::OutputDamageTracker, sync::SyncPoint},
    },
    output::{Output, WeakOutput},
    reexports::{
        calloop::{Interest, LoopHandle, Mode, PostAction, generic::Generic},
        wayland_server::{
            DisplayHandle,
            protocol::{wl_buffer::WlBuffer, wl_pointer::WlPointer, wl_shm},
        },
    },
    utils::{
        Buffer as BufferCoords, Clock, Logical, Monotonic, Physical, Point, Rectangle, Size,
        Transform,
    },
    wayland::{
        foreign_toplevel_list::ForeignToplevelHandle,
        image_capture_source::{
            ImageCaptureSource, ImageCaptureSourceHandler, ImageCaptureSourceState,
            OutputCaptureSourceHandler, OutputCaptureSourceState, ToplevelCaptureSourceHandler,
            ToplevelCaptureSourceState,
        },
        image_copy_capture::{
            BufferConstraints, CaptureFailureReason, CursorSession, CursorSessionRef,
            DmabufConstraints, Frame, FrameRef, ImageCopyCaptureHandler, ImageCopyCaptureState,
            Session, SessionRef,
        },
        shm::with_buffer_contents_mut,
    },
};
use tracing::warn;

#[derive(Debug, Clone)]
enum Target {
    Output(WeakOutput),
    Window(WindowId),
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Geometry {
    size: Size<i32, Physical>,
    scale: f64,
    transform: Transform,
}

#[derive(Debug, Default)]
struct Shown {
    changed: AtomicBool,
    commits: AtomicU64,
    seen: Mutex<Option<(Geometry, Arc<Mutex<OutputDamageTracker>>)>>,
}

impl Shown {
    fn seen(&self, geometry: Geometry) -> Arc<Mutex<OutputDamageTracker>> {
        let mut seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        match &*seen {
            Some((kept, tracker)) if *kept == geometry => tracker.clone(),
            _ => {
                let tracker = Arc::new(Mutex::new(OutputDamageTracker::new(
                    geometry.size,
                    geometry.scale,
                    geometry.transform,
                )));
                *seen = Some((geometry, tracker.clone()));
                tracker
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct SourcePlace {
    origin: Point<f64, Logical>,
    scale: f64,
    area: Size<i32, Physical>,
}

type Waiting = Rc<RefCell<Vec<(SessionRef, Frame)>>>;

pub struct Captures {
    _sources: ImageCaptureSourceState,
    output_sources: OutputCaptureSourceState,
    window_sources: ToplevelCaptureSourceState,
    copy: ImageCopyCaptureState,
    sessions: Vec<Session>,
    cursor_sessions: Vec<CursorSession>,
    waiting: Waiting,
    cursor_waiting: Vec<(CursorSessionRef, Frame)>,
}

impl std::fmt::Debug for Captures {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Captures")
            .field("sessions", &self.sessions.len())
            .field("cursor_sessions", &self.cursor_sessions.len())
            .finish_non_exhaustive()
    }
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
            cursor_sessions: Vec::new(),
            waiting: Waiting::default(),
            cursor_waiting: Vec::new(),
        }
    }
}

fn target(source: &ImageCaptureSource) -> Option<Target> {
    source.user_data().get::<Target>().cloned()
}

fn shown(data: &smithay::utils::user_data::UserDataMap) -> &Shown {
    data.insert_if_missing_threadsafe(|| Shown {
        changed: AtomicBool::new(true),
        ..Shown::default()
    });
    data.get::<Shown>().expect("inserted above")
}

fn window_geometry(window: &Window) -> Geometry {
    let size = window.surface.geometry().size;
    Geometry {
        size: (size.w.max(1), size.h.max(1)).into(),
        scale: 1.0,
        transform: Transform::Normal,
    }
}

fn output_geometry(output: &Output) -> Geometry {
    let size = output
        .current_mode()
        .map(|mode| mode.size)
        .unwrap_or_default();
    Geometry {
        size: (size.w.max(1), size.h.max(1)).into(),
        scale: output.current_scale().fractional_scale(),
        transform: output.current_transform(),
    }
}

fn buffer_size(size: Size<i32, Physical>) -> Size<i32, BufferCoords> {
    (size.w, size.h).into()
}

fn gpu_constraints(gpu: &Gpu) -> DmabufConstraints {
    let formats = gpu.render_formats();
    let formats = [Fourcc::Argb8888, Fourcc::Xrgb8888]
        .into_iter()
        .filter_map(|code| {
            let modifiers: Vec<Modifier> = formats
                .iter()
                .filter(|format| format.code == code)
                .map(|format| format.modifier)
                .collect();
            (!modifiers.is_empty()).then_some((code, modifiers))
        })
        .collect();
    DmabufConstraints {
        node: gpu.node(),
        formats,
    }
}

fn constraints(size: Size<i32, Physical>, gpu: &Gpu) -> BufferConstraints {
    BufferConstraints {
        size: buffer_size(size),
        shm: vec![wl_shm::Format::Argb8888, wl_shm::Format::Xrgb8888],
        dma: Some(gpu_constraints(gpu)),
    }
}

/// Copies a picture into a client's shared memory buffer; false when the
/// buffer is not one or too small for it.
#[expect(
    unsafe_code,
    reason = "a client's shared memory is a raw pointer and a length"
)]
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

fn deliver(frame: Frame, drawn: &Drawn, geometry: Geometry, handle: &LoopHandle<'static, State>) {
    let shown = monotonic(drawn.shown);
    let area = geometry
        .transform
        .transform_size(Size::<i32, Logical>::from((
            geometry.size.w,
            geometry.size.h,
        )));
    let damage: Vec<Rectangle<i32, BufferCoords>> = drawn
        .damage
        .iter()
        .map(|rect| {
            Rectangle::<i32, Logical>::new(
                (rect.loc.x, rect.loc.y).into(),
                (rect.size.w, rect.size.h).into(),
            )
            .to_buffer(1, geometry.transform, &area)
        })
        .collect();
    when_reached(&drawn.sync, handle, move || {
        frame.success(geometry.transform, damage, shown);
    });
}

fn monotonic(at: Instant) -> Duration {
    let (now, clock) = (
        Instant::now(),
        Duration::from(Clock::<Monotonic>::new().now()),
    );
    match at.checked_duration_since(now) {
        Some(ahead) => clock + ahead,
        None => clock.saturating_sub(now - at),
    }
}

fn when_reached(
    sync: &SyncPoint,
    handle: &LoopHandle<'static, State>,
    then: impl FnOnce() + 'static,
) {
    if sync.is_reached() {
        then();
        return;
    }
    let Some(fence) = sync.export() else {
        if sync.wait().is_err() {
            warn!("waiting for the GPU to finish a frame was interrupted");
        }
        then();
        return;
    };
    let mut then = Some(then);
    let inserted = handle.insert_source(
        Generic::new(fence, Interest::READ, Mode::OneShot),
        move |_, _, _| {
            if let Some(then) = then.take() {
                then();
            }
            Ok(PostAction::Remove)
        },
    );
    if let Err(error) = inserted {
        warn!("a captured frame is lost: {error}");
    }
}

impl State {
    pub(crate) fn outputs_drawn(&mut self, changed: &[Output]) {
        for session in &self.captures.sessions {
            if let Some(Target::Output(output)) = target(&session.source())
                && output
                    .upgrade()
                    .is_some_and(|output| changed.contains(&output))
            {
                shown(session.user_data())
                    .changed
                    .store(true, Ordering::Relaxed);
            }
        }
        let waiting = std::mem::take(&mut *self.captures.waiting.borrow_mut());
        for (session, frame) in waiting {
            if let Some(waiting) = self.fill_frame(session, frame) {
                self.captures.waiting.borrow_mut().push(waiting);
            }
        }
        self.follow_cursor();
    }

    fn fill_frame(&mut self, session: SessionRef, frame: Frame) -> Option<(SessionRef, Frame)> {
        let buffer = frame.buffer();
        match target(&session.source()) {
            Some(Target::Output(output)) => {
                let Some(output) = output.upgrade().filter(|output| self.lit(output)) else {
                    frame.fail(CaptureFailureReason::Stopped);
                    return None;
                };
                let geometry = output_geometry(&output);
                if buffer_dimensions(&buffer) != Some(buffer_size(geometry.size)) {
                    frame.fail(CaptureFailureReason::BufferConstraints);
                    return None;
                }
                let shown = shown(session.user_data());
                if !shown.changed.swap(false, Ordering::Relaxed) {
                    return Some((session, frame));
                }
                let seen = shown.seen(geometry);
                let cursor = session.draw_cursor();
                let (waiting, handle) = (self.captures.waiting.clone(), self.loop_handle.clone());
                let done = Box::new(move |drawn: Result<Option<Drawn>, &str>| match drawn {
                    Ok(Some(drawn)) => deliver(frame, &drawn, geometry, &handle),
                    Ok(None) => waiting.borrow_mut().push((session, frame)),
                    Err(_) => frame.fail(CaptureFailureReason::Unknown),
                });
                self.capture_output(
                    &output,
                    Capture {
                        cursor,
                        as_shown: false,
                        into: CaptureInto::Buffer(BufferCopy { buffer, seen, done }),
                    },
                );
                None
            }
            // Nothing of a window leaves the session while it is locked.
            Some(Target::Window(_)) if self.locked() => Some((session, frame)),
            Some(Target::Window(id)) => {
                let Some(window) = self.shell.window(id).filter(|window| window.mapped) else {
                    // Ended at once, not only at the next frame, so the
                    // client hears the window is gone.
                    self.captures.sessions.retain(|kept| *kept != session);
                    frame.fail(CaptureFailureReason::Stopped);
                    return None;
                };
                let geometry = window_geometry(window);
                if buffer_dimensions(&buffer) != Some(buffer_size(geometry.size)) {
                    frame.fail(CaptureFailureReason::BufferConstraints);
                    return None;
                }
                let shown = shown(session.user_data());
                let first = shown.changed.swap(false, Ordering::Relaxed);
                if !first && shown.commits.load(Ordering::Relaxed) == window.commits {
                    return Some((session, frame));
                }
                shown.commits.store(window.commits, Ordering::Relaxed);
                let seen = shown.seen(geometry);
                // Kept out of captures, it comes black.
                let kept_out = self.shell.kept_out().contains(&id);
                let gpu = self.backend.gpu_mut();
                let (elements, clear) = if kept_out {
                    (Vec::new(), Color32F::BLACK)
                } else {
                    (gpu.window_elements(window), Color32F::TRANSPARENT)
                };
                match gpu.copy(&buffer, &seen, &elements, clear) {
                    Ok(Some(drawn)) => {
                        deliver(frame, &drawn, geometry, &self.loop_handle);
                        None
                    }
                    Ok(None) => Some((session, frame)),
                    Err(_) => {
                        frame.fail(CaptureFailureReason::Unknown);
                        None
                    }
                }
            }
            None => {
                self.captures.sessions.retain(|kept| *kept != session);
                frame.fail(CaptureFailureReason::Stopped);
                None
            }
        }
    }

    fn source_place(&self, source: &ImageCaptureSource) -> Option<SourcePlace> {
        match target(source)? {
            Target::Output(output) => {
                let output = output.upgrade()?;
                let geometry = output_geometry(&output);
                Some(SourcePlace {
                    origin: output.current_location().to_f64(),
                    scale: geometry.scale,
                    area: geometry.transform.transform_size(geometry.size),
                })
            }
            Target::Window(id) => {
                let window = self.shell.window(id)?;
                Some(SourcePlace {
                    origin: window.content_origin().to_f64(),
                    scale: 1.0,
                    area: window_geometry(window).size,
                })
            }
        }
    }

    fn follow_cursor(&mut self) {
        if self.captures.cursor_sessions.is_empty() {
            return;
        }
        let now = Instant::now();
        let hidden = self.locked();
        for session in &self.captures.cursor_sessions {
            let Some(SourcePlace {
                origin,
                scale,
                area,
            }) = self.source_place(&session.source())
            else {
                continue;
            };
            let gpu = self.backend.gpu_mut();
            let image =
                render::cursor_image(&mut gpu.renderer, &gpu.assets, &self.shell, scale, now)
                    .filter(|_| !hidden);
            let Some(CursorImage { area: image, .. }) = image else {
                session.set_cursor_pos(None);
                continue;
            };
            let size = image.size;
            if session
                .current_constraints()
                .is_none_or(|current| current.size != buffer_size(size))
            {
                session.update_constraints(constraints(size, gpu));
            }
            let hotspot = Point::<i32, Physical>::default() - image.loc;
            session.set_cursor_hotspot((hotspot.x, hotspot.y));
            let at = (self.shell.pointer - origin)
                .to_physical(scale)
                .to_i32_round();
            let covered = Rectangle::new(at - hotspot, size);
            session.set_cursor_pos(
                covered
                    .overlaps(Rectangle::from_size(area))
                    .then(|| (at.x, at.y).into()),
            );
        }
        let waiting = std::mem::take(&mut self.captures.cursor_waiting);
        for (session, frame) in waiting {
            if let Some(waiting) = self.fill_cursor_frame(session, frame, now) {
                self.captures.cursor_waiting.push(waiting);
            }
        }
    }

    /// Draws the cursor's image into a frame when it changed since the
    /// session's last one; hands the frame back when it did not.
    fn fill_cursor_frame(
        &mut self,
        session: CursorSessionRef,
        frame: Frame,
        now: Instant,
    ) -> Option<(CursorSessionRef, Frame)> {
        let Some(SourcePlace { scale, .. }) = self.source_place(&session.source()) else {
            frame.fail(CaptureFailureReason::Stopped);
            return None;
        };
        let gpu = self.backend.gpu_mut();
        let Some(CursorImage {
            elements,
            area: image,
        }) = render::cursor_image(&mut gpu.renderer, &gpu.assets, &self.shell, scale, now)
        else {
            return Some((session, frame));
        };
        let buffer = frame.buffer();
        if buffer_dimensions(&buffer) != Some(buffer_size(image.size)) {
            frame.fail(CaptureFailureReason::BufferConstraints);
            return None;
        }
        let geometry = Geometry {
            size: image.size,
            scale,
            transform: Transform::Normal,
        };
        let seen = shown(session.user_data()).seen(geometry);
        match gpu.copy(&buffer, &seen, &elements, Color32F::TRANSPARENT) {
            Ok(Some(drawn)) => {
                deliver(frame, &drawn, geometry, &self.loop_handle);
                None
            }
            Ok(None) => Some((session, frame)),
            Err(_) => {
                frame.fail(CaptureFailureReason::Unknown);
                None
            }
        }
    }

    pub(crate) fn captures_changed(&mut self) {
        let shell = &self.shell;
        let heads = &self.heads;
        let gpu = self.backend.gpu();
        let exists = |source: &ImageCaptureSource| match target(source) {
            Some(Target::Output(output)) => output
                .upgrade()
                .is_some_and(|output| heads.iter().any(|head| head.output == output)),
            Some(Target::Window(id)) => shell.window(id).is_some_and(|window| window.mapped),
            None => false,
        };
        self.captures.sessions.retain(|session| {
            if !exists(&session.source()) {
                return false;
            }
            if let Some(Target::Window(id)) = target(&session.source())
                && let Some(window) = shell.window(id)
            {
                let size = window_geometry(window).size;
                if session
                    .current_constraints()
                    .is_none_or(|current| current.size != buffer_size(size))
                {
                    session.update_constraints(constraints(size, gpu));
                }
            }
            true
        });
        self.captures
            .cursor_sessions
            .retain(|session| exists(&session.source()));
    }

    pub(crate) fn captured(&self, id: WindowId) -> bool {
        self.captures.sessions.iter().any(|session| {
            matches!(target(&session.source()), Some(Target::Window(captured)) if captured == id)
        })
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
        let size = match target(source)? {
            Target::Output(output) => output_geometry(&output.upgrade()?).size,
            Target::Window(id) => window_geometry(self.shell.window(id)?).size,
        };
        Some(constraints(size, self.backend.gpu()))
    }

    fn cursor_capture_constraints(
        &mut self,
        source: &ImageCaptureSource,
        _pointer: &WlPointer,
    ) -> Option<BufferConstraints> {
        let SourcePlace { scale, .. } = self.source_place(source)?;
        let gpu = self.backend.gpu_mut();
        let size = render::cursor_image(
            &mut gpu.renderer,
            &gpu.assets,
            &self.shell,
            scale,
            Instant::now(),
        )
        .map_or((1, 1).into(), |image| image.area.size);
        Some(constraints(size, gpu))
    }

    fn new_session(&mut self, session: Session) {
        shown(session.user_data());
        self.captures.sessions.push(session);
    }

    fn new_cursor_session(&mut self, session: CursorSession) {
        self.captures.cursor_sessions.push(session);
        self.follow_cursor();
    }

    fn frame(&mut self, session: &SessionRef, frame: Frame) {
        if let Some(waiting) = self.fill_frame(session.clone(), frame) {
            self.captures.waiting.borrow_mut().push(waiting);
        }
    }

    fn cursor_frame(&mut self, session: &CursorSessionRef, frame: Frame) {
        if let Some(waiting) = self.fill_cursor_frame(session.clone(), frame, Instant::now()) {
            self.captures.cursor_waiting.push(waiting);
        }
    }

    fn frame_aborted(&mut self, frame: FrameRef) {
        self.captures
            .waiting
            .borrow_mut()
            .retain(|(_, waiting)| *waiting != frame);
        self.captures
            .cursor_waiting
            .retain(|(_, waiting)| *waiting != frame);
    }

    fn session_destroyed(&mut self, session: SessionRef) {
        self.captures
            .waiting
            .borrow_mut()
            .retain(|(waiting, _)| *waiting != session);
        self.captures.sessions.retain(|kept| *kept != session);
    }

    fn cursor_session_destroyed(&mut self, session: CursorSessionRef) {
        self.captures
            .cursor_waiting
            .retain(|(waiting, _)| *waiting != session);
        self.captures
            .cursor_sessions
            .retain(|kept| *kept != session);
    }
}
