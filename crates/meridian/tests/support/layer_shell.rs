//! A client of wlr-layer-shell on a connection of its own: layer surfaces
//! asked for wrongly, and placed as asked, drawn in buffers of any size.

use std::{
    collections::HashMap,
    ffi::CString,
    io::Write,
    os::{
        fd::{AsFd, OwnedFd},
        unix::net::UnixStream,
    },
    sync::Arc,
};

use wayland_client::{
    Connection, Dispatch, DispatchError, EventQueue, Proxy, QueueHandle,
    backend::{
        Backend, ObjectData, ObjectId, WaylandError,
        protocol::{Argument, Message, ProtocolError},
    },
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_buffer::WlBuffer,
        wl_compositor::WlCompositor,
        wl_registry,
        wl_shm::{self, WlShm},
        wl_shm_pool::WlShmPool,
        wl_surface::WlSurface,
    },
};
use wayland_protocols::xdg::shell::client::{
    xdg_popup::{self, XdgPopup},
    xdg_positioner::XdgPositioner,
    xdg_surface::{self, XdgSurface},
    xdg_wm_base::XdgWmBase,
};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::{self, ZwlrLayerShellV1},
    zwlr_layer_surface_v1::{self, Anchor, KeyboardInteractivity, ZwlrLayerSurfaceV1},
};

pub use zwlr_layer_shell_v1::Layer;

/// What is done wrong with a layer surface.
#[derive(Debug, Clone, Copy)]
pub enum Misuse {
    /// Made on a layer no one knows.
    UnknownLayer,
    /// Made twice of one surface.
    SecondObject,
    /// Made of a surface showing a buffer.
    Constructed,
    /// Left to be given a width without anchors to both sides.
    ZeroWidth,
    /// Left to be given a height without anchors to top and bottom.
    ZeroHeight,
    /// Anchored to an edge no one knows.
    UnknownAnchor,
    /// Asking for keys on demand, of version 3, which has no such thing.
    OnDemandTooEarly,
    /// Asking for keys some way no one knows.
    UnknownInteractivity,
    /// Keeping a zone along an edge it is not anchored to.
    EdgeNotAnchored,
    /// Keeping a zone along two edges.
    TwoEdges,
    /// Put on a layer no one knows after it was made.
    UnknownLayerSet,
    /// Drawn before its first configure is acked.
    BufferBeforeAck,
    /// Acking a configure never sent.
    UnsentConfigure,
    /// Taking a popup as its own that it took already.
    PopupAdoptedTwice,
}

const NO_LAYER: u32 = 9;

/// On a connection of its own, does `misuse`: the error that ends the
/// client for it, if any.
pub fn misuse(stream: UnixStream, misuse: Misuse) -> Option<ProtocolError> {
    let version = if let Misuse::OnDemandTooEarly = misuse {
        3
    } else {
        5
    };
    let mut client = Client::connect(stream, version);
    let surface = client.compositor.create_surface(&client.handle, ());
    match misuse {
        Misuse::UnknownLayer => {
            make_on_raw_layer(&client.shell, &surface, NO_LAYER);
            return client.ended();
        }
        Misuse::Constructed => {
            let buffer = client.buffer((8, 8));
            surface.attach(Some(&buffer), 0, 0);
            surface.commit();
        }
        _ => {}
    }
    let object = client.make(&surface, Layer::Top);
    object.set_size(100, 20);
    object.set_anchor(Anchor::Top);
    match misuse {
        Misuse::SecondObject => {
            client.make(&surface, Layer::Top);
        }
        Misuse::ZeroWidth => object.set_size(0, 20),
        Misuse::ZeroHeight => {
            object.set_anchor(Anchor::Top | Anchor::Left | Anchor::Right);
            object.set_size(100, 0);
        }
        Misuse::UnknownAnchor => object.set_anchor(Anchor::from_bits_retain(16)),
        Misuse::OnDemandTooEarly => {
            object.set_keyboard_interactivity(KeyboardInteractivity::OnDemand);
        }
        Misuse::UnknownInteractivity => send_number(
            &object,
            zwlr_layer_surface_v1::REQ_SET_KEYBOARD_INTERACTIVITY_OPCODE,
            7,
        ),
        Misuse::EdgeNotAnchored => {
            object.set_exclusive_zone(10);
            object.set_exclusive_edge(Anchor::Left);
        }
        // Anchored to both, so that only naming two is wrong.
        Misuse::TwoEdges => {
            object.set_anchor(Anchor::Top | Anchor::Left);
            object.set_exclusive_edge(Anchor::Top | Anchor::Left);
        }
        Misuse::UnknownLayerSet => send_number(
            &object,
            zwlr_layer_surface_v1::REQ_SET_LAYER_OPCODE,
            NO_LAYER,
        ),
        _ => {}
    }
    surface.commit();
    if let Some(error) = client.ended() {
        return Some(error);
    }
    let (serial, _) = client.told.configured.expect("a configure");
    match misuse {
        Misuse::BufferBeforeAck => {
            let buffer = client.buffer((100, 20));
            surface.attach(Some(&buffer), 0, 0);
            surface.commit();
        }
        Misuse::UnsentConfigure => object.ack_configure(serial + 1000),
        Misuse::PopupAdoptedTwice => {
            let popup_surface = client.compositor.create_surface(&client.handle, ());
            let xdg = client
                .wm_base
                .get_xdg_surface(&popup_surface, &client.handle, ());
            let positioner = client.wm_base.create_positioner(&client.handle, ());
            positioner.set_size(10, 10);
            positioner.set_anchor_rect(0, 0, 10, 10);
            let popup = xdg.get_popup(None, &positioner, &client.handle, ());
            object.get_popup(&popup);
            object.get_popup(&popup);
        }
        _ => {}
    }
    client.ended()
}

