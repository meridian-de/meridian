//! What is recorded, copied out of the compositor over
//! ext-image-copy-capture a frame at a time. The compositor answers a frame
//! only once the source has changed, so a still screen costs nothing.

use std::{
    fs::File,
    io,
    os::fd::{AsFd, OwnedFd},
    time::Duration,
};

use rustix::event::{PollFd, PollFlags, Timespec};
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum,
    backend::WaylandError,
    delegate_noop,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_buffer::WlBuffer,
        wl_output::{self, Transform, WlOutput},
        wl_registry::{self, WlRegistry},
        wl_shm::{self, WlShm},
        wl_shm_pool::WlShmPool,
    },
};
use wayland_protocols::{
    ext::{
        foreign_toplevel_list::v1::client::{
            ext_foreign_toplevel_handle_v1::{self, ExtForeignToplevelHandleV1},
            ext_foreign_toplevel_list_v1::{self, ExtForeignToplevelListV1},
        },
        image_capture_source::v1::client::{
            ext_foreign_toplevel_image_capture_source_manager_v1::ExtForeignToplevelImageCaptureSourceManagerV1,
            ext_image_capture_source_v1::ExtImageCaptureSourceV1,
            ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1,
        },
        image_copy_capture::v1::client::{
            ext_image_copy_capture_frame_v1::{self, ExtImageCopyCaptureFrameV1, FailureReason},
            ext_image_copy_capture_manager_v1::{ExtImageCopyCaptureManagerV1, Options},
            ext_image_copy_capture_session_v1::{self, ExtImageCopyCaptureSessionV1},
        },
    },
    wp::linux_dmabuf::zv1::client::{
        zwp_linux_buffer_params_v1::{self, ZwpLinuxBufferParamsV1},
        zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
    },
};

#[derive(Debug, thiserror::Error)]
pub enum CaptureError {
    #[error("cannot reach the compositor: {0}")]
    Connect(String),
    #[error("the compositor lacks {0}")]
    Missing(&'static str),
    #[error("there is no display named {0}")]
    NoDisplay(String),
    #[error("there is no window {0}")]
    NoWindow(String),
    #[error("lost the compositor")]
    Lost,
    #[error("the compositor offers no buffer this can record from")]
    NoBuffer,
}

/// What to record.
#[derive(Debug, Clone)]
pub enum Source {
    /// A display, by its connector name.
    Output(String),
    /// A window, by its ext-foreign-toplevel-list identifier.
    Window(String),
}

/// The buffers the compositor copies the source into, as it last said.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Constraints {
    pub width: u32,
    pub height: u32,
    pub shm: Vec<wl_shm::Format>,
    /// The GPU dmabufs are made on, by its device number.
    pub device: Option<u64>,
    /// Formats by their fourcc, with the modifiers of each.
    pub dmabuf: Vec<(u32, Vec<u64>)>,
}

/// A buffer on the GPU, as the compositor takes it.
pub struct Planes {
    pub fourcc: u32,
    pub modifier: u64,
    pub width: u32,
    pub height: u32,
    /// Each plane's memory, with its offset and stride.
    pub planes: Vec<(OwnedFd, u32, u32)>,
}

/// What happened while waiting.
#[derive(Debug)]
pub enum Heard {
    /// The frame is in its buffer, turned this way, as shown at this time
    /// of the monotonic clock.
    Ready(Transform, Option<Duration>),
    /// The frame was not copied, to be asked again.
    Failed,
    /// The buffers must be made anew.
    Constraints(Constraints),
    /// The source is gone: the display unplugged, the window closed.
    Stopped,
    /// Standard input can be read, or is closed.
    Input,
    /// Nothing before the time was up.
    Nothing,
}

pub struct Capture {
    connection: Connection,
    queue: EventQueue<State>,
    state: State,
    shm: WlShm,
    dmabuf: Option<ZwpLinuxDmabufV1>,
    session: ExtImageCopyCaptureSessionV1,
    frame: Option<ExtImageCopyCaptureFrameV1>,
}

#[derive(Default)]
struct State {
    outputs: Vec<(WlOutput, String)>,
    toplevels: Vec<(ExtForeignToplevelHandleV1, String)>,
    listed: bool,
    pending: Constraints,
    heard: Vec<Heard>,
    transform: Option<Transform>,
    shown: Option<Duration>,
}

