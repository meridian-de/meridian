//! A client drawing a layer surface through `meridian_canvas_v1`, driven
//! from the test's own thread: edits sent, committed and answered one
//! round trip at a time.

use std::{
    io::Write,
    os::{fd::AsFd, unix::fs::FileExt},
};

use meridian_canvas::Edit;
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
    globals::{GlobalList, GlobalListContents, registry_queue_init},
    protocol::{
        wl_buffer::WlBuffer,
        wl_compositor::WlCompositor,
        wl_output::WlOutput,
        wl_registry,
        wl_seat::WlSeat,
        wl_shm,
        wl_shm::WlShm,
        wl_shm_pool::WlShmPool,
        wl_surface::WlSurface,
        wl_touch::{self, WlTouch},
    },
};
use wayland_protocols::wp::alpha_modifier::v1::client::{
    wp_alpha_modifier_surface_v1::WpAlphaModifierSurfaceV1, wp_alpha_modifier_v1::WpAlphaModifierV1,
};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::{self, ZwlrLayerShellV1},
    zwlr_layer_surface_v1::{self, Anchor, ZwlrLayerSurfaceV1},
};

pub use meridian_protocols::canvas::client as protocol;

use protocol::{
    meridian_canvas_copy_v1::{self, MeridianCanvasCopyV1},
    meridian_canvas_font_v1::{self, MeridianCanvasFontV1},
    meridian_canvas_image_v1::{self, MeridianCanvasImageV1},
    meridian_canvas_manager_v1::MeridianCanvasManagerV1,
    meridian_canvas_v1::{self, MeridianCanvasV1},
};

pub use protocol::meridian_canvas_v1::Pulled;

/// The most bytes of edits one request carries, inside Wayland's 4 KiB a
/// message.
const CHUNK: usize = 3000;

/// What the compositor told the client.
#[derive(Debug, Default)]
pub struct Told {
    configured: Option<u32>,
    pub started: u32,
    pub settled: Vec<u32>,
    /// Why each font or image that failed did.
    pub failed: Vec<String>,
    /// The sizes of the images of outputs made.
    pub ready: Vec<(u32, u32)>,
    copied: Option<Result<(), String>>,
    /// The serial of the last finger down on the surface.
    pub touched: Option<u32>,
    /// Its touches were canceled.
    pub cancelled: bool,
    /// How light what is behind its gauge is, each time it was told.
    pub behind: Vec<u32>,
    /// The color of the window at its tint each time it was told, none
    /// when it was told no window is there.
    pub tinted: Vec<Option<[u32; 3]>>,
}

pub struct Painted {
    connection: Connection,
    globals: GlobalList,
    queue: EventQueue<Told>,
    told: Told,
    pub surface: WlSurface,
    canvas: MeridianCanvasV1,
    manager: MeridianCanvasManagerV1,
    shm: WlShm,
    role: Role,
    output: WlOutput,
    seat: Option<WlSeat>,
}

enum Role {
    Layer(ZwlrLayerSurfaceV1),
    Window(xdg_surface::XdgSurface, xdg_toplevel::XdgToplevel),
}

impl Painted {
    /// A layer surface on top of everything, `size` large, at the output's
    /// top left, configured and ready to be drawn.
    pub fn at_top_left(stream: std::os::unix::net::UnixStream, size: (u32, u32)) -> Self {
        Self::on(stream, size, zwlr_layer_shell_v1::Layer::Overlay)
    }

    /// The same on `layer`.
    pub fn on(
        stream: std::os::unix::net::UnixStream,
        size: (u32, u32),
        layer: zwlr_layer_shell_v1::Layer,
    ) -> Self {
        Self::shown(stream, |globals, handle, surface| {
            let shell: ZwlrLayerShellV1 = globals.bind(handle, 1..=4, ()).expect("layer shell");
            let layer =
                shell.get_layer_surface(surface, None, layer, "canvas".to_owned(), handle, ());
            layer.set_size(size.0, size.1);
            layer.set_anchor(Anchor::Top | Anchor::Left);
            Role::Layer(layer)
        })
    }

