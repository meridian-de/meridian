//! A client of ext-image-copy-capture, copying what an output or a window
//! shows into buffers of its own, frame after frame.

use std::{
    fs::File,
    io::Write,
    os::{
        fd::AsFd,
        unix::{fs::FileExt, net::UnixStream},
    },
    sync::{Arc, Mutex},
};

use meridian::control::Image;
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum,
    backend::ObjectId,
    event_created_child,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_buffer::WlBuffer,
        wl_output::{self, WlOutput},
        wl_registry,
        wl_shm::{self, WlShm},
        wl_shm_pool::WlShmPool,
    },
};
use wayland_protocols::ext::{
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
        ext_image_copy_capture_frame_v1::{self, ExtImageCopyCaptureFrameV1},
        ext_image_copy_capture_manager_v1::{ExtImageCopyCaptureManagerV1, Options},
        ext_image_copy_capture_session_v1::{self, ExtImageCopyCaptureSessionV1},
    },
};

use super::heard::{Listener, Running};

pub enum Source<'a> {
    Output(&'a str),
    /// The window with this app id.
    Window(&'a str),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Captured {
    /// The size buffers take now.
    Size(i32, i32),
    Ready(ObjectId),
    Failed(ObjectId, String),
    Stopped,
}

/// A capture session, and the frames asked of it.
pub struct Capture {
    running: Running<Captured>,
    connection: Connection,
    handle: QueueHandle<Capturing>,
    shm: WlShm,
    session: ExtImageCopyCaptureSessionV1,
    size: SharedSize,
}

/// A frame asked for, into a buffer of this size.
pub struct Shot {
    frame: ExtImageCopyCaptureFrameV1,
    file: File,
    pub width: i32,
    pub height: i32,
}

impl Shot {
    /// What the frame is told apart by in what is heard.
    pub fn id(&self) -> ObjectId {
        self.frame.id()
    }

    /// What the compositor copied in, once the frame is ready.
    pub fn image(&self) -> Image {
        let (width, height) = (self.width.unsigned_abs(), self.height.unsigned_abs());
        let mut bytes = vec![0; (width * height * 4) as usize];
        self.file
            .read_exact_at(&mut bytes, 0)
            .expect("the frame read");
        let pixels = bytes
            .chunks_exact(4)
            .flat_map(|pixel| [pixel[2], pixel[1], pixel[0], pixel[3]])
            .collect();
        Image {
            width,
            height,
            pixels,
        }
    }
}

impl Capture {
    pub fn new(stream: UnixStream, source: &Source) -> Self {
        let connection =
            Connection::from_socket(stream.try_clone().unwrap()).expect("a connection");
        let (globals, mut queue) =
            registry_queue_init::<Capturing>(&connection).expect("the globals");
        let handle = queue.handle();
        let shm: WlShm = globals.bind(&handle, 1..=1, ()).expect("wl_shm");
        let manager: ExtImageCopyCaptureManagerV1 = globals
            .bind(&handle, 1..=1, ())
            .expect("ext_image_copy_capture_manager_v1");
        let mut capturing = Capturing::default();
        let captured_source: ExtImageCaptureSourceV1 = match source {
            Source::Output(name) => {
                for global in globals.contents().clone_list() {
                    if global.interface == "wl_output" {
                        let _: WlOutput = globals.registry().bind(global.name, 4, &handle, ());
                    }
                }
                queue.roundtrip(&mut capturing).expect("the outputs named");
                let (output, _) = capturing
                    .outputs
                    .iter()
                    .find(|(_, named)| named == name)
                    .unwrap_or_else(|| panic!("no output named {name}"));
                let output = output.clone();
                let sources: ExtOutputImageCaptureSourceManagerV1 = globals
                    .bind(&handle, 1..=1, ())
                    .expect("ext_output_image_capture_source_manager_v1");
                sources.create_source(&output, &handle, ())
            }
            Source::Window(app_id) => {
                let _: ExtForeignToplevelListV1 = globals
                    .bind(&handle, 1..=1, ())
                    .expect("ext_foreign_toplevel_list_v1");
                let window = loop {
                    if let Some(window) = capturing
                        .toplevels
                        .iter()
                        .find(|(_, listed)| listed == app_id)
                    {
                        break window.0.clone();
                    }
                    queue
                        .blocking_dispatch(&mut capturing)
                        .expect("the windows listed");
                };
                let sources: ExtForeignToplevelImageCaptureSourceManagerV1 = globals
                    .bind(&handle, 1..=1, ())
                    .expect("ext_foreign_toplevel_image_capture_source_manager_v1");
                sources.create_source(&window, &handle, ())
            }
        };
        let session = manager.create_session(&captured_source, Options::empty(), &handle, ());
        let size = Arc::new(Mutex::new(None));
        capturing.size = Some(Arc::clone(&size));
        while size.lock().unwrap().is_none() {
            queue
                .blocking_dispatch(&mut capturing)
                .expect("the buffer size");
        }
        let running = Running::spawn(stream, move |_, heard| {
            capturing.heard = Some(heard);
            while queue.blocking_dispatch(&mut capturing).is_ok() {}
        });
        Self {
            running,
            connection,
            handle,
            shm,
            session,
            size,
        }
    }

    pub fn heard(&self) -> &Listener<Captured> {
        self.running.heard()
    }

    /// The size buffers take now.
    pub fn size(&self) -> (i32, i32) {
        self.size
            .lock()
            .unwrap()
            .expect("told before the session started")
    }

    /// Asks for a frame, into a buffer of the size buffers take now.
    pub fn shoot(&self) -> Shot {
        let (width, height) = self.size();
        let length = width * height * 4;
        let mut file = tempfile::tempfile().expect("a file for the frame");
        file.write_all(&vec![0; length.unsigned_abs() as usize])
            .expect("room for the frame");
        let pool = self.shm.create_pool(file.as_fd(), length, &self.handle, ());
        let buffer = pool.create_buffer(
            0,
            width,
            height,
            width * 4,
            wl_shm::Format::Argb8888,
            &self.handle,
            (),
        );
        pool.destroy();
        let frame = self.session.create_frame(&self.handle, ());
        frame.attach_buffer(&buffer);
        frame.damage_buffer(0, 0, width, height);
        frame.capture();
        self.connection.flush().expect("the frame asked for");
        Shot {
            frame,
            file,
            width,
            height,
        }
    }

    /// Asks for a frame and waits for it.
    #[track_caller]
    pub fn take(&self) -> Shot {
        let mark = self.heard().mark();
        let shot = self.shoot();
        let id = shot.id();
        self.heard().wait_since(mark, "the frame", |heard| {
            matches!(heard, Captured::Ready(ready) if *ready == id)
                || matches!(heard, Captured::Failed(failed, _) if *failed == id)
        });
        assert!(
            self.heard().heard().contains(&Captured::Ready(id)),
            "the frame failed: {:?}",
            self.heard().heard()
        );
        shot
    }
}

type SharedSize = Arc<Mutex<Option<(i32, i32)>>>;

#[derive(Default)]
struct Capturing {
    heard: Option<std::sync::mpsc::Sender<Captured>>,
    size: Option<SharedSize>,
    outputs: Vec<(WlOutput, String)>,
    toplevels: Vec<(ExtForeignToplevelHandleV1, String)>,
}

impl Capturing {
    fn hear(&self, captured: Captured) {
        if let Some(heard) = &self.heard {
            let _ = heard.send(captured);
        }
    }
}

impl Dispatch<ExtImageCopyCaptureSessionV1, ()> for Capturing {
    fn event(
        capturing: &mut Self,
        _: &ExtImageCopyCaptureSessionV1,
        event: ext_image_copy_capture_session_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_image_copy_capture_session_v1::Event::BufferSize { width, height } => {
                let (width, height) = (width.cast_signed(), height.cast_signed());
                if let Some(size) = &capturing.size {
                    *size.lock().unwrap() = Some((width, height));
                }
                capturing.hear(Captured::Size(width, height));
            }
            ext_image_copy_capture_session_v1::Event::Stopped => capturing.hear(Captured::Stopped),
            _ => {}
        }
    }
}

