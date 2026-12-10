//! A client of wlr-screencopy, copying an output or a part of it once.

use std::{
    io::Write,
    os::{
        fd::AsFd,
        unix::{fs::FileExt, net::UnixStream},
    },
};

use meridian::control::Image;
use wayland_client::{
    Connection, Dispatch, DispatchError, Proxy, QueueHandle, WEnum,
    backend::{WaylandError, protocol::ProtocolError},
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_buffer::WlBuffer,
        wl_output::{self, WlOutput},
        wl_registry,
        wl_shm::{self, WlShm},
        wl_shm_pool::WlShmPool,
    },
};
use wayland_protocols_wlr::screencopy::v1::client::{
    zwlr_screencopy_frame_v1::{self, ZwlrScreencopyFrameV1},
    zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1,
};

#[derive(Default)]
struct Copying {
    outputs: Vec<(WlOutput, String)>,
    size: Option<(i32, i32)>,
    described: bool,
    outcome: Option<bool>,
}

/// An output, or a part of it in its own coordinates, as copied, the cursor
/// in it when `cursor`; none when the compositor would not.
pub fn screencopy(
    stream: UnixStream,
    name: &str,
    part: Option<(i32, i32, i32, i32)>,
    cursor: bool,
) -> Option<Image> {
    copy(stream, name, part, cursor, (wl_shm::Format::Argb8888, None))
        .expect("a copy asked for rightly")
}

/// The error that ends a client copying an output into a buffer of
/// `format` and `size`, or of the size offered; none when the copy is taken.
pub fn screencopy_in(
    stream: UnixStream,
    name: &str,
    format: wl_shm::Format,
    size: Option<(i32, i32)>,
) -> Option<ProtocolError> {
    copy(stream, name, None, false, (format, size)).err()
}

fn copy(
    stream: UnixStream,
    name: &str,
    part: Option<(i32, i32, i32, i32)>,
    cursor: bool,
    (format, size): (wl_shm::Format, Option<(i32, i32)>),
) -> Result<Option<Image>, ProtocolError> {
    let connection = Connection::from_socket(stream).expect("a connection");
    let (globals, mut queue) = registry_queue_init::<Copying>(&connection).expect("the globals");
    let handle = queue.handle();
    let shm: WlShm = globals.bind(&handle, 1..=1, ()).expect("wl_shm");
    let manager: ZwlrScreencopyManagerV1 = globals
        .bind(&handle, 3..=3, ())
        .expect("zwlr_screencopy_manager_v1");
    for global in globals.contents().clone_list() {
        if global.interface == "wl_output" {
            let _: WlOutput = globals.registry().bind(global.name, 4, &handle, ());
        }
    }
    let mut copying = Copying::default();
    queue.roundtrip(&mut copying).expect("the outputs named");
    let (output, _) = copying
        .outputs
        .iter()
        .find(|(_, named)| named == name)
        .unwrap_or_else(|| panic!("no output named {name}"));
    let overlay = i32::from(cursor);
    let frame = match part {
        None => manager.capture_output(overlay, output, &handle, ()),
        Some((x, y, width, height)) => {
            manager.capture_output_region(overlay, output, x, y, width, height, &handle, ())
        }
    };
    while !copying.described && copying.outcome.is_none() {
        queue
            .blocking_dispatch(&mut copying)
            .expect("the buffer described");
    }
    if copying.outcome == Some(false) {
        return Ok(None);
    }
    let (width, height) = size.unwrap_or(copying.size.expect("an ARGB8888 buffer offered"));
    let mut file = tempfile::tempfile().expect("a file for the copy");
    file.write_all(&vec![0; (width * height * 4).unsigned_abs() as usize])
        .expect("room for the copy");
    let pool = shm.create_pool(file.as_fd(), width * height * 4, &handle, ());
    let buffer = pool.create_buffer(0, width, height, width * 4, format, &handle, ());
    pool.destroy();
    frame.copy(&buffer);
    while copying.outcome.is_none() {
        match queue.blocking_dispatch(&mut copying) {
            Err(DispatchError::Backend(WaylandError::Protocol(error))) => return Err(error),
            dispatched => {
                dispatched.expect("the copy");
            }
        }
    }
    if copying.outcome != Some(true) {
        return Ok(None);
    }
    let mut bytes = vec![0; (width * height * 4).unsigned_abs() as usize];
    file.read_exact_at(&mut bytes, 0).expect("the copy read");
    Ok(Some(Image {
        width: width.unsigned_abs(),
        height: height.unsigned_abs(),
        pixels: bytes
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|pixel| [pixel[2], pixel[1], pixel[0], pixel[3]])
            .collect(),
    }))
}

impl Dispatch<ZwlrScreencopyFrameV1, ()> for Copying {
    fn event(
        copying: &mut Self,
        _: &ZwlrScreencopyFrameV1,
        event: zwlr_screencopy_frame_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_screencopy_frame_v1::Event::Buffer {
                format: WEnum::Value(wl_shm::Format::Argb8888),
                width,
                height,
                ..
            } => copying.size = Some((width.cast_signed(), height.cast_signed())),
            zwlr_screencopy_frame_v1::Event::BufferDone => copying.described = true,
            zwlr_screencopy_frame_v1::Event::Ready { .. } => copying.outcome = Some(true),
            zwlr_screencopy_frame_v1::Event::Failed => copying.outcome = Some(false),
            _ => {}
        }
    }
}

impl Dispatch<WlOutput, ()> for Copying {
    fn event(
        copying: &mut Self,
        output: &WlOutput,
        event: wl_output::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Name { name } = event {
            copying.outputs.push((output.clone(), name));
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Copying {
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
        impl Dispatch<$interface, ()> for Copying {
            fn event(_: &mut Self, _: &$interface, _: <$interface as Proxy>::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}

ignore_events!(WlShm, WlShmPool, WlBuffer, ZwlrScreencopyManagerV1);
