//! A screen locker: it asks for the lock, covers every output in one color
//! and tells the test what reaches it.

use std::{
    io::Write,
    os::{fd::AsFd, unix::net::UnixStream},
    sync::mpsc::Sender,
};

use wayland_client::{
    Connection, Dispatch, DispatchError, Proxy, QueueHandle, WEnum,
    backend::WaylandError,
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
    /// The layout its keyboard was told is in use.
    Layout(u32),
    /// The depressed modifiers its keyboard was told are in effect.
    Modifiers(u32),
    /// A pointer button went down on one of its surfaces.
    Button,
    /// It was ended for a protocol error: the interface and the code.
    Error(String, u32),
}

/// How a locker goes about locking, for the ones that break the protocol.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Manner {
    #[default]
    Proper,
    /// Lets go of the lock as soon as it asks for it.
    GivesUp,
    /// Draws its surfaces before it makes them lock surfaces.
    Predrawn,
    /// Draws each surface a pixel wider than it is asked to.
    Oversized,
    /// Acknowledges each configure twice.
    AcksTwice,
    /// Commits its surfaces before it acknowledges their first configure.
    CommitsFirst,
    /// Takes the buffer away from its surfaces once it drew on them.
    Unmaps,
    /// Makes one surface the lock surface of every output.
    OneSurface,
    /// Makes two lock surfaces for the first output.
    Doubled,
    /// Unlocks as soon as it asks for the lock.
    UnlocksAtOnce,
    /// Covers displays that come while it holds the lock too.
    FollowsDisplays,
}

pub struct Locker {
    running: Running<Locking>,
    connection: Connection,
    lock: ExtSessionLockV1,
    handle: QueueHandle<Client>,
    compositor: WlCompositor,
    outputs: Vec<WlOutput>,
    lock_surfaces: Vec<ExtSessionLockSurfaceV1>,
}

impl Locker {
    /// Asks for the lock, covering each output in `color` (0xRRGGBB) once
    /// it is told to.
    pub fn lock(stream: UnixStream, color: u32) -> Self {
        Self::lock_in(stream, color, Manner::Proper)
    }

    pub fn lock_in(stream: UnixStream, color: u32, manner: Manner) -> Self {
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
            manner,
            drawn: Vec::new(),
            heard: None,
            lock: lock.clone(),
            _seat: seat,
        };
        let mut outputs = Vec::new();
        let mut lock_surfaces = Vec::new();
        let first = client.compositor.create_surface(&handle, ());
        for global in globals.contents().clone_list() {
            if global.interface == "wl_output" {
                let output: WlOutput = globals.registry().bind(global.name, 4, &handle, ());
                let surface = if manner == Manner::OneSurface || outputs.is_empty() {
                    first.clone()
                } else {
                    client.compositor.create_surface(&handle, ())
                };
                if manner == Manner::Predrawn {
                    client.draw(&surface, (16, 16), &handle);
                }
                lock_surfaces.push(lock.get_lock_surface(
                    &surface,
                    &output,
                    &handle,
                    surface.clone(),
                ));
                if manner == Manner::CommitsFirst {
                    surface.commit();
                }
                outputs.push(output);
            }
        }
        match manner {
            Manner::GivesUp => lock.destroy(),
            Manner::UnlocksAtOnce => lock.unlock_and_destroy(),
            Manner::Doubled => {
                let surface = client.compositor.create_surface(&handle, ());
                lock.get_lock_surface(&surface, &outputs[0], &handle, surface.clone());
            }
            _ => {}
        }
        connection.flush().expect("the lock asked for");
        let compositor = client.compositor.clone();
        let mut queue = queue;
        let running = Running::spawn(stream, move |_, heard| {
            client.heard = Some(heard);
            loop {
                match queue.blocking_dispatch(&mut client) {
                    Ok(_) => {}
                    Err(DispatchError::Backend(WaylandError::Protocol(error))) => {
                        client.hear(Locking::Error(error.object_interface, error.code));
                        break;
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            running,
            connection,
            lock,
            handle,
            compositor,
            outputs,
            lock_surfaces,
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

    /// Destroys the lock surface it made for the `index`th output.
    pub fn destroy_surface(&self, index: usize) {
        self.lock_surfaces[index].destroy();
        self.connection.flush().expect("the destroy sent");
    }

    /// Makes a lock surface for the `index`th output again.
    pub fn cover_again(&mut self, index: usize) {
        let surface = self.compositor.create_surface(&self.handle, ());
        let lock_surface = self.lock.get_lock_surface(
            &surface,
            &self.outputs[index],
            &self.handle,
            surface.clone(),
        );
        self.lock_surfaces.push(lock_surface);
        self.connection.flush().expect("the lock surface asked for");
    }

    #[track_caller]
    pub fn wait_error(&self, interface: &str, code: u32) {
        self.heard()
            .wait_for(&format!("error {code} on {interface}"), |heard| {
                *heard == Locking::Error(interface.to_owned(), code)
            });
    }

    /// Drops the connection, the way a locker that crashes does.
    pub fn kill(self) {
        self.running.kill();
    }
}

struct Client {
    lock: ExtSessionLockV1,
    compositor: WlCompositor,
    shm: WlShm,
    color: u32,
    manner: Manner,
    drawn: Vec<WlSurface>,
    heard: Option<Sender<Locking>>,
    _seat: WlSeat,
}

impl Client {
    fn hear(&self, locking: Locking) {
        if let Some(heard) = &self.heard {
            let _ = heard.send(locking);
        }
    }

    fn draw(
        &mut self,
        surface: &WlSurface,
        (width, height): (i32, i32),
        handle: &QueueHandle<Self>,
    ) {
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
        surface.attach(Some(&buffer), 0, 0);
        surface.damage_buffer(0, 0, width, height);
        surface.commit();
        if !self.drawn.contains(surface) {
            self.drawn.push(surface.clone());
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

impl Dispatch<ExtSessionLockSurfaceV1, WlSurface> for Client {
    fn event(
        client: &mut Self,
        lock_surface: &ExtSessionLockSurfaceV1,
        event: ext_session_lock_surface_v1::Event,
        surface: &WlSurface,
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
            if client.manner == Manner::AcksTwice {
                lock_surface.ack_configure(serial);
            }
            let wider = i32::from(client.manner == Manner::Oversized);
            client.draw(
                surface,
                (width.cast_signed() + wider, height.cast_signed()),
                handle,
            );
            if client.manner == Manner::Unmaps {
                surface.attach(None, 0, 0);
                surface.commit();
            }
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
        match event {
            wl_keyboard::Event::Key {
                key,
                state: WEnum::Value(wl_keyboard::KeyState::Pressed),
                ..
            } => client.hear(Locking::Key(key)),
            wl_keyboard::Event::Modifiers {
                mods_depressed,
                group,
                ..
            } => {
                client.hear(Locking::Layout(group));
                client.hear(Locking::Modifiers(mods_depressed));
            }
            _ => {}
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
        client: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        if client.manner == Manner::FollowsDisplays
            && let wl_registry::Event::Global {
                name, interface, ..
            } = event
            && interface == "wl_output"
        {
            let output: WlOutput = registry.bind(name, 4, handle, ());
            let surface = client.compositor.create_surface(handle, ());
            client
                .lock
                .get_lock_surface(&surface, &output, handle, surface.clone());
        }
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