fn make_on_raw_layer(shell: &ZwlrLayerShellV1, surface: &WlSurface, layer: u32) {
    let backend = shell.backend().upgrade().expect("the connection");
    let namespace = CString::new("misused").expect("a namespace");
    backend
        .send_request(
            Message {
                sender_id: shell.id(),
                opcode: zwlr_layer_shell_v1::REQ_GET_LAYER_SURFACE_OPCODE,
                args: [
                    Argument::NewId(ObjectId::null()),
                    Argument::Object(surface.id()),
                    Argument::Object(ObjectId::null()),
                    Argument::Uint(layer),
                    Argument::Str(Some(Box::new(namespace))),
                ]
                .into_iter()
                .collect(),
            },
            Some(Arc::new(Unheard)),
            Some((ZwlrLayerSurfaceV1::interface(), shell.version())),
        )
        .expect("the request sent");
}

fn send_number(object: &ZwlrLayerSurfaceV1, opcode: u16, value: u32) {
    let backend = object.backend().upgrade().expect("the connection");
    backend
        .send_request(
            Message {
                sender_id: object.id(),
                opcode,
                args: [Argument::Uint(value)].into_iter().collect(),
            },
            None,
            None,
        )
        .expect("the request sent");
}

struct Unheard;

impl ObjectData for Unheard {
    fn event(
        self: Arc<Self>,
        _: &Backend,
        _: Message<ObjectId, OwnedFd>,
    ) -> Option<Arc<dyn ObjectData>> {
        None
    }

    fn destroyed(&self, _: ObjectId) {}
}

/// How a layer surface asks to be placed.
#[derive(Debug, Clone, Copy)]
pub struct Asked {
    pub size: (u32, u32),
    pub anchor: Anchor,
    pub zone: i32,
    pub edge: Option<Anchor>,
    /// Top, right, bottom and left.
    pub margin: [i32; 4],
}

impl Default for Asked {
    fn default() -> Self {
        Self {
            size: (0, 0),
            anchor: Anchor::empty(),
            zone: 0,
            edge: None,
            margin: [0; 4],
        }
    }
}

/// A popup opened from a layer surface or from another popup on it.
pub struct LayerPopup {
    xdg: XdgSurface,
    popup: XdgPopup,
}

/// A layer surface placed as asked, drawn at a size of its own.
pub struct Placed {
    client: Client,
    surface: WlSurface,
    object: ZwlrLayerSurfaceV1,
}

impl Placed {
    /// On a connection of its own, a layer surface `namespace` on `layer`
    /// as `asked`, configured, not drawn yet.
    pub fn new(stream: UnixStream, namespace: &str, layer: Layer, asked: Asked) -> Self {
        let client = Client::connect(stream, 5);
        let surface = client.compositor.create_surface(&client.handle, ());
        let object = client.shell.get_layer_surface(
            &surface,
            None,
            layer,
            namespace.to_owned(),
            &client.handle,
            (),
        );
        let mut placed = Self {
            client,
            surface,
            object,
        };
        placed.ask(asked);
        placed.surface.commit();
        placed.configured();
        placed
    }

    fn ask(&self, asked: Asked) {
        let [top, right, bottom, left] = asked.margin;
        self.object.set_size(asked.size.0, asked.size.1);
        self.object.set_anchor(asked.anchor);
        self.object.set_exclusive_zone(asked.zone);
        if let Some(edge) = asked.edge {
            self.object.set_exclusive_edge(edge);
        }
        self.object.set_margin(top, right, bottom, left);
    }

    /// The size it was last told, once it is told one.
    pub fn configured(&mut self) -> (u32, u32) {
        while self.client.told.configured.is_none() {
            self.client.roundtrip();
        }
        self.client.told.configured.expect("a configure").1
    }

    /// Acks what it was told last and draws a buffer of `size`.
    pub fn draw(&mut self, size: (i32, i32)) {
        let (serial, _) = self.client.told.configured.expect("a configure");
        self.object.ack_configure(serial);
        let buffer = self.client.buffer(size);
        self.surface.attach(Some(&buffer), 0, 0);
        self.surface.commit();
        self.client.roundtrip();
    }

    /// Takes its buffer away, then asks as `asked` and, if given, for
    /// `layer`: configured again, not drawn.
    pub fn remap(&mut self, asked: Asked, layer: Option<Layer>) {
        self.surface.attach(None, 0, 0);
        self.surface.commit();
        self.client.told.configured = None;
        self.ask(asked);
        if let Some(layer) = layer {
            self.object.set_layer(layer);
        }
        self.surface.commit();
        self.configured();
    }