    /// A layer surface over all of the output named `namespace`, holding
    /// the keyboard as the shell's cards and Control Center do, hearing
    /// fingers on it.
    pub fn over_all(
        stream: std::os::unix::net::UnixStream,
        namespace: &str,
        layer: zwlr_layer_shell_v1::Layer,
    ) -> Self {
        let mut painted = Self::shown(stream, |globals, handle, surface| {
            let shell: ZwlrLayerShellV1 = globals.bind(handle, 1..=4, ()).expect("layer shell");
            let layer =
                shell.get_layer_surface(surface, None, layer, namespace.to_owned(), handle, ());
            layer.set_anchor(Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right);
            layer.set_keyboard_interactivity(
                zwlr_layer_surface_v1::KeyboardInteractivity::Exclusive,
            );
            Role::Layer(layer)
        });
        let handle = painted.queue.handle();
        let seat: WlSeat = painted.globals.bind(&handle, 5..=9, ()).expect("a seat");
        seat.get_touch(&handle, ());
        painted.seat = Some(seat);
        painted.roundtrip();
        painted
    }

    /// Has the compositor take its layer shut with the finger last down
    /// on it.
    pub fn pull_shut(&mut self) {
        let serial = self.told.touched.expect("a finger down");
        let seat = self.seat.as_ref().expect("a seat");
        self.canvas.pull_shut(seat, serial);
        self.roundtrip();
    }

    /// Has the compositor take the shell's layer `pulled` open with the
    /// finger last down on it.
    pub fn pull_open(&mut self, pulled: Pulled) {
        let serial = self.told.touched.expect("a finger down");
        let seat = self.seat.as_ref().expect("a seat");
        self.canvas.pull_open(seat, serial, pulled);
        self.roundtrip();
    }

    /// Has what is behind `rect` of it measured from the next commit on.
    pub fn gauge(&mut self, rect: (f64, f64, f64, f64)) {
        self.canvas.gauge(rect.0, rect.1, rect.2, rect.3);
        self.surface.commit();
        self.roundtrip();
    }

    /// Has the color of the window shown at `rect` of it told from the
    /// next commit on.
    pub fn tint(&mut self, rect: (f64, f64, f64, f64)) {
        self.canvas.tint(rect.0, rect.1, rect.2, rect.3);
        self.surface.commit();
        self.roundtrip();
    }

    /// Tells the compositor what its layer shows open ends `extent`
    /// logical pixels in from the edge it is pulled in from.
    pub fn pull_extent(&mut self, extent: u32) {
        self.canvas.pull_extent(extent);
        self.surface.commit();
        self.roundtrip();
    }

    /// Tells the compositor the finger last down on it was let go on
    /// `icon`, and asks for an activation token with that press: the
    /// token.
    pub fn launch_from(&mut self, icon: (f64, f64, f64, f64)) -> String {
        self.launch_app_from(icon, None)
    }

    /// The same, the token for starting the app `app_id` when one is given.
    pub fn launch_app_from(&mut self, icon: (f64, f64, f64, f64), app_id: Option<&str>) -> String {
        let serial = self.told.touched.expect("a finger down");
        self.canvas
            .launch_from(serial, icon.0, icon.1, icon.2, icon.3);
        self.roundtrip();
        super::handoff::app_token(&self.surface, Some(serial), app_id)
    }

    /// A window of `app_id`, its canvas as round at its corners as
    /// `radius` says, as the toolkit's windows are.
    pub fn window(stream: std::os::unix::net::UnixStream, app_id: &str, radius: u32) -> Self {
        let painted = Self::shown(stream, |globals, handle, surface| {
            let wm_base: xdg_wm_base::XdgWmBase =
                globals.bind(handle, 1..=6, ()).expect("xdg_wm_base");
            let xdg = wm_base.get_xdg_surface(surface, handle, ());
            let toplevel = xdg.get_toplevel(handle, ());
            toplevel.set_app_id(app_id.to_owned());
            Role::Window(xdg, toplevel)
        });
        painted.canvas.round(radius);
        painted
    }

