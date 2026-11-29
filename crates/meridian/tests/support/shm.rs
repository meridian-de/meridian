//! Buffers in shared memory made and shown on the connection of the client
//! a window is of, as clients that get them wrong or change their files
//! under them do.

use std::{
    fs::File,
    io::Write,
    os::fd::AsFd,
    time::{Duration, Instant},
};

use wayland_client::{
    Connection, Dispatch, DispatchError, EventQueue, Proxy, QueueHandle,
    backend::{WaylandError, protocol::ProtocolError},
    globals::{GlobalList, GlobalListContents},
    protocol::{
        wl_buffer::WlBuffer,
        wl_compositor::WlCompositor,
        wl_registry,
        wl_shm::{self, WlShm},
        wl_shm_pool::WlShmPool,
        wl_subcompositor::WlSubcompositor,
        wl_subsurface::WlSubsurface,
        wl_surface::WlSurface,
    },
};

use super::{handoff::beside, turns::Turns};

/// What is asked of a pool of 16×16 pixels of four bytes.
#[derive(Debug, Clone, Copy)]
pub enum Asked {
    /// A pool of no bytes.
    EmptyPool,
    /// A pool whose file is the reading end of a pipe.
    PipePool,
    /// A buffer of a format never offered.
    UnknownFormat,
    /// A buffer whose rows are shorter than its pixels.
    ShortStride,
    /// A buffer reaching past the end of its pool.
    PastPool,
    /// A buffer before the start of its pool.
    NegativeOffset,
    /// The pool made smaller.
    Shrunk,
    /// The pool made of no size.
    Emptied,
    /// The pool made larger, and a buffer made in the room it gained.
    Grown,
}

const SIDE: i32 = 16;

fn ended(queue: &mut EventQueue<Making>) -> Option<ProtocolError> {
    match queue.roundtrip(&mut Making) {
        Err(DispatchError::Backend(WaylandError::Protocol(error))) => Some(error),
        _ => None,
    }
}

fn file(length: usize, pixel: [u8; 4]) -> File {
    let mut file = tempfile::tempfile().expect("a file for the pool");
    file.write_all(&pixel.repeat(length / 4))
        .expect("room for the pool");
    file
}

fn shm(globals: &GlobalList, handle: &QueueHandle<Making>) -> WlShm {
    globals.bind(handle, 1..=2, ()).expect("wl_shm")
}

/// On the connection of `beside_of`, asks `asked` of `wl_shm`: the error that
/// ends the client for it, if any.
pub fn ask(beside_of: &WlSurface, asked: Asked) -> Option<ProtocolError> {
    let _turn = Turns::of(beside_of).hold();
    let (globals, mut queue) = beside::<Making>(beside_of);
    let handle = queue.handle();
    let shm = shm(&globals, &handle);
    let length = SIDE * SIDE * 4;
    let pool = match asked {
        Asked::EmptyPool => {
            shm.create_pool(file(64, [0; 4]).as_fd(), 0, &handle, ());
            return ended(&mut queue);
        }
        Asked::PipePool => {
            let (reading, _writing) = std::io::pipe().expect("a pipe");
            shm.create_pool(reading.as_fd(), length, &handle, ());
            return ended(&mut queue);
        }
        _ => shm.create_pool(
            file(length as usize * 2, [0; 4]).as_fd(),
            length,
            &handle,
            (),
        ),
    };
    let argb = wl_shm::Format::Argb8888;
    let buffer = |offset, stride, format| {
        pool.create_buffer(offset, SIDE, SIDE, stride, format, &handle, ());
    };
    match asked {
        Asked::UnknownFormat => buffer(0, SIDE * 4, wl_shm::Format::Yuyv),
        Asked::ShortStride => buffer(0, SIDE * 4 - 1, argb),
        Asked::PastPool => buffer(4, SIDE * 4, argb),
        Asked::NegativeOffset => buffer(-4, SIDE * 4, argb),
        Asked::Shrunk => pool.resize(length - 1),
        Asked::Emptied => pool.resize(0),
        Asked::Grown => {
            pool.resize(length * 2);
            buffer(length, SIDE * 4, argb);
        }
        Asked::EmptyPool | Asked::PipePool => unreachable!("asked of wl_shm above"),
    }
    ended(&mut queue)
}

