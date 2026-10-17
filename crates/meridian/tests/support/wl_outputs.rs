//! A client watching the displays through `wl_output` and xdg-output, as
//! toolkits and Xwayland do.

use std::{collections::HashMap, os::unix::net::UnixStream};

use wayland_client::{
    Connection, Dispatch, DispatchError, EventQueue, Proxy, QueueHandle, WEnum,
    backend::{ObjectId, WaylandError, protocol::ProtocolError},
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_compositor::WlCompositor,
        wl_output::{self, Transform, WlOutput},
        wl_registry,
        wl_surface::WlSurface,
    },
};
use wayland_protocols::xdg::xdg_output::zv1::client::{
    zxdg_output_manager_v1::ZxdgOutputManagerV1,
    zxdg_output_v1::{self, ZxdgOutputV1},
};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::{Layer, ZwlrLayerShellV1},
    zwlr_layer_surface_v1::{self, Anchor, ZwlrLayerSurfaceV1},
};

/// What a client was told of one display.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Heard {
    pub name: Option<String>,
    pub description: Option<String>,
    pub position: Option<(i32, i32)>,
    pub transform: Option<Transform>,
    /// Each mode told: whether current, whether preferred, width, height
    /// and refresh.
    pub modes: Vec<(bool, bool, i32, i32, i32)>,
    pub scale: Option<i32>,
    pub done: usize,
    /// From its `xdg_output` object, once made.
    pub logical_position: Option<(i32, i32)>,
    pub logical_size: Option<(i32, i32)>,
    pub xdg_name: Option<String>,
}

pub struct Watcher {
    queue: EventQueue<Told>,
    handle: QueueHandle<Told>,
    registry: wl_registry::WlRegistry,
    listed: Vec<u32>,
    xdg: ZxdgOutputManagerV1,
    compositor: WlCompositor,
    layers: ZwlrLayerShellV1,
    told: Told,
}

#[derive(Default)]
struct Told {
    closed: Vec<ObjectId>,
    outputs: Vec<WlOutput>,
    heard: HashMap<ObjectId, Heard>,
    xdg_of: HashMap<ObjectId, ObjectId>,
}

impl Watcher {
    /// On a connection of its own, binds every display there is.
    pub fn new(stream: UnixStream) -> Self {
        let connection = Connection::from_socket(stream).expect("a connection");
        let (globals, mut queue) = registry_queue_init::<Told>(&connection).expect("the globals");
        let handle = queue.handle();
        let xdg = globals
            .bind(&handle, 3..=3, ())
            .expect("zxdg_output_manager_v1");
        let compositor = globals.bind(&handle, 1..=6, ()).expect("wl_compositor");
        let layers = globals
            .bind(&handle, 1..=5, ())
            .expect("zwlr_layer_shell_v1");
        let mut told = Told::default();
        let listed: Vec<u32> = globals
            .contents()
            .clone_list()
            .into_iter()
            .filter(|global| global.interface == "wl_output")
            .map(|global| global.name)
            .collect();
        for &name in &listed {
            let output: WlOutput = globals.registry().bind(name, 4, &handle, ());
            told.outputs.push(output);
        }
        queue.roundtrip(&mut told).expect("the displays told");
        Self {
            queue,
            handle,
            registry: globals.registry().clone(),
            listed,
            xdg,
            compositor,
            layers,
            told,
        }
    }

    /// Asks for a panel on display `name`: whether it was told it is
    /// closed.
    pub fn panel_closed_on(&mut self, name: &str) -> bool {
        let output = self.output(name);
        let surface = self.compositor.create_surface(&self.handle, ());
        let panel = self.layers.get_layer_surface(
            &surface,
            Some(&output),
            Layer::Top,
            "panel".to_owned(),
            &self.handle,
            (),
        );
        panel.set_size(0, 30);
        panel.set_anchor(Anchor::Top | Anchor::Left | Anchor::Right);
        surface.commit();
        self.queue.roundtrip(&mut self.told).expect("a roundtrip");
        self.told.closed.contains(&panel.id())
    }