impl Capture {
    /// Opens a capture session on `source`, the pointer drawn in.
    ///
    /// # Errors
    /// When there is no compositor, it cannot capture or has no such
    /// source.
    pub fn open(source: &Source) -> Result<(Self, Constraints), CaptureError> {
        let connection = Connection::connect_to_env()
            .map_err(|error| CaptureError::Connect(error.to_string()))?;
        let (globals, mut queue) = registry_queue_init::<State>(&connection)
            .map_err(|error| CaptureError::Connect(error.to_string()))?;
        let handle = queue.handle();
        let mut state = State::default();
        for global in globals.contents().clone_list() {
            if global.interface == WlOutput::interface().name {
                let output =
                    globals
                        .registry()
                        .bind(global.name, global.version.min(4), &handle, ());
                state.outputs.push((output, String::new()));
            }
        }
        let shm: WlShm = globals
            .bind(&handle, 1..=1, ())
            .map_err(|_| CaptureError::Missing("wl_shm"))?;
        // Past version 3 it would list its formats in a table this does not
        // read.
        let dmabuf = globals.bind(&handle, 3..=4, ()).ok();
        let copy: ExtImageCopyCaptureManagerV1 = globals
            .bind(&handle, 1..=1, ())
            .map_err(|_| CaptureError::Missing("ext_image_copy_capture_manager_v1"))?;

        let capture_source: ExtImageCaptureSourceV1 = match source {
            Source::Output(name) => {
                let sources: ExtOutputImageCaptureSourceManagerV1 =
                    globals.bind(&handle, 1..=1, ()).map_err(|_| {
                        CaptureError::Missing("ext_output_image_capture_source_manager_v1")
                    })?;
                queue
                    .roundtrip(&mut state)
                    .map_err(|_| CaptureError::Lost)?;
                let output = state
                    .outputs
                    .iter()
                    .find(|(_, named)| named == name)
                    .map(|(output, _)| output.clone())
                    .ok_or_else(|| CaptureError::NoDisplay(name.clone()))?;
                sources.create_source(&output, &handle, ())
            }
            Source::Window(identifier) => {
                let sources: ExtForeignToplevelImageCaptureSourceManagerV1 =
                    globals.bind(&handle, 1..=1, ()).map_err(|_| {
                        CaptureError::Missing(
                            "ext_foreign_toplevel_image_capture_source_manager_v1",
                        )
                    })?;
                let _list: ExtForeignToplevelListV1 = globals
                    .bind(&handle, 1..=1, ())
                    .map_err(|_| CaptureError::Missing("ext_foreign_toplevel_list_v1"))?;
                queue
                    .roundtrip(&mut state)
                    .map_err(|_| CaptureError::Lost)?;
                queue
                    .roundtrip(&mut state)
                    .map_err(|_| CaptureError::Lost)?;
                let toplevel = state
                    .toplevels
                    .iter()
                    .find(|(_, named)| named == identifier)
                    .map(|(toplevel, _)| toplevel.clone())
                    .ok_or_else(|| CaptureError::NoWindow(identifier.clone()))?;
                sources.create_source(&toplevel, &handle, ())
            }
        };
        let session = copy.create_session(&capture_source, Options::PaintCursors, &handle, ());
        let mut capture = Self {
            connection,
            queue,
            state,
            shm,
            dmabuf,
            session,
            frame: None,
        };
        loop {
            match capture.wait(None)? {
                Heard::Constraints(constraints) => return Ok((capture, constraints)),
                Heard::Stopped => return Err(CaptureError::NoBuffer),
                _ => {}
            }
        }
    }

    /// A buffer the compositor copies into on the GPU.
    pub fn gpu_buffer(&self, planes: &Planes) -> Option<WlBuffer> {
        let dmabuf = self.dmabuf.as_ref()?;
        let handle = self.queue.handle();
        let params = dmabuf.create_params(&handle, ());
        for (index, (fd, offset, stride)) in (0..).zip(&planes.planes) {
            params.add(
                fd.as_fd(),
                index,
                *offset,
                *stride,
                (planes.modifier >> 32) as u32,
                planes.modifier as u32,
            );
        }
        let buffer = params.create_immed(
            i32::try_from(planes.width).ok()?,
            i32::try_from(planes.height).ok()?,
            planes.fourcc,
            zwp_linux_buffer_params_v1::Flags::empty(),
            &handle,
            (),
        );
        params.destroy();
        Some(buffer)
    }