    /// Moves it to `layer`.
    pub fn set_layer(&mut self, layer: Layer) {
        self.object.set_layer(layer);
        self.surface.commit();
        self.client.roundtrip();
    }

    pub fn popup(&mut self, size: (i32, i32)) -> LayerPopup {
        self.open_popup(None, size)
    }

    pub fn child_popup(&mut self, parent: &LayerPopup, size: (i32, i32)) -> LayerPopup {
        self.open_popup(Some(&parent.xdg), size)
    }

    fn open_popup(&mut self, parent: Option<&XdgSurface>, size: (i32, i32)) -> LayerPopup {
        let surface = self
            .client
            .compositor
            .create_surface(&self.client.handle, ());
        let xdg = self
            .client
            .wm_base
            .get_xdg_surface(&surface, &self.client.handle, ());
        let positioner = self
            .client
            .wm_base
            .create_positioner(&self.client.handle, ());
        positioner.set_size(size.0, size.1);
        positioner.set_anchor_rect(0, 0, 10, 10);
        let popup = xdg.get_popup(parent, &positioner, &self.client.handle, ());
        positioner.destroy();
        if parent.is_none() {
            self.object.get_popup(&popup);
        }
        surface.commit();
        while !self.client.told.xdg_configured.contains_key(&xdg.id()) {
            self.client.roundtrip();
        }
        let serial = self
            .client
            .told
            .xdg_configured
            .remove(&xdg.id())
            .expect("a popup configure");
        xdg.ack_configure(serial);
        let buffer = self.client.buffer(size);
        surface.attach(Some(&buffer), 0, 0);
        surface.commit();
        self.client.roundtrip();
        LayerPopup { xdg, popup }
    }

    pub fn unmap(&mut self) {
        self.surface.attach(None, 0, 0);
        self.surface.commit();
        self.client.roundtrip();
    }

    pub fn destroy_layer(&mut self) {
        self.object.destroy();
        self.client.roundtrip();
    }

    pub fn roundtrip(&mut self) {
        self.client.roundtrip();
    }

    pub fn popup_done(&self, popup: &LayerPopup) -> bool {
        self.client.told.popups_done.contains(&popup.popup.id())
    }
}

struct Client {
    queue: EventQueue<Told>,
    handle: QueueHandle<Told>,
    compositor: WlCompositor,
    shm: WlShm,
    shell: ZwlrLayerShellV1,
    wm_base: XdgWmBase,
    told: Told,
}

#[derive(Default)]
struct Told {
    configured: Option<(u32, (u32, u32))>,
    xdg_configured: HashMap<ObjectId, u32>,
    popups_done: Vec<ObjectId>,
}

impl Client {
    fn connect(stream: UnixStream, version: u32) -> Self {
        let connection = Connection::from_socket(stream).expect("a connection");
        let (globals, queue) = registry_queue_init::<Told>(&connection).expect("the globals");
        let handle = queue.handle();
        Self {
            compositor: globals.bind(&handle, 1..=6, ()).expect("wl_compositor"),
            shm: globals.bind(&handle, 1..=1, ()).expect("wl_shm"),
            shell: globals
                .bind(&handle, version..=version, ())
                .expect("zwlr_layer_shell_v1"),
            wm_base: globals.bind(&handle, 1..=7, ()).expect("xdg_wm_base"),
            queue,
            handle,
            told: Told::default(),
        }
    }

    fn make(&self, surface: &WlSurface, layer: Layer) -> ZwlrLayerSurfaceV1 {
        self.shell
            .get_layer_surface(surface, None, layer, "misused".to_owned(), &self.handle, ())
    }

    fn buffer(&self, (width, height): (i32, i32)) -> WlBuffer {
        let length = width * height * 4;
        let mut file = tempfile::tempfile().expect("a file for the pool");
        file.write_all(&[0x80; 4].repeat(usize::try_from(width * height).expect("a size")))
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

impl Dispatch<ZwlrLayerSurfaceV1, ()> for Told {
    fn event(
        told: &mut Self,
        _: &ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwlr_layer_surface_v1::Event::Configure {
            serial,
            width,
            height,
        } = event
        {
            told.configured = Some((serial, (width, height)));
        }
    }
}

impl Dispatch<XdgSurface, ()> for Told {
    fn event(
        told: &mut Self,
        surface: &XdgSurface,
        event: xdg_surface::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            told.xdg_configured.insert(surface.id(), serial);
        }
    }
}

impl Dispatch<XdgPopup, ()> for Told {
    fn event(
        told: &mut Self,
        popup: &XdgPopup,
        event: xdg_popup::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if matches!(event, xdg_popup::Event::PopupDone) {
            told.popups_done.push(popup.id());
        }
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
    WlSurface,
    WlShm,
    WlShmPool,
    WlBuffer,
    ZwlrLayerShellV1,
    XdgWmBase,
    XdgPositioner
);
