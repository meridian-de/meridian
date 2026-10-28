//! A window with subsurfaces of one color each, on a connection of its
//! own, and surfaces and subsurfaces used wrongly.

use std::{
    collections::HashMap,
    io::Write,
    os::{fd::AsFd, unix::net::UnixStream},
};

use wayland_client::{
    Connection, Dispatch, DispatchError, EventQueue, Proxy, QueueHandle,
    backend::{
        ObjectId, WaylandError,
        protocol::{Argument, Message, ProtocolError},
    },
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_buffer::{self, WlBuffer},
        wl_compositor::WlCompositor,
        wl_output::WlOutput,
        wl_registry,
        wl_shm::{self, WlShm},
        wl_shm_pool::WlShmPool,
        wl_subcompositor::WlSubcompositor,
        wl_subsurface::WlSubsurface,
        wl_surface::{self, WlSurface},
    },
};
use wayland_protocols::{
    wp::viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter},
    xdg::shell::client::{
        xdg_surface::{self, XdgSurface},
        xdg_toplevel::XdgToplevel,
        xdg_wm_base::{self, XdgWmBase},
    },
};

/// The color of the window under the subsurfaces.
pub const GREY: [u8; 3] = [0x80; 3];

/// What is done wrong with surfaces and subsurfaces.
#[derive(Debug, Clone, Copy)]
pub enum Misuse {
    OwnParent,
    DescendantParent,
    SecondSubsurface,
    WindowAsSubsurface,
    PlacedAboveItself,
    PlacedAboveAStranger,
    SurfaceBeforeSubsurface,
    UnknownTransform,
    ZeroScale,
    BufferUnevenAtItsScale,
    ScaleUnevenForItsBuffer,
    NestedTooDeep,
    NestedTooDeepFromBelow,
}

/// The interface and code of the error `misuse` ends its client with.
pub fn expected(misuse: Misuse) -> (&'static str, u32) {
    use Misuse::*;
    match misuse {
        OwnParent | DescendantParent | NestedTooDeep | NestedTooDeepFromBelow => {
            ("wl_subcompositor", 1)
        }
        SecondSubsurface | WindowAsSubsurface => ("wl_subcompositor", 0),
        PlacedAboveItself | PlacedAboveAStranger => ("wl_subsurface", 0),
        SurfaceBeforeSubsurface => ("wl_surface", 4),
        UnknownTransform => ("wl_surface", 1),
        ZeroScale => ("wl_surface", 0),
        BufferUnevenAtItsScale | ScaleUnevenForItsBuffer => ("wl_surface", 2),
    }
}

/// On a connection of its own, does `misuse`: the error that ends the
/// client for it, if any.
pub fn misuse(stream: UnixStream, misuse: Misuse) -> Option<ProtocolError> {
    use Misuse::*;
    let mut tree = Tree::new(stream, "misused");
    let child = tree.sub(None, [0xFF, 0, 0], (10, 10));
    let client = &mut tree.client;
    match misuse {
        OwnParent => {
            let surface = client.compositor.create_surface(&client.handle, ());
            client
                .subcompositor
                .get_subsurface(&surface, &surface, &client.handle, ());
        }
        DescendantParent => {
            let top = client.compositor.create_surface(&client.handle, ());
            let under = client.compositor.create_surface(&client.handle, ());
            client
                .subcompositor
                .get_subsurface(&under, &top, &client.handle, ());
            client
                .subcompositor
                .get_subsurface(&top, &under, &client.handle, ());
        }
        SecondSubsurface => {
            client
                .subcompositor
                .get_subsurface(&child.surface, &tree.root, &client.handle, ());
        }
        WindowAsSubsurface => {
            let other = client.compositor.create_surface(&client.handle, ());
            client
                .subcompositor
                .get_subsurface(&tree.root, &other, &client.handle, ());
        }
        PlacedAboveItself => child.subsurface.place_above(&child.surface),
        PlacedAboveAStranger => {
            let stranger = client.compositor.create_surface(&client.handle, ());
            child.subsurface.place_above(&stranger);
        }
        SurfaceBeforeSubsurface => child.surface.destroy(),
        UnknownTransform => send_number(
            &child.surface,
            wl_surface::REQ_SET_BUFFER_TRANSFORM_OPCODE,
            99,
        ),
        ZeroScale => child.surface.set_buffer_scale(0),
        BufferUnevenAtItsScale => {
            child.surface.set_buffer_scale(2);
            let buffer = client.buffer([0xFF, 0, 0], (11, 10));
            child.surface.attach(Some(&buffer), 0, 0);
            child.surface.commit();
        }
        ScaleUnevenForItsBuffer => {
            let buffer = client.buffer([0xFF, 0, 0], (11, 10));
            child.surface.attach(Some(&buffer), 0, 0);
            child.surface.commit();
            child.surface.set_buffer_scale(2);
            child.surface.commit();
        }
        NestedTooDeep => {
            let mut parent = child.surface.clone();
            for _ in 0..64 {
                let surface = client.compositor.create_surface(&client.handle, ());
                client
                    .subcompositor
                    .get_subsurface(&surface, &parent, &client.handle, ());
                parent = surface;
            }
        }
        // Each surface made a subsurface of its parent after its own child
        // was made one of it.
        NestedTooDeepFromBelow => {
            let mut below = client.compositor.create_surface(&client.handle, ());
            for _ in 0..64 {
                let surface = client.compositor.create_surface(&client.handle, ());
                client
                    .subcompositor
                    .get_subsurface(&below, &surface, &client.handle, ());
                below = surface;
            }
            client
                .subcompositor
                .get_subsurface(&below, &child.surface, &client.handle, ());
        }
    }
    tree.client.ended()
}