    /// A buffer in `file`, which the compositor copies into from the CPU.
    pub fn shared_buffer(
        &self,
        file: &File,
        width: u32,
        height: u32,
        format: wl_shm::Format,
    ) -> Option<WlBuffer> {
        let handle = self.queue.handle();
        let stride = i32::try_from(width * 4).ok()?;
        let height = i32::try_from(height).ok()?;
        let pool = self
            .shm
            .create_pool(file.as_fd(), stride * height, &handle, ());
        let buffer = pool.create_buffer(0, stride / 4, height, stride, format, &handle, ());
        pool.destroy();
        Some(buffer)
    }

    /// Asks for the next frame into `buffer`, which comes once the source
    /// changes.
    pub fn capture(&mut self, buffer: &WlBuffer) {
        if let Some(frame) = self.frame.take() {
            frame.destroy();
        }
        let frame = self.session.create_frame(&self.queue.handle(), ());
        frame.attach_buffer(buffer);
        frame.damage_buffer(0, 0, i32::MAX, i32::MAX);
        frame.capture();
        // Sent now, not at the next wait, which comes after the frame
        // before is encoded: the compositor copies at its next refresh.
        let _ = self.connection.flush();
        self.frame = Some(frame);
    }

    /// The next thing heard, waiting at most `timeout`, or for ever.
    ///
    /// # Errors
    /// When the compositor is gone.
    pub fn wait(&mut self, timeout: Option<Duration>) -> Result<Heard, CaptureError> {
        loop {
            // Before frames already heard, which keep coming while the
            // source changes faster than they are encoded.
            if input_waiting() {
                return Ok(Heard::Input);
            }
            if !self.state.heard.is_empty() {
                let heard = self.state.heard.remove(0);
                if matches!(heard, Heard::Ready(..) | Heard::Failed)
                    && let Some(frame) = self.frame.take()
                {
                    frame.destroy();
                }
                return Ok(heard);
            }
            self.connection.flush().map_err(|_| CaptureError::Lost)?;
            let Some(guard) = self.queue.prepare_read() else {
                self.queue
                    .dispatch_pending(&mut self.state)
                    .map_err(|_| CaptureError::Lost)?;
                continue;
            };
            let timeout = timeout.map(|timeout| Timespec {
                tv_sec: i64::try_from(timeout.as_secs()).unwrap_or(i64::MAX),
                tv_nsec: i64::from(timeout.subsec_nanos()),
            });
            let (wayland, input) = {
                let connection = guard.connection_fd();
                let stdin = rustix::stdio::stdin();
                let mut fds = [
                    PollFd::new(&connection, PollFlags::IN),
                    PollFd::new(&stdin, PollFlags::IN),
                ];
                match rustix::event::poll(&mut fds, timeout.as_ref()) {
                    Ok(_) | Err(rustix::io::Errno::INTR) => {}
                    Err(_) => return Err(CaptureError::Lost),
                }
                (!fds[0].revents().is_empty(), !fds[1].revents().is_empty())
            };
            if wayland {
                match guard.read() {
                    Ok(_) => {}
                    Err(WaylandError::Io(error)) if error.kind() == io::ErrorKind::WouldBlock => {}
                    Err(_) => return Err(CaptureError::Lost),
                }
                self.queue
                    .dispatch_pending(&mut self.state)
                    .map_err(|_| CaptureError::Lost)?;
            } else {
                drop(guard);
            }
            if !self.state.heard.is_empty() {
                continue;
            }
            if input {
                return Ok(Heard::Input);
            }
            if !wayland {
                return Ok(Heard::Nothing);
            }
        }
    }
}

fn input_waiting() -> bool {
    let stdin = rustix::stdio::stdin();
    let mut fds = [PollFd::new(&stdin, PollFlags::IN)];
    rustix::event::poll(&mut fds, Some(&Timespec::default())).is_ok_and(|ready| ready > 0)
}

