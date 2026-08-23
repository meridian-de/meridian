//! A screen locker: it asks for the lock, covers every output in one color
//! and tells the test what reaches it.

use std::{
    io::Write,
    os::{fd::AsFd, unix::net::UnixStream},
    sync::mpsc::Sender,
};

use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, WEnum,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_buffer::{self, WlBuffer},
        wl_compositor::WlCompositor,
        wl_keyboard::{self, WlKeyboard},
        wl_output::WlOutput,
        wl_pointer::{self, WlPointer},
        wl_registry,
        wl_seat::{self, WlSeat},
        wl_shm::{self, WlShm},
        wl_shm_pool::WlShmPool,
        wl_surface::WlSurface,
    },
};
use wayland_protocols::ext::session_lock::v1::client::{
    ext_session_lock_manager_v1::ExtSessionLockManagerV1,
    ext_session_lock_surface_v1::{self, ExtSessionLockSurfaceV1},
    ext_session_lock_v1::{self, ExtSessionLockV1},
};

use super::heard::{Listener, Running};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Locking {
    /// The session is its to hold.
    Locked,
    /// It was refused the lock, or the lock was taken back.
    Finished,
    /// One of its lock surfaces was drawn for the first time.
    Drawn,
    /// An evdev key code, pressed.
    Key(u32),
    /// A pointer button went down on one of its surfaces.
    Button,
}

pub struct Locker {
    running: Running<Locking>,
    connection: Connection,
    lock: ExtSessionLockV1,
}

impl Locker {
    /// Asks for the lock, covering each output in `color` (0xRRGGBB) once
    /// it is told to.
    pub fn lock(stream: UnixStream, color: u32) -> Self {
        let connection =
            Connection::from_socket(stream.try_clone().unwrap()).expect("a connection");
        let (globals, queue) = registry_queue_init::<Client>(&connection).expect("the globals");
        let handle = queue.handle();
        let manager: ExtSessionLockManagerV1 = globals
            .bind(&handle, 1..=1, ())
            .expect("ext_session_lock_manager_v1");
        let seat: WlSeat = globals.bind(&handle, 1..=9, ()).expect("wl_seat");
        let lock = manager.lock(&handle, ());
        let mut client = Client {
            compositor: globals.bind(&handle, 4..=6, ()).expect("wl_compositor"),
            shm: globals.bind(&handle, 1..=1, ()).expect("wl_shm"),
            color,
            surfaces: Vec::new(),
            heard: None,
            _seat: seat,
        };
        for global in globals.contents().clone_list() {
            if global.interface == "wl_output" {
                let output: WlOutput = globals.registry().bind(global.name, 4, &handle, ());
                let surface = client.compositor.create_surface(&handle, ());
                let index = client.surfaces.len();
                let lock_surface = lock.get_lock_surface(&surface, &output, &handle, index);
                client.surfaces.push(Surface {
                    surface,
                    _lock_surface: lock_surface,
                    drawn: false,
                });
            }
        }
        connection.flush().expect("the lock asked for");
        let mut queue = queue;
        let running = Running::spawn(stream, move |_, heard| {
            client.heard = Some(heard);
            while queue.blocking_dispatch(&mut client).is_ok() {}
        });
        Self {
            running,
            connection,
            lock,
        }
    }

    pub fn heard(&self) -> &Listener<Locking> {
        self.running.heard()
    }

    #[track_caller]
    pub fn wait_locked(&self) {
        self.heard()
            .wait_for("the session locked", |heard| *heard == Locking::Locked);
    }

    pub fn unlock(&self) {
        self.lock.unlock_and_destroy();
        self.connection.flush().expect("the unlock sent");
    }

    /// Lets go of the lock without unlocking, which the protocol forbids.
    pub fn destroy(&self) {
        self.lock.destroy();
        self.connection.flush().expect("the destroy sent");
    }

    /// Drops the connection, the way a locker that crashes does.
    pub fn kill(self) {
        self.running.kill();
    }
}