/// A subsurface showing a buffer in shared memory, kept while held.
pub struct Shown {
    _surface: WlSurface,
    _subsurface: WlSubsurface,
    _buffer: WlBuffer,
    queue: EventQueue<Making>,
}

/// On the connection of `parent`, a subsurface of it at its corner showing
/// a buffer of 16×16 `pixel`s, four bytes each in `format`, and `parent`
/// committed with it; its file cut to nothing first if `cut`.
pub fn subsurface(parent: &WlSurface, format: wl_shm::Format, pixel: [u8; 4], cut: bool) -> Shown {
    show(parent, format, (pixel, [0; 4]), 0, cut)
}

/// As [`subsurface`], in ARGB8888, each row followed by four pixels of
/// `padding` that are not the buffer's.
pub fn padded_subsurface(parent: &WlSurface, pixel: [u8; 4], padding: [u8; 4]) -> Shown {
    show(parent, wl_shm::Format::Argb8888, (pixel, padding), 4, false)
}

fn show(
    parent: &WlSurface,
    format: wl_shm::Format,
    (pixel, padding): ([u8; 4], [u8; 4]),
    padded: i32,
    cut: bool,
) -> Shown {
    let _turn = Turns::of(parent).hold();
    let (globals, mut queue) = beside::<Making>(parent);
    let handle = queue.handle();
    let compositor: WlCompositor = globals.bind(&handle, 4..=6, ()).expect("wl_compositor");
    let subcompositor: WlSubcompositor =
        globals.bind(&handle, 1..=1, ()).expect("wl_subcompositor");
    let shm = shm(&globals, &handle);
    let stride = (SIDE + padded) * 4;
    let length = SIDE * stride;
    let mut file = tempfile::tempfile().expect("a file for the pool");
    let row = [pixel.repeat(SIDE as usize), padding.repeat(padded as usize)].concat();
    file.write_all(&row.repeat(SIDE as usize))
        .expect("room for the pool");
    let pool = shm.create_pool(file.as_fd(), length, &handle, ());
    let buffer = pool.create_buffer(0, SIDE, SIDE, stride, format, &handle, ());
    pool.destroy();
    if cut {
        file.set_len(0).expect("the file cut");
    }
    let surface = compositor.create_surface(&handle, ());
    let subsurface = subcompositor.get_subsurface(&surface, parent, &handle, ());
    surface.attach(Some(&buffer), 0, 0);
    surface.damage_buffer(0, 0, SIDE, SIDE);
    surface.commit();
    parent.commit();
    queue
        .roundtrip(&mut Making)
        .expect("the subsurface committed");
    Shown {
        _surface: surface,
        _subsurface: subsurface,
        _buffer: buffer,
        queue,
    }
}