/// A buffer of a size uneven at its scale, on a surface with no role, then
/// on a subsurface whose viewport picks the part of it shown: the error
/// that ends the client for either, if any.
pub fn uneven_where_allowed(stream: UnixStream) -> Option<ProtocolError> {
    let mut tree = Tree::new(stream, "uneven");
    let client = &mut tree.client;
    let roleless = client.compositor.create_surface(&client.handle, ());
    roleless.set_buffer_scale(2);
    roleless.attach(Some(&client.buffer([0xFF, 0, 0], (11, 10))), 0, 0);
    roleless.commit();
    if let Some(error) = client.ended() {
        return Some(error);
    }
    let child = tree.sub(None, [0xFF, 0, 0], (10, 10));
    let client = &mut tree.client;
    let viewport = client
        .viewporter
        .get_viewport(&child.surface, &client.handle, ());
    viewport.set_source(0.0, 0.0, 5.0, 5.0);
    child.surface.set_buffer_scale(2);
    child
        .surface
        .attach(Some(&client.buffer([0xFF, 0, 0], (11, 10))), 0, 0);
    child.surface.commit();
    client.ended()
}

fn send_number(object: &impl Proxy, opcode: u16, number: i32) {
    let backend = object.backend().upgrade().expect("the connection");
    backend
        .send_request(
            Message {
                sender_id: object.id(),
                opcode,
                args: std::iter::once(Argument::Int(number)).collect(),
            },
            None,
            None,
        )
        .expect("the request sent");
}

/// A window drawn gray, 300 by 200, with subsurfaces on it.
pub struct Tree {
    client: Client,
    holed: bool,
    pub root: WlSurface,
    xdg: XdgSurface,
    _toplevel: XdgToplevel,
}

/// A subsurface and its surface.
pub struct Sub {
    pub surface: WlSurface,
    pub subsurface: WlSubsurface,
}

impl Tree {
    /// On a connection of its own, a window `app_id`, drawn.
    pub fn new(stream: UnixStream, app_id: &str) -> Self {
        Self::drawn(stream, app_id, false)
    }

    /// The same, its top left 60 by 60 left clear, for what is below it to
    /// show through.
    pub fn holed(stream: UnixStream, app_id: &str) -> Self {
        Self::drawn(stream, app_id, true)
    }

    fn drawn(stream: UnixStream, app_id: &str, holed: bool) -> Self {
        let mut client = Client::connect(stream);
        let root = client.compositor.create_surface(&client.handle, ());
        let xdg = client.wm_base.get_xdg_surface(&root, &client.handle, ());
        let toplevel = xdg.get_toplevel(&client.handle, ());
        toplevel.set_app_id(app_id.to_owned());
        root.commit();
        while !client.told.configured.contains_key(&xdg.id()) {
            client.roundtrip();
        }
        let mut tree = Self {
            client,
            holed,
            root,
            xdg,
            _toplevel: toplevel,
        };
        tree.redraw();
        tree
    }