impl Dispatch<ExtImageCopyCaptureFrameV1, ()> for Capturing {
    fn event(
        capturing: &mut Self,
        frame: &ExtImageCopyCaptureFrameV1,
        event: ext_image_copy_capture_frame_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_image_copy_capture_frame_v1::Event::Ready => {
                capturing.hear(Captured::Ready(frame.id()));
            }
            ext_image_copy_capture_frame_v1::Event::Failed { reason } => {
                let reason = match reason {
                    WEnum::Value(reason) => format!("{reason:?}"),
                    WEnum::Unknown(reason) => reason.to_string(),
                };
                capturing.hear(Captured::Failed(frame.id(), reason));
            }
            _ => {}
        }
    }
}

impl Dispatch<WlOutput, ()> for Capturing {
    fn event(
        capturing: &mut Self,
        output: &WlOutput,
        event: wl_output::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Name { name } = event {
            capturing.outputs.push((output.clone(), name));
        }
    }
}

impl Dispatch<ExtForeignToplevelListV1, ()> for Capturing {
    fn event(
        _: &mut Self,
        _: &ExtForeignToplevelListV1,
        _: ext_foreign_toplevel_list_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }

    event_created_child!(Capturing, ExtForeignToplevelListV1, [
        ext_foreign_toplevel_list_v1::EVT_TOPLEVEL_OPCODE => (ExtForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ExtForeignToplevelHandleV1, ()> for Capturing {
    fn event(
        capturing: &mut Self,
        handle: &ExtForeignToplevelHandleV1,
        event: ext_foreign_toplevel_handle_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_foreign_toplevel_handle_v1::Event::AppId { app_id } = event {
            capturing.toplevels.push((handle.clone(), app_id));
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Capturing {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

macro_rules! ignore_events {
    ($($interface:ty),* $(,)?) => {$(
        impl Dispatch<$interface, ()> for Capturing {
            fn event(_: &mut Self, _: &$interface, _: <$interface as Proxy>::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}

ignore_events!(
    WlShm,
    WlShmPool,
    WlBuffer,
    ExtImageCopyCaptureManagerV1,
    ExtImageCaptureSourceV1,
    ExtOutputImageCaptureSourceManagerV1,
    ExtForeignToplevelImageCaptureSourceManagerV1,
);