    fn shown(
        stream: std::os::unix::net::UnixStream,
        role: impl FnOnce(&GlobalList, &QueueHandle<Told>, &WlSurface) -> Role,
    ) -> Self {
        let connection = Connection::from_socket(stream).expect("a connection");
        let (globals, queue) = registry_queue_init::<Told>(&connection).expect("the registry");
        let handle = queue.handle();
        let compositor: WlCompositor = globals.bind(&handle, 4..=6, ()).expect("wl_compositor");
        let manager: MeridianCanvasManagerV1 = globals
            .bind(&handle, 1..=9, ())
            .expect("meridian_canvas_manager_v1");
        let shm: WlShm = globals.bind(&handle, 1..=1, ()).expect("wl_shm");
        let output: WlOutput = globals.bind(&handle, 1..=4, ()).expect("an output");
        let surface = compositor.create_surface(&handle, ());
        let role = role(&globals, &handle, &surface);
        let canvas = manager.get_canvas(&surface, &handle, ());
        surface.commit();
        let mut painted = Self {
            connection,
            globals,
            queue,
            told: Told::default(),
            surface,
            canvas,
            manager,
            shm,
            role,
            output,
            seat: None,
        };
        while painted.told.configured.is_none() {
            painted.roundtrip();
        }
        let serial = painted.told.configured.expect("configured");
        match &painted.role {
            Role::Layer(layer) => layer.ack_configure(serial),
            Role::Window(xdg, _) => xdg.ack_configure(serial),
        }
        painted
    }

    pub fn create_image_slot(&self, handle: u32) -> MeridianCanvasImageV1 {
        self.manager
            .create_image_slot(handle, &self.queue.handle(), ())
    }

    pub fn present_slot(&mut self, slot: u32, source: u32, damage: Option<(i32, i32, i32, i32)>) {
        if let Some((x, y, width, height)) = damage {
            self.canvas.damage_image(slot, x, y, width, height);
        }
        self.canvas
            .present_image(slot, source, None, 0, 0, None, 0, 0);
        self.surface.commit();
        self.roundtrip();
    }

    /// Sends `edits` and commits them.
    pub fn edit(&mut self, edits: &[Edit]) {
        let mut bytes = Vec::new();
        for edit in edits {
            edit.write(&mut bytes);
        }
        self.raw(&bytes);
    }

    /// Sends bytes as they are, split as a client may split them, and
    /// commits them.
    pub fn raw(&mut self, bytes: &[u8]) {
        for chunk in bytes.chunks(CHUNK) {
            self.canvas.edit(chunk.to_vec());
        }
        self.surface.commit();
        self.roundtrip();
    }

    /// An image of `pixels`, argb8888 rows `width` wide, made under
    /// `handle`.
    pub fn image(&mut self, handle: u32, pixels: &[u32], width: u32) -> MeridianCanvasImageV1 {
        let height = u32::try_from(pixels.len()).expect("few pixels") / width;
        let mut file = tempfile::tempfile().expect("a file for the pixels");
        for pixel in pixels {
            file.write_all(&pixel.to_le_bytes())
                .expect("pixels written");
        }
        let size = i32::try_from(pixels.len() * 4).expect("a small image");
        let handle_q = self.queue.handle();
        let pool: WlShmPool = self.shm.create_pool(file.as_fd(), size, &handle_q, ());
        let (w, h) = (width.cast_signed(), height.cast_signed());
        let buffer: WlBuffer =
            pool.create_buffer(0, w, h, w * 4, wl_shm::Format::Argb8888, &handle_q, ());
        pool.destroy();
        let image = self.manager.create_image(handle, &buffer, &handle_q, ());
        self.roundtrip();
        image
    }

    /// An image of what the first output shows, with the pointer when
    /// `cursor`, made under `handle`, once it is: its size.
    pub fn picture_output(
        &mut self,
        handle: u32,
        cursor: bool,
    ) -> (MeridianCanvasImageV1, (u32, u32)) {
        let image = self.manager.capture_output(
            handle,
            &self.output,
            u32::from(cursor),
            &self.queue.handle(),
            (),
        );
        let before = self.told.ready.len();
        while self.told.ready.len() == before && self.told.failed.is_empty() {
            self.queue
                .blocking_dispatch(&mut self.told)
                .expect("the compositor answers");
        }
        let size = *self.told.ready.last().expect("the image made");
        (image, size)
    }