struct Surface {
    surface: WlSurface,
    _lock_surface: ExtSessionLockSurfaceV1,
    drawn: bool,
}

struct Client {
    compositor: WlCompositor,
    shm: WlShm,
    color: u32,
    surfaces: Vec<Surface>,
    heard: Option<Sender<Locking>>,
    _seat: WlSeat,
}

impl Client {
    fn hear(&self, locking: Locking) {
        if let Some(heard) = &self.heard {
            let _ = heard.send(locking);
        }
    }

    fn draw(&mut self, index: usize, (width, height): (i32, i32), handle: &QueueHandle<Self>) {
        let stride = width * 4;
        let pixel = (0xFF00_0000 | self.color).to_le_bytes();
        let mut file = tempfile::tempfile().expect("a file for shared memory");
        file.write_all(&pixel.repeat((width * height).unsigned_abs() as usize))
            .expect("pixels written");
        let pool = self
            .shm
            .create_pool(file.as_fd(), stride * height, handle, ());
        let buffer = pool.create_buffer(
            0,
            width,
            height,
            stride,
            wl_shm::Format::Argb8888,
            handle,
            (),
        );
        pool.destroy();
        let surface = &mut self.surfaces[index];
        surface.surface.attach(Some(&buffer), 0, 0);
        surface.surface.damage_buffer(0, 0, width, height);
        surface.surface.commit();
        if !surface.drawn {
            surface.drawn = true;
            self.hear(Locking::Drawn);
        }
    }
}

impl Dispatch<ExtSessionLockV1, ()> for Client {
    fn event(
        client: &mut Self,
        _: &ExtSessionLockV1,
        event: ext_session_lock_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_session_lock_v1::Event::Locked => client.hear(Locking::Locked),
            ext_session_lock_v1::Event::Finished => client.hear(Locking::Finished),
            _ => {}
        }
    }
}

impl Dispatch<ExtSessionLockSurfaceV1, usize> for Client {
    fn event(
        client: &mut Self,
        lock_surface: &ExtSessionLockSurfaceV1,
        event: ext_session_lock_surface_v1::Event,
        &index: &usize,
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        if let ext_session_lock_surface_v1::Event::Configure {
            serial,
            width,
            height,
        } = event
        {
            lock_surface.ack_configure(serial);
            client.draw(index, (width.cast_signed(), height.cast_signed()), handle);
        }
    }
}

impl Dispatch<WlSeat, ()> for Client {
    fn event(
        _: &mut Self,
        seat: &WlSeat,
        event: wl_seat::Event,
        (): &(),
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(capabilities),
        } = event
        {
            if capabilities.contains(wl_seat::Capability::Keyboard) {
                seat.get_keyboard(handle, ());
            }
            if capabilities.contains(wl_seat::Capability::Pointer) {
                seat.get_pointer(handle, ());
            }
        }
    }
}

impl Dispatch<WlKeyboard, ()> for Client {
    fn event(
        client: &mut Self,
        _: &WlKeyboard,
        event: wl_keyboard::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_keyboard::Event::Key {
            key,
            state: WEnum::Value(wl_keyboard::KeyState::Pressed),
            ..
        } = event
        {
            client.hear(Locking::Key(key));
        }
    }
}

impl Dispatch<WlPointer, ()> for Client {
    fn event(
        client: &mut Self,
        _: &WlPointer,
        event: wl_pointer::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_pointer::Event::Button {
            state: WEnum::Value(wl_pointer::ButtonState::Pressed),
            ..
        } = event
        {
            client.hear(Locking::Button);
        }
    }
}

impl Dispatch<WlBuffer, ()> for Client {
    fn event(
        _: &mut Self,
        buffer: &WlBuffer,
        event: wl_buffer::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = event {
            buffer.destroy();
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Client {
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
        impl Dispatch<$interface, ()> for Client {
            fn event(_: &mut Self, _: &$interface, _: <$interface as Proxy>::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}

ignore_events!(
    WlCompositor,
    WlShm,
    WlShmPool,
    WlSurface,
    WlOutput,
    ExtSessionLockManagerV1
);
