//! What the PC's pointer looks like over the display being streamed, watched on
//! a thread of its own for the client to draw it itself.

use std::{
    fs::File,
    io::{self, Write as _},
    os::{
        fd::{AsFd, OwnedFd},
        unix::fs::FileExt as _,
    },
    sync::mpsc::Sender,
    thread,
};

use rustix::{
    event::{EventfdFlags, PollFd, PollFlags, eventfd, poll},
    fs::{MemfdFlags, memfd_create},
    io::Errno,
};
use wayland_client::{
    Connection, Dispatch, EventQueue, QueueHandle, WEnum,
    backend::WaylandError,
    delegate_noop,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_buffer::WlBuffer,
        wl_output::{self, WlOutput},
        wl_pointer::WlPointer,
        wl_registry::{self, WlRegistry},
        wl_seat::{self, WlSeat},
        wl_shm::{Format, WlShm},
        wl_shm_pool::WlShmPool,
    },
};
use wayland_protocols::ext::{
    image_capture_source::v1::client::{
        ext_image_capture_source_v1::ExtImageCaptureSourceV1,
        ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1,
    },
    image_copy_capture::v1::client::{
        ext_image_copy_capture_cursor_session_v1::{self, ExtImageCopyCaptureCursorSessionV1},
        ext_image_copy_capture_frame_v1::{self, ExtImageCopyCaptureFrameV1, FailureReason},
        ext_image_copy_capture_manager_v1::ExtImageCopyCaptureManagerV1,
        ext_image_copy_capture_session_v1::{self, ExtImageCopyCaptureSessionV1},
    },
};

use crate::net::look::Look;

/// What became of the pointer.
#[derive(PartialEq, Eq)]
pub enum Seen {
    Looks(Look),
    Shown,
    Hidden,
}

impl std::fmt::Debug for Seen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Looks(look) => write!(f, "{}x{} at {:?}", look.width, look.height, look.hotspot),
            Self::Shown => f.write_str("shown"),
            Self::Hidden => f.write_str("hidden"),
        }
    }
}

/// Stops watching when dropped.
pub struct Watch {
    stop: OwnedFd,
}

impl Drop for Watch {
    fn drop(&mut self) {
        let _ = rustix::io::write(&self.stop, &1_u64.to_ne_bytes());
    }
}

/// Starts watching the pointer over the display named `output`, telling `seen`
/// and waking `wake`. A compositor that cannot tell leaves the client without a
/// pointer of the PC's, the rest of the stream as it is.
///
/// # Errors
/// When the thread cannot be started.
pub fn watch(output: &str, seen: Sender<Seen>, wake: OwnedFd) -> Result<Watch, io::Error> {
    let stop = eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK)?;
    let stopped = stop.try_clone()?;
    let output = output.to_owned();
    thread::Builder::new()
        .name("pointer look".to_owned())
        .spawn(move || {
            if let Err(error) = run(&output, seen, wake, &stopped) {
                tracing::warn!("the look of the pointer cannot be told: {error}");
            }
        })?;
    Ok(Watch { stop })
}