    /// The canvas drawn at `scale`, in 120ths, into a buffer `size` large
    /// whose top left is at `at` of it: its argb8888 pixels, or why there
    /// are none.
    pub fn copy(
        &mut self,
        at: (i32, i32),
        scale: u32,
        size: (u32, u32),
    ) -> Result<Vec<u32>, String> {
        let (width, height) = size;
        let bytes = width * height * 4;
        let file = tempfile::tempfile().expect("a file for the copy");
        file.set_len(u64::from(bytes)).expect("room for the copy");
        let handle = self.queue.handle();
        let pool: WlShmPool = self
            .shm
            .create_pool(file.as_fd(), bytes.cast_signed(), &handle, ());
        let (w, h) = (width.cast_signed(), height.cast_signed());
        let buffer: WlBuffer =
            pool.create_buffer(0, w, h, w * 4, wl_shm::Format::Argb8888, &handle, ());
        pool.destroy();
        let copy = self.canvas.copy(&buffer, at.0, at.1, scale, &handle, ());
        self.told.copied = None;
        while self.told.copied.is_none() {
            self.queue
                .blocking_dispatch(&mut self.told)
                .expect("the compositor answers");
        }
        copy.destroy();
        buffer.destroy();
        self.told.copied.take().expect("told")?;
        let mut read = vec![0; bytes as usize];
        file.read_exact_at(&mut read, 0).expect("the copy read");
        Ok(read
            .chunks_exact(4)
            .map(|pixel| u32::from_le_bytes([pixel[0], pixel[1], pixel[2], pixel[3]]))
            .collect())
    }

    /// A font made from `path`, under `handle`, at `coords`, normalized as
    /// 2.14 fixed. One the compositor refuses ends the client, as
    /// [`Painted::error`] then tells.
    pub fn font(&mut self, handle: u32, path: &str, coords: &[i16]) -> MeridianCanvasFontV1 {
        let bytes: Vec<u8> = coords
            .iter()
            .flat_map(|coord| coord.to_ne_bytes())
            .collect();
        self.raw_font(handle, path, &bytes)
    }

    /// A font whose coordinates are `bytes` as they go on the wire.
    pub fn raw_font(&mut self, handle: u32, path: &str, bytes: &[u8]) -> MeridianCanvasFontV1 {
        let font = self.manager.create_font(
            handle,
            path.to_owned(),
            0,
            bytes.to_vec(),
            &self.queue.handle(),
            (),
        );
        let _ = self.queue.roundtrip(&mut self.told);
        font
    }

    /// Destroys the canvas, the surface keeping its role, and commits.
    /// Moves the surface `left` and `top` from the top left corner, off
    /// the output where they are below 0.
    pub fn moved(&mut self, left: i32, top: i32) {
        let Role::Layer(layer) = &self.role else {
            panic!("only a layer surface is moved");
        };
        layer.set_margin(top, 0, 0, left);
        self.surface.commit();
        self.roundtrip();
    }

    /// Fades the whole surface to `opacity` over alpha-modifier, as the
    /// toolkit fades what it shows.
    pub fn fade(&mut self, opacity: f64) -> WpAlphaModifierSurfaceV1 {
        let handle = self.queue.handle();
        let modifier: WpAlphaModifierV1 = self
            .globals
            .bind(&handle, 1..=1, ())
            .expect("wp_alpha_modifier_v1");
        let faded = modifier.get_surface(&self.surface, &handle, ());
        faded.set_multiplier((opacity * f64::from(u32::MAX)).round() as u32);
        self.surface.commit();
        self.roundtrip();
        faded
    }

    /// Takes the surface away, its layer and canvas first, the client
    /// staying connected.
    pub fn destroy_surface(&mut self) {
        match &self.role {
            Role::Layer(layer) => layer.destroy(),
            Role::Window(xdg, toplevel) => {
                toplevel.destroy();
                xdg.destroy();
            }
        }
        self.canvas.destroy();
        self.surface.destroy();
        self.roundtrip();
    }

    pub fn destroy_canvas(&mut self) {
        self.canvas.destroy();
        self.surface.commit();
        self.roundtrip();
    }