impl Shown {
    /// The error that ends the client within a few seconds, if any.
    pub fn ended(&mut self) -> Option<ProtocolError> {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Some(error) = ended(&mut self.queue) {
                return Some(error);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        None
    }
}

/// Whether `wl_shm` offers `format`.
pub fn offers(beside_of: &WlSurface, format: wl_shm::Format) -> bool {
    let _turn = Turns::of(beside_of).hold();
    let (globals, mut queue) = beside::<Offered>(beside_of);
    let handle = queue.handle();
    let _shm: WlShm = globals.bind(&handle, 1..=2, ()).expect("wl_shm");
    let mut offered = Offered(Vec::new());
    queue.roundtrip(&mut offered).expect("the formats");
    offered.0.contains(&format)
}

struct Offered(Vec<wl_shm::Format>);

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Offered {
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

impl Dispatch<WlShm, ()> for Offered {
    fn event(
        offered: &mut Self,
        _: &WlShm,
        event: wl_shm::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_shm::Event::Format {
            format: wayland_client::WEnum::Value(format),
        } = event
        {
            offered.0.push(format);
        }
    }
}

struct Making;

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Making {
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
        impl Dispatch<$interface, ()> for Making {
            fn event(_: &mut Self, _: &$interface, _: <$interface as Proxy>::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}

ignore_events!(
    WlBuffer,
    WlCompositor,
    WlShm,
    WlShmPool,
    WlSubcompositor,
    WlSubsurface,
    WlSurface,
);

/// A subsurface showing large buffers in shared memory in ARGB8888, painted
/// whole and in parts, its parent committed with each: kept while held.
pub struct Canvas {
    surface: WlSurface,
    _subsurface: WlSubsurface,
    parent: WlSurface,
    shm: WlShm,
    queue: EventQueue<Making>,
    size: (i32, i32),
    pixels: Vec<u8>,
    buffers: Vec<WlBuffer>,
}

/// On the connection of `parent`, a subsurface of it at its corner, `size`
/// large, every pixel `pixel`; synchronized to its parent unless `desync`.
pub fn canvas(parent: &WlSurface, size: (i32, i32), pixel: [u8; 4], desync: bool) -> Canvas {
    let mut canvas = {
        let _turn = Turns::of(parent).hold();
        let (globals, queue) = beside::<Making>(parent);
        let handle = queue.handle();
        let compositor: WlCompositor = globals.bind(&handle, 4..=6, ()).expect("wl_compositor");
        let subcompositor: WlSubcompositor =
            globals.bind(&handle, 1..=1, ()).expect("wl_subcompositor");
        let surface = compositor.create_surface(&handle, ());
        let subsurface = subcompositor.get_subsurface(&surface, parent, &handle, ());
        if desync {
            subsurface.set_desync();
        }
        Canvas {
            surface,
            _subsurface: subsurface,
            parent: parent.clone(),
            shm: shm(&globals, &handle),
            queue,
            size: (0, 0),
            pixels: Vec::new(),
            buffers: Vec::new(),
        }
    };
    canvas.resize(size, pixel);
    canvas
}

impl Canvas {
    /// Paints `area`, x, y, width and height, `pixel`, saying that only it
    /// changed.
    pub fn paint(&mut self, (x, y, width, height): (i32, i32, i32, i32), pixel: [u8; 4]) {
        let stride = self.size.0 as usize * 4;
        for row in y..y + height {
            let start = row as usize * stride + x as usize * 4;
            self.pixels[start..start + width as usize * 4]
                .copy_from_slice(&pixel.repeat(width as usize));
        }
        self.show((x, y, width, height), false);
    }

    /// Makes it `size` large, every pixel `pixel`.
    pub fn resize(&mut self, size: (i32, i32), pixel: [u8; 4]) {
        self.size = size;
        self.pixels = pixel.repeat((size.0 * size.1) as usize);
        self.show((0, 0, size.0, size.1), false);
    }

    /// Shows it all again in a buffer whose file is cut to nothing under it.
    pub fn cut(&mut self) {
        self.show((0, 0, self.size.0, self.size.1), true);
    }

    fn show(&mut self, (x, y, width, height): (i32, i32, i32, i32), cut: bool) {
        let _turn = Turns::of(&self.parent).hold();
        let handle = self.queue.handle();
        let mut file = tempfile::tempfile().expect("a file for the pool");
        file.write_all(&self.pixels).expect("room for the pool");
        let (across, down) = self.size;
        let pool = self
            .shm
            .create_pool(file.as_fd(), across * down * 4, &handle, ());
        let buffer = pool.create_buffer(
            0,
            across,
            down,
            across * 4,
            wl_shm::Format::Argb8888,
            &handle,
            (),
        );
        pool.destroy();
        if cut {
            file.set_len(0).expect("the file cut");
        }
        self.surface.attach(Some(&buffer), 0, 0);
        self.surface.damage_buffer(x, y, width, height);
        self.surface.commit();
        self.parent.commit();
        self.buffers.push(buffer);
        let committed = self.queue.roundtrip(&mut Making);
        // A cut buffer may end the client within this roundtrip; `ended`
        // reports it.
        if !cut {
            committed.expect("the subsurface committed");
        }
    }

    /// The number its surface goes by on its connection.
    pub fn surface_id(&self) -> u32 {
        self.surface.id().protocol_id()
    }

    /// The error that ends the client within a few seconds, if any.
    pub fn ended(&mut self) -> Option<ProtocolError> {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Some(error) = ended(&mut self.queue) {
                return Some(error);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        None
    }
}