impl Drop for Capture {
    fn drop(&mut self) {
        if let Some(frame) = self.frame.take() {
            frame.destroy();
        }
        self.session.destroy();
        let _ = self.connection.flush();
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlOutput, ()> for State {
    fn event(
        state: &mut Self,
        output: &WlOutput,
        event: wl_output::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Name { name } = event
            && let Some((_, named)) = state.outputs.iter_mut().find(|(kept, _)| kept == output)
        {
            *named = name;
        }
    }
}

impl Dispatch<ExtForeignToplevelListV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ExtForeignToplevelListV1,
        event: ext_foreign_toplevel_list_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_foreign_toplevel_list_v1::Event::Toplevel { toplevel } => {
                state.toplevels.push((toplevel, String::new()));
            }
            ext_foreign_toplevel_list_v1::Event::Finished => state.listed = true,
            _ => {}
        }
    }

    wayland_client::event_created_child!(State, ExtForeignToplevelListV1, [
        ext_foreign_toplevel_list_v1::EVT_TOPLEVEL_OPCODE => (ExtForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ExtForeignToplevelHandleV1, ()> for State {
    fn event(
        state: &mut Self,
        toplevel: &ExtForeignToplevelHandleV1,
        event: ext_foreign_toplevel_handle_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_foreign_toplevel_handle_v1::Event::Identifier { identifier } = event
            && let Some((_, named)) = state
                .toplevels
                .iter_mut()
                .find(|(kept, _)| kept == toplevel)
        {
            *named = identifier;
        }
    }
}

impl Dispatch<ExtImageCopyCaptureSessionV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ExtImageCopyCaptureSessionV1,
        event: ext_image_copy_capture_session_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use ext_image_copy_capture_session_v1::Event;
        let pending = &mut state.pending;
        match event {
            Event::BufferSize { width, height } => {
                pending.width = width;
                pending.height = height;
            }
            Event::ShmFormat {
                format: WEnum::Value(format),
            } => pending.shm.push(format),
            Event::DmabufDevice { device } => {
                pending.device = device.try_into().ok().map(u64::from_ne_bytes);
            }
            Event::DmabufFormat { format, modifiers } => {
                let modifiers = modifiers
                    .chunks_exact(8)
                    .filter_map(|bytes| bytes.try_into().ok().map(u64::from_ne_bytes))
                    .collect();
                pending.dmabuf.push((format, modifiers));
            }
            Event::Done => {
                let constraints = std::mem::take(pending);
                state.heard.push(Heard::Constraints(constraints));
            }
            Event::Stopped => state.heard.push(Heard::Stopped),
            _ => {}
        }
    }
}

impl Dispatch<ExtImageCopyCaptureFrameV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ExtImageCopyCaptureFrameV1,
        event: ext_image_copy_capture_frame_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use ext_image_copy_capture_frame_v1::Event;
        match event {
            Event::Transform {
                transform: WEnum::Value(transform),
            } => state.transform = Some(transform),
            Event::PresentationTime {
                tv_sec_hi,
                tv_sec_lo,
                tv_nsec,
            } => {
                let seconds = (u64::from(tv_sec_hi) << 32) | u64::from(tv_sec_lo);
                state.shown = Some(Duration::new(seconds, tv_nsec));
            }
            Event::Ready => {
                let transform = state.transform.take().unwrap_or(Transform::Normal);
                state
                    .heard
                    .push(Heard::Ready(transform, state.shown.take()));
            }
            Event::Failed { reason } => {
                state.transform = None;
                state.shown = None;
                // New constraints come on their own and the frame is asked
                // again with them.
                let heard = match reason {
                    WEnum::Value(FailureReason::Stopped) => Heard::Stopped,
                    _ => Heard::Failed,
                };
                state.heard.push(heard);
            }
            _ => {}
        }
    }
}

delegate_noop!(State: ignore WlShm);
delegate_noop!(State: ignore WlShmPool);
delegate_noop!(State: ignore WlBuffer);
delegate_noop!(State: ignore ZwpLinuxDmabufV1);
delegate_noop!(State: ignore ZwpLinuxBufferParamsV1);
delegate_noop!(State: ExtImageCopyCaptureManagerV1);
delegate_noop!(State: ExtOutputImageCaptureSourceManagerV1);
delegate_noop!(State: ExtForeignToplevelImageCaptureSourceManagerV1);
delegate_noop!(State: ExtImageCaptureSourceV1);