#[derive(Debug, thiserror::Error)]
enum WatchError {
    #[error("cannot reach the compositor: {0}")]
    Connect(String),
    #[error("the compositor lacks {0}")]
    Missing(&'static str),
    #[error("lost the compositor")]
    Lost,
    #[error("there is no display named {0}")]
    NoDisplay(String),
    #[error("{0}")]
    Io(#[from] io::Error),
}

struct Watching {
    told: Sender<Seen>,
    wake: OwnedFd,
    shm: WlShm,
    session: Option<ExtImageCopyCaptureSessionV1>,
    outputs: Vec<(WlOutput, String)>,
    seat_pointer: Option<WlPointer>,
    /// The size told since the last `done`, and the size a buffer was made for.
    size: (i32, i32),
    memory: Option<Memory>,
    frame_out: bool,
    hotspot: (i32, i32),
    last: Option<(u16, u16, Vec<u8>)>,
    over: bool,
    failed: bool,
}

struct Memory {
    file: File,
    buffer: WlBuffer,
    size: (i32, i32),
}

impl Watching {
    fn tell(&self, seen: Seen) {
        tracing::debug!("the pointer: {seen:?}");
        if self.told.send(seen).is_ok() {
            let _ = rustix::io::write(&self.wake, &1_u64.to_ne_bytes());
        }
    }

    fn make_memory(&mut self, handle: &QueueHandle<Self>) -> Result<(), io::Error> {
        let (width, height) = self.size;
        if width <= 0 || height <= 0 {
            return Ok(());
        }
        if let Some(memory) = self.memory.take() {
            memory.buffer.destroy();
        }
        let bytes = width * height * 4;
        let fd = memfd_create("pointer look", MemfdFlags::CLOEXEC)?;
        let mut file = File::from(fd);
        file.write_all(&vec![0; bytes as usize])?;
        let pool = self.shm.create_pool(file.as_fd(), bytes, handle, ());
        let buffer = pool.create_buffer(0, width, height, width * 4, Format::Argb8888, handle, ());
        pool.destroy();
        self.memory = Some(Memory {
            file,
            buffer,
            size: self.size,
        });
        Ok(())
    }

    fn capture(&mut self, handle: &QueueHandle<Self>) {
        let (Some(session), Some(memory)) = (&self.session, &self.memory) else {
            return;
        };
        if self.frame_out {
            return;
        }
        let frame = session.create_frame(handle, ());
        frame.attach_buffer(&memory.buffer);
        frame.damage_buffer(0, 0, memory.size.0, memory.size.1);
        frame.capture();
        self.frame_out = true;
    }

    fn captured(&mut self) -> Result<(), io::Error> {
        let Some(memory) = &self.memory else {
            return Ok(());
        };
        let (width, height) = memory.size;
        let mut pixels = vec![0; (width * height * 4) as usize];
        memory.file.read_exact_at(&mut pixels, 0)?;
        self.last = Some((width as u16, height as u16, pixels));
        self.tell_look();
        Ok(())
    }

    fn tell_look(&self) {
        if let Some((width, height, pixels)) = &self.last {
            self.tell(Seen::Looks(Look {
                width: *width,
                height: *height,
                hotspot: (self.hotspot.0.max(0) as u16, self.hotspot.1.max(0) as u16),
                pixels: pixels.clone(),
            }));
            if self.over {
                self.tell(Seen::Shown);
            }
        }
    }
}

fn run(
    output: &str,
    told: Sender<Seen>,
    wake: OwnedFd,
    stopped: &OwnedFd,
) -> Result<(), WatchError> {
    let connection =
        Connection::connect_to_env().map_err(|error| WatchError::Connect(error.to_string()))?;
    let (globals, mut queue): (_, EventQueue<Watching>) =
        registry_queue_init(&connection).map_err(|error| WatchError::Connect(error.to_string()))?;
    let handle = queue.handle();
    let shm: WlShm = globals
        .bind(&handle, 1..=1, ())
        .map_err(|_| WatchError::Missing("wl_shm"))?;
    let sources: ExtOutputImageCaptureSourceManagerV1 = globals
        .bind(&handle, 1..=1, ())
        .map_err(|_| WatchError::Missing("ext_output_image_capture_source_manager_v1"))?;
    let capture: ExtImageCopyCaptureManagerV1 = globals
        .bind(&handle, 1..=1, ())
        .map_err(|_| WatchError::Missing("ext_image_copy_capture_manager_v1"))?;
    let _seat: WlSeat = globals
        .bind(&handle, 1..=1, ())
        .map_err(|_| WatchError::Missing("wl_seat"))?;
    let mut watching = Watching {
        told,
        wake,
        shm,
        session: None,
        outputs: Vec::new(),
        seat_pointer: None,
        size: (0, 0),
        memory: None,
        frame_out: false,
        hotspot: (0, 0),
        last: None,
        over: false,
        failed: false,
    };
    for global in globals.contents().clone_list() {
        if global.interface == "wl_output" {
            let bound: WlOutput =
                globals
                    .registry()
                    .bind(global.name, global.version.min(4), &handle, ());
            watching.outputs.push((bound, String::new()));
        }
    }
    queue
        .roundtrip(&mut watching)
        .map_err(|_| WatchError::Lost)?;
    let display = watching
        .outputs
        .iter()
        .find(|(_, named)| named == output)
        .map(|(bound, _)| bound.clone())
        .ok_or_else(|| WatchError::NoDisplay(output.to_owned()))?;
    let pointer = watching
        .seat_pointer
        .clone()
        .ok_or(WatchError::Missing("a pointer"))?;
    let source = sources.create_source(&display, &handle, ());
    let cursor = capture.create_pointer_cursor_session(&source, &pointer, &handle, ());
    watching.session = Some(cursor.get_capture_session(&handle, ()));

    while !watching.failed {
        connection.flush().map_err(|_| WatchError::Lost)?;
        let Some(guard) = queue.prepare_read() else {
            queue
                .dispatch_pending(&mut watching)
                .map_err(|_| WatchError::Lost)?;
            continue;
        };
        let compositor = guard.connection_fd();
        let mut fds = [
            PollFd::new(&compositor, PollFlags::IN),
            PollFd::new(stopped, PollFlags::IN),
        ];
        loop {
            match poll(&mut fds, None) {
                Ok(_) => break,
                Err(Errno::INTR) => {}
                Err(_) => return Err(WatchError::Lost),
            }
        }
        if !fds[1].revents().is_empty() {
            return Ok(());
        }
        if !fds[0].revents().is_empty() {
            match guard.read() {
                Ok(_) => {}
                Err(WaylandError::Io(error)) if error.kind() == io::ErrorKind::WouldBlock => {}
                Err(_) => return Err(WatchError::Lost),
            }
        }
        queue
            .dispatch_pending(&mut watching)
            .map_err(|_| WatchError::Lost)?;
    }
    Ok(())
}

impl Dispatch<ExtImageCopyCaptureSessionV1, ()> for Watching {
    fn event(
        watching: &mut Self,
        _: &ExtImageCopyCaptureSessionV1,
        event: ext_image_copy_capture_session_v1::Event,
        (): &(),
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        match event {
            ext_image_copy_capture_session_v1::Event::BufferSize { width, height } => {
                watching.size = (width.cast_signed(), height.cast_signed());
            }
            ext_image_copy_capture_session_v1::Event::Done => {
                let current = watching.memory.as_ref().map(|memory| memory.size);
                if current != Some(watching.size)
                    && let Err(error) = watching.make_memory(handle)
                {
                    tracing::warn!("no memory for the look of the pointer: {error}");
                    watching.failed = true;
                    return;
                }
                watching.capture(handle);
            }
            ext_image_copy_capture_session_v1::Event::Stopped => watching.failed = true,
            _ => {}
        }
    }
}

impl Dispatch<ExtImageCopyCaptureFrameV1, ()> for Watching {
    fn event(
        watching: &mut Self,
        frame: &ExtImageCopyCaptureFrameV1,
        event: ext_image_copy_capture_frame_v1::Event,
        (): &(),
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        match event {
            ext_image_copy_capture_frame_v1::Event::Ready => {
                frame.destroy();
                watching.frame_out = false;
                if let Err(error) = watching.captured() {
                    tracing::warn!("cannot read the look of the pointer: {error}");
                }
                watching.capture(handle);
            }
            ext_image_copy_capture_frame_v1::Event::Failed { reason } => {
                frame.destroy();
                watching.frame_out = false;
                match reason {
                    // A new size is on its way, and with its `done` a new try.
                    WEnum::Value(FailureReason::BufferConstraints) => {}
                    _ => watching.failed = true,
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<ExtImageCopyCaptureCursorSessionV1, ()> for Watching {
    fn event(
        watching: &mut Self,
        _: &ExtImageCopyCaptureCursorSessionV1,
        event: ext_image_copy_capture_cursor_session_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_image_copy_capture_cursor_session_v1::Event::Enter => {
                watching.over = true;
                if watching.last.is_some() {
                    watching.tell(Seen::Shown);
                }
            }
            ext_image_copy_capture_cursor_session_v1::Event::Leave => {
                watching.over = false;
                watching.tell(Seen::Hidden);
            }
            ext_image_copy_capture_cursor_session_v1::Event::Hotspot { x, y }
                if watching.hotspot != (x, y) =>
            {
                watching.hotspot = (x, y);
                watching.tell_look();
            }
            _ => {}
        }
    }
}

impl Dispatch<WlSeat, ()> for Watching {
    fn event(
        watching: &mut Self,
        seat: &WlSeat,
        event: wl_seat::Event,
        (): &(),
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(capabilities),
        } = event
            && capabilities.contains(wl_seat::Capability::Pointer)
            && watching.seat_pointer.is_none()
        {
            watching.seat_pointer = Some(seat.get_pointer(handle, ()));
        }
    }
}

impl Dispatch<WlOutput, ()> for Watching {
    fn event(
        watching: &mut Self,
        output: &WlOutput,
        event: wl_output::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Name { name } = event
            && let Some((_, named)) = watching
                .outputs
                .iter_mut()
                .find(|(known, _)| known == output)
        {
            *named = name;
        }
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for Watching {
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

delegate_noop!(Watching: ignore WlShm);
delegate_noop!(Watching: ignore WlShmPool);
delegate_noop!(Watching: ignore WlBuffer);
delegate_noop!(Watching: ignore WlPointer);
delegate_noop!(Watching: ignore ExtImageCaptureSourceV1);
delegate_noop!(Watching: ignore ExtOutputImageCaptureSourceManagerV1);
delegate_noop!(Watching: ignore ExtImageCopyCaptureManagerV1);