    pub fn roundtrip(&mut self) {
        self.queue
            .roundtrip(&mut self.told)
            .expect("the compositor answers");
    }

    /// Whether the compositor ended the client, and why.
    pub fn error(&self) -> Option<String> {
        match self.connection.protocol_error() {
            Some(error) => Some(error.message),
            None => None,
        }
    }

    /// Sends and commits, expecting the compositor to end the client.
    pub fn refused(&mut self, bytes: &[u8]) -> String {
        for chunk in bytes.chunks(CHUNK) {
            self.canvas.edit(chunk.to_vec());
        }
        self.surface.commit();
        let _ = self.queue.roundtrip(&mut self.told);
        self.error().expect("the client ended")
    }

    pub fn told(&mut self) -> &Told {
        self.roundtrip();
        &self.told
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
        _: &ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwlr_layer_surface_v1::Event::Configure { serial, .. } = event {
            told.configured = Some(serial);
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for Told {
    fn event(
        _: &mut Self,
        wm_base: &xdg_wm_base::XdgWmBase,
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

impl Dispatch<xdg_surface::XdgSurface, ()> for Told {
    fn event(
        told: &mut Self,
        xdg: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            // Configured again later, as a window is, it takes what it is
            // told at once.
            if told.configured.is_some() {
                xdg.ack_configure(serial);
            }
            told.configured = Some(serial);
        }
    }
}

impl Dispatch<MeridianCanvasV1, ()> for Told {
    fn event(
        told: &mut Self,
        _: &MeridianCanvasV1,
        event: meridian_canvas_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            meridian_canvas_v1::Event::Started { .. } => told.started += 1,
            meridian_canvas_v1::Event::Settled { cookie } => told.settled.push(cookie),
            meridian_canvas_v1::Event::Behind { light } => told.behind.push(light),
            meridian_canvas_v1::Event::Tinted { red, green, blue } => {
                told.tinted.push(Some([red, green, blue]));
            }
            meridian_canvas_v1::Event::Untinted => told.tinted.push(None),
            _ => {}
        }
    }
}

impl Dispatch<MeridianCanvasFontV1, ()> for Told {
    fn event(
        told: &mut Self,
        _: &MeridianCanvasFontV1,
        event: meridian_canvas_font_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let meridian_canvas_font_v1::Event::Failed { reason } = event else {
            return;
        };
        told.failed.push(reason);
    }
}

impl Dispatch<MeridianCanvasImageV1, ()> for Told {
    fn event(
        told: &mut Self,
        _: &MeridianCanvasImageV1,
        event: meridian_canvas_image_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            meridian_canvas_image_v1::Event::Failed { reason } => told.failed.push(reason),
            meridian_canvas_image_v1::Event::Ready { width, height } => {
                told.ready.push((width, height));
            }
            _ => {}
        }
    }
}

impl Dispatch<MeridianCanvasCopyV1, ()> for Told {
    fn event(
        told: &mut Self,
        _: &MeridianCanvasCopyV1,
        event: meridian_canvas_copy_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        told.copied = Some(match event {
            meridian_canvas_copy_v1::Event::Done => Ok(()),
            meridian_canvas_copy_v1::Event::Failed { reason } => Err(reason),
            _ => return,
        });
    }
}

impl Dispatch<WlTouch, ()> for Told {
    fn event(
        told: &mut Self,
        _: &WlTouch,
        event: wl_touch::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_touch::Event::Down { serial, .. } => told.touched = Some(serial),
            wl_touch::Event::Cancel => told.cancelled = true,
            _ => {}
        }
    }
}

macro_rules! quiet {
    ($($interface:ty),*) => {$(
        impl Dispatch<$interface, ()> for Told {
            fn event(
                _: &mut Self,
                _: &$interface,
                _: <$interface as Proxy>::Event,
                (): &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
            }
        }
    )*};
}

quiet!(
    WlCompositor,
    WlSurface,
    WlShm,
    WlShmPool,
    WlBuffer,
    WlOutput,
    WlSeat,
    ZwlrLayerShellV1,
    xdg_toplevel::XdgToplevel,
    MeridianCanvasManagerV1,
    WpAlphaModifierV1,
    WpAlphaModifierSurfaceV1
);