    /// Binds again each display listed as it connected, as a client slow
    /// to bind does: the names the new objects were told.
    pub fn bind_listed(&mut self) -> Vec<String> {
        let bound: Vec<WlOutput> = self
            .listed
            .iter()
            .map(|&name| self.registry.bind(name, 4, &self.handle, ()))
            .collect();
        self.queue.roundtrip(&mut self.told).expect("a roundtrip");
        bound
            .iter()
            .filter_map(|output| self.told.heard.get(&output.id())?.name.clone())
            .collect()
    }

    fn output(&self, name: &str) -> WlOutput {
        self.told
            .outputs
            .iter()
            .find(|output| {
                self.told
                    .heard
                    .get(&output.id())
                    .and_then(|heard| heard.name.as_deref())
                    == Some(name)
            })
            .unwrap_or_else(|| panic!("no wl_output named {name}"))
            .clone()
    }

    /// What it was told of display `name` by now.
    pub fn heard(&mut self, name: &str) -> Heard {
        self.queue.roundtrip(&mut self.told).expect("a roundtrip");
        self.told.heard[&self.output(name).id()].clone()
    }

    /// Makes an `xdg_output` object of display `name`'s `wl_output`: the
    /// error that ends the client for it, if any.
    pub fn watch_logical(&mut self, name: &str) -> Option<ProtocolError> {
        let output = self.output(name);
        let xdg = self.xdg.get_xdg_output(&output, &self.handle, ());
        self.told.xdg_of.insert(xdg.id(), output.id());
        self.ended()
    }

    pub fn ended(&mut self) -> Option<ProtocolError> {
        match self.queue.roundtrip(&mut self.told) {
            Err(DispatchError::Backend(WaylandError::Protocol(error))) => Some(error),
            Err(error) => panic!("the connection broke: {error}"),
            Ok(_) => None,
        }
    }
}

impl Dispatch<WlOutput, ()> for Told {
    fn event(
        told: &mut Self,
        output: &WlOutput,
        event: wl_output::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let heard = told.heard.entry(output.id()).or_default();
        match event {
            wl_output::Event::Geometry {
                x, y, transform, ..
            } => {
                heard.position = Some((x, y));
                heard.transform = match transform {
                    WEnum::Value(transform) => Some(transform),
                    WEnum::Unknown(_) => None,
                };
            }
            wl_output::Event::Mode {
                flags: WEnum::Value(flags),
                width,
                height,
                refresh,
            } => heard.modes.push((
                flags.contains(wl_output::Mode::Current),
                flags.contains(wl_output::Mode::Preferred),
                width,
                height,
                refresh,
            )),
            wl_output::Event::Scale { factor } => heard.scale = Some(factor),
            wl_output::Event::Name { name } => heard.name = Some(name),
            wl_output::Event::Description { description } => {
                heard.description = Some(description);
            }
            wl_output::Event::Done => heard.done += 1,
            _ => {}
        }
    }
}

impl Dispatch<ZxdgOutputV1, ()> for Told {
    fn event(
        told: &mut Self,
        xdg: &ZxdgOutputV1,
        event: zxdg_output_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(output) = told.xdg_of.get(&xdg.id()) else {
            return;
        };
        let heard = told.heard.entry(output.clone()).or_default();
        match event {
            zxdg_output_v1::Event::LogicalPosition { x, y } => {
                heard.logical_position = Some((x, y));
            }
            zxdg_output_v1::Event::LogicalSize { width, height } => {
                heard.logical_size = Some((width, height));
            }
            zxdg_output_v1::Event::Name { name } => heard.xdg_name = Some(name),
            _ => {}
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

impl Dispatch<ZwlrLayerSurfaceV1, ()> for Told {
    fn event(
        told: &mut Self,
        panel: &ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwlr_layer_surface_v1::Event::Closed = event {
            told.closed.push(panel.id());
        }
    }
}

macro_rules! ignore_events {
    ($($interface:ty),* $(,)?) => {$(
        impl Dispatch<$interface, ()> for Told {
            fn event(_: &mut Self, _: &$interface, _: <$interface as Proxy>::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}

ignore_events!(WlCompositor, WlSurface, ZwlrLayerShellV1);

impl Dispatch<ZxdgOutputManagerV1, ()> for Told {
    fn event(
        _: &mut Self,
        _: &ZxdgOutputManagerV1,
        _: <ZxdgOutputManagerV1 as Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