    /// Acks the last configure and commits a new gray buffer on the window.
    pub fn redraw(&mut self) {
        let serial = self.client.told.configured[&self.xdg.id()];
        self.xdg.ack_configure(serial);
        let buffer = if self.holed {
            self.client.holed_buffer()
        } else {
            self.client.buffer(GREY, (300, 200))
        };
        self.root.attach(Some(&buffer), 0, 0);
        self.root.damage_buffer(0, 0, 300, 200);
        self.root.commit();
        self.client.roundtrip();
    }

    /// A subsurface on `parent`, or on the window, drawn in `color` at
    /// `size` and committed: synchronized, it shows from its parent's next
    /// commit on.
    pub fn sub(&mut self, parent: Option<&Sub>, color: [u8; 3], size: (i32, i32)) -> Sub {
        let client = &mut self.client;
        let surface = client.compositor.create_surface(&client.handle, ());
        let parent = parent.map_or(&self.root, |parent| &parent.surface);
        let subsurface = client
            .subcompositor
            .get_subsurface(&surface, parent, &client.handle, ());
        let sub = Sub {
            surface,
            subsurface,
        };
        self.draw(&sub, color, size);
        sub
    }

    /// A desynchronized subsurface on the window, drawn in `color` at
    /// `size` and committed: it shows from the window's next commit on.
    pub fn desynchronized_sub(&mut self, color: [u8; 3], size: (i32, i32)) -> Sub {
        let client = &mut self.client;
        let surface = client.compositor.create_surface(&client.handle, ());
        let subsurface =
            client
                .subcompositor
                .get_subsurface(&surface, &self.root, &client.handle, ());
        subsurface.set_desync();
        let sub = Sub {
            surface,
            subsurface,
        };
        self.draw(&sub, color, size);
        sub
    }

    /// Attaches a buffer of `color` and `size` to a subsurface, uncommitted.
    pub fn attach(&mut self, sub: &Sub, color: [u8; 3], size: (i32, i32)) -> WlBuffer {
        let buffer = self.client.buffer(color, size);
        sub.surface.attach(Some(&buffer), 0, 0);
        sub.surface.damage_buffer(0, 0, size.0, size.1);
        buffer
    }

    /// Attaches a buffer of `color` and `size` and commits it.
    pub fn draw(&mut self, sub: &Sub, color: [u8; 3], size: (i32, i32)) -> WlBuffer {
        let buffer = self.attach(sub, color, size);
        sub.surface.commit();
        self.client.roundtrip();
        buffer
    }

    /// Commits the window's surface, nothing else changed on it.
    pub fn commit(&mut self) {
        self.root.commit();
        self.client.roundtrip();
    }

    pub fn commit_sub(&mut self, sub: &Sub) {
        sub.surface.commit();
        self.client.roundtrip();
    }

    pub fn roundtrip(&mut self) {
        self.client.roundtrip();
    }

    /// How many outputs `surface` was told it is on.
    pub fn outputs_of(&self, surface: &WlSurface) -> i32 {
        self.client
            .told
            .on
            .get(&surface.id())
            .copied()
            .unwrap_or_default()
    }

    /// Whether the compositor gave `buffer` back.
    pub fn released(&self, buffer: &WlBuffer) -> bool {
        self.client.told.released.contains(&buffer.id())
    }

    /// The error that ended the client, if one did by now.
    pub fn ended(&mut self) -> Option<ProtocolError> {
        self.client.ended()
    }
}

struct Client {
    queue: EventQueue<Told>,
    handle: QueueHandle<Told>,
    compositor: WlCompositor,
    subcompositor: WlSubcompositor,
    shm: WlShm,
    wm_base: XdgWmBase,
    viewporter: WpViewporter,
    told: Told,
}

#[derive(Default)]
struct Told {
    configured: HashMap<ObjectId, u32>,
    released: Vec<ObjectId>,
    on: HashMap<ObjectId, i32>,
}

impl Client {
    fn connect(stream: UnixStream) -> Self {
        let connection = Connection::from_socket(stream).expect("a connection");
        let (globals, queue) = registry_queue_init::<Told>(&connection).expect("the globals");
        let handle = queue.handle();
        let mut client = Self {
            compositor: globals.bind(&handle, 6..=6, ()).expect("wl_compositor"),
            subcompositor: globals.bind(&handle, 1..=1, ()).expect("wl_subcompositor"),
            shm: globals.bind(&handle, 1..=1, ()).expect("wl_shm"),
            wm_base: globals.bind(&handle, 7..=7, ()).expect("xdg_wm_base"),
            viewporter: globals.bind(&handle, 1..=1, ()).expect("wp_viewporter"),
            queue,
            handle,
            told: Told::default(),
        };
        for global in globals.contents().clone_list() {
            if global.interface == "wl_output" {
                let _: WlOutput = globals.registry().bind(global.name, 4, &client.handle, ());
            }
        }
        client.roundtrip();
        client
    }

    fn buffer(&self, [red, green, blue]: [u8; 3], (width, height): (i32, i32)) -> WlBuffer {
        let length = width * height * 4;
        let mut file = tempfile::tempfile().expect("a file for the pool");
        file.write_all(
            &[blue, green, red, 0xFF].repeat(usize::try_from(width * height).expect("a size")),
        )
        .expect("room for the pool");
        let pool = self.shm.create_pool(file.as_fd(), length, &self.handle, ());
        let buffer = pool.create_buffer(
            0,
            width,
            height,
            width * 4,
            wl_shm::Format::Xrgb8888,
            &self.handle,
            (),
        );
        pool.destroy();
        buffer
    }

    fn holed_buffer(&self) -> WlBuffer {
        let (width, height) = (300, 200);
        let mut file = tempfile::tempfile().expect("a file for the pool");
        for y in 0..height {
            for x in 0..width {
                let pixel = if x < 60 && y < 60 {
                    [0; 4]
                } else {
                    [0x80, 0x80, 0x80, 0xFF]
                };
                file.write_all(&pixel).expect("room for the pool");
            }
        }
        let pool = self
            .shm
            .create_pool(file.as_fd(), width * height * 4, &self.handle, ());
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
        buffer
    }

    fn roundtrip(&mut self) {
        self.queue.roundtrip(&mut self.told).expect("a roundtrip");
    }

    fn ended(&mut self) -> Option<ProtocolError> {
        match self.queue.roundtrip(&mut self.told) {
            Err(DispatchError::Backend(WaylandError::Protocol(error))) => Some(error),
            Err(error) => panic!("the connection broke: {error}"),
            Ok(_) => None,
        }
    }
}

impl Dispatch<XdgSurface, ()> for Told {
    fn event(
        told: &mut Self,
        xdg: &XdgSurface,
        event: xdg_surface::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            told.configured.insert(xdg.id(), serial);
        }
    }
}

impl Dispatch<XdgWmBase, ()> for Told {
    fn event(
        _: &mut Self,
        wm_base: &XdgWmBase,
        event: xdg_wm_base::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm_base.pong(serial);
        }
    }
}

impl Dispatch<WlBuffer, ()> for Told {
    fn event(
        told: &mut Self,
        buffer: &WlBuffer,
        event: wl_buffer::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = event {
            told.released.push(buffer.id());
        }
    }
}

impl Dispatch<WlSurface, ()> for Told {
    fn event(
        told: &mut Self,
        surface: &WlSurface,
        event: wl_surface::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let change = match event {
            wl_surface::Event::Enter { .. } => 1,
            wl_surface::Event::Leave { .. } => -1,
            _ => return,
        };
        *told.on.entry(surface.id()).or_default() += change;
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Told {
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
        impl Dispatch<$interface, ()> for Told {
            fn event(_: &mut Self, _: &$interface, _: <$interface as Proxy>::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}

ignore_events!(
    WlCompositor,
    WlSubcompositor,
    WlSubsurface,
    WlOutput,
    WlShm,
    WlShmPool,
    XdgToplevel,
    WpViewporter,
    WpViewport,
);
