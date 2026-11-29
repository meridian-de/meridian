//! Wayland clients a test runs in its own process, each on a thread and a
//! connection of its own: a window that keeps the input that reaches it and
//! the text typed into it, a screen locker, the keys of an on-screen
//! keyboard, apps copying and pasting text, and an input method.

use std::{
    io::{Read, Write},
    net::Shutdown,
    os::{
        fd::AsFd,
        unix::{fs::FileExt, net::UnixStream},
    },
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
};

use wayland_client::{
    Connection, Dispatch, EventQueue, QueueHandle, WEnum,
    globals::{GlobalList, GlobalListContents, registry_queue_init},
    protocol::{
        wl_buffer::{self, WlBuffer},
        wl_compositor::WlCompositor,
        wl_keyboard::{self, WlKeyboard},
        wl_output::WlOutput,
        wl_pointer::{self, WlPointer},
        wl_registry::WlRegistry,
        wl_seat::{self, WlSeat},
        wl_shm::{self, WlShm},
        wl_shm_pool::WlShmPool,
        wl_surface::WlSurface,
        wl_touch::{self, WlTouch},
    },
};
use wayland_protocols::{
    ext::data_control::v1::client::{
        ext_data_control_device_v1::{self, ExtDataControlDeviceV1},
        ext_data_control_manager_v1::ExtDataControlManagerV1,
        ext_data_control_offer_v1::ExtDataControlOfferV1,
        ext_data_control_source_v1::{self, ExtDataControlSourceV1},
    },
    ext::session_lock::v1::client::{
        ext_session_lock_manager_v1::ExtSessionLockManagerV1,
        ext_session_lock_surface_v1::{self, ExtSessionLockSurfaceV1},
        ext_session_lock_v1::{self, ExtSessionLockV1},
    },
    wp::idle_inhibit::zv1::client::{
        zwp_idle_inhibit_manager_v1::ZwpIdleInhibitManagerV1,
        zwp_idle_inhibitor_v1::ZwpIdleInhibitorV1,
    },
    wp::pointer_constraints::zv1::client::{
        zwp_locked_pointer_v1::ZwpLockedPointerV1,
        zwp_pointer_constraints_v1::{Lifetime, ZwpPointerConstraintsV1},
    },
    wp::relative_pointer::zv1::client::{
        zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1,
        zwp_relative_pointer_v1::{self, ZwpRelativePointerV1},
    },
    wp::text_input::zv3::client::{
        zwp_text_input_manager_v3::ZwpTextInputManagerV3,
        zwp_text_input_v3::{self, ContentPurpose, ZwpTextInputV3},
    },
    xdg::activation::v1::client::{
        xdg_activation_token_v1::{self, XdgActivationTokenV1},
        xdg_activation_v1::XdgActivationV1,
    },
    xdg::decoration::zv1::client::{
        zxdg_decoration_manager_v1::ZxdgDecorationManagerV1,
        zxdg_toplevel_decoration_v1::{self, ZxdgToplevelDecorationV1},
    },
    xdg::shell::client::{
        xdg_surface::{self, XdgSurface},
        xdg_toplevel::{self, XdgToplevel},
        xdg_wm_base::{self, XdgWmBase},
    },
    xdg::system_bell::v1::client::xdg_system_bell_v1::XdgSystemBellV1,
    xdg::toplevel_icon::v1::client::{
        xdg_toplevel_icon_manager_v1::XdgToplevelIconManagerV1,
        xdg_toplevel_icon_v1::XdgToplevelIconV1,
    },
};
use wayland_protocols_misc::zwp_input_method_v2::client::{
    zwp_input_method_manager_v2::ZwpInputMethodManagerV2,
    zwp_input_method_v2::{self, ZwpInputMethodV2},
};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::{self, ZwlrLayerShellV1},
    zwlr_layer_surface_v1::{self, Anchor, ZwlrLayerSurfaceV1},
};
use xkbcommon::xkb;

use crate::{Compositor, wait_until};

/// A window's size, where the compositor leaves it to the window.
const WINDOW_SIZE: (i32, i32) = (320, 240);
const DIALOG_SIZE: (i32, i32) = (200, 120);

type Area = (i32, i32, i32, i32);

struct Running {
    connection: Connection,
    stream: UnixStream,
    thread: Option<JoinHandle<()>>,
}

impl Running {
    fn spawn<D: Send + 'static>(
        connection: Connection,
        stream: UnixStream,
        mut queue: EventQueue<D>,
        mut state: D,
    ) -> Self {
        let thread = thread::spawn(move || while queue.blocking_dispatch(&mut state).is_ok() {});
        Self {
            connection,
            stream,
            thread: Some(thread),
        }
    }

    fn flush(&self) {
        self.connection.flush().expect("the requests sent");
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.stream.shutdown(Shutdown::Both);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn connect<D>(compositor: &Compositor) -> (Connection, UnixStream, GlobalList, EventQueue<D>)
where
    D: Dispatch<WlRegistry, GlobalListContents> + 'static,
{
    let stream = compositor.connect();
    let connection = Connection::from_socket(stream.try_clone().expect("the connection shared"))
        .expect("a Wayland connection");
    let (globals, queue) = registry_queue_init::<D>(&connection).expect("the globals");
    (connection, stream, globals, queue)
}

fn solid<D>(shm: &WlShm, size: (i32, i32), color: u32, handle: &QueueHandle<D>) -> WlBuffer
where
    D: Dispatch<WlShmPool, ()> + Dispatch<WlBuffer, ()> + 'static,
{
    painted(shm, size, color, None, handle)
}

fn painted<D>(
    shm: &WlShm,
    (width, height): (i32, i32),
    color: u32,
    patch: Option<(Area, u32)>,
    handle: &QueueHandle<D>,
) -> WlBuffer
where
    D: Dispatch<WlShmPool, ()> + Dispatch<WlBuffer, ()> + 'static,
{
    let stride = width * 4;
    let pixel = |color: u32| (0xFF00_0000 | color).to_le_bytes();
    let mut pixels = pixel(color).repeat((width * height).unsigned_abs() as usize);
    if let Some(((x, y, patch_width, patch_height), color)) = patch {
        for row in y.max(0)..(y + patch_height).min(height) {
            for column in x.max(0)..(x + patch_width).min(width) {
                let start = (row * stride + column * 4).unsigned_abs() as usize;
                pixels[start..start + 4].copy_from_slice(&pixel(color));
            }
        }
    }
    buffer_of(shm, (width, height), &pixels, handle)
}

fn speckled<D>(
    shm: &WlShm,
    (width, height): (i32, i32),
    seed: u32,
    handle: &QueueHandle<D>,
) -> WlBuffer
where
    D: Dispatch<WlShmPool, ()> + Dispatch<WlBuffer, ()> + 'static,
{
    let mut x = seed | 1;
    let pixels: Vec<u8> = (0..(width * height).unsigned_abs())
        .flat_map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (0xFF00_0000 | x).to_le_bytes()
        })
        .collect();
    buffer_of(shm, (width, height), &pixels, handle)
}

fn buffer_of<D>(
    shm: &WlShm,
    (width, height): (i32, i32),
    pixels: &[u8],
    handle: &QueueHandle<D>,
) -> WlBuffer
where
    D: Dispatch<WlShmPool, ()> + Dispatch<WlBuffer, ()> + 'static,
{
    let stride = width * 4;
    let mut file = tempfile::tempfile().expect("a file for shared memory");
    file.write_all(pixels).expect("the pixels written");
    let pool = shm.create_pool(file.as_fd(), stride * height, handle, ());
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
    buffer
}

/// What reached a window, with positions on its surface.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Input {
    Key {
        code: u32,
        pressed: bool,
    },
    Motion {
        x: f64,
        y: f64,
    },
    Button {
        code: u32,
        pressed: bool,
    },
    Axis {
        vertical: bool,
        value: f64,
    },
    AxisStop {
        vertical: bool,
    },
    /// In 120ths of a detent.
    AxisDiscrete {
        vertical: bool,
        value: i32,
    },
    TouchDown {
        x: f64,
        y: f64,
    },
    TouchMotion {
        x: f64,
        y: f64,
    },
    TouchUp,
    /// How the pointer moved, while the window has it locked.
    Moved {
        x: f64,
        y: f64,
    },
}

/// A window of one color that keeps the input that reaches it, keeps the
/// session from going idle when asked, and closes when asked to.
pub struct Window {
    seat: WlSeat,
    holding: ZwpPointerConstraintsV1,
    relative: ZwpRelativePointerManagerV1,
    input: Arc<Mutex<Vec<Input>>>,
    typed: Arc<Mutex<Typed>>,
    canvas: Arc<Mutex<Canvas>>,
    shm: WlShm,
    surface: WlSurface,
    inhibit: ZwpIdleInhibitManagerV1,
    inhibitor: Mutex<Option<ZwpIdleInhibitorV1>>,
    icons: XdgToplevelIconManagerV1,
    bell: XdgSystemBellV1,
    activation: XdgActivationV1,
    toplevel: XdgToplevel,
    surfaces: WlCompositor,
    wm_base: XdgWmBase,
    handle: QueueHandle<WindowClient>,
    running: Running,
}

impl Window {
    /// Opens it, titled `title`, and waits until the compositor has it.
    pub fn open(compositor: &Compositor, title: &str) -> Self {
        Self::open_framed(compositor, title, false, None, false)
    }

    /// Opens it in a titlebar of the compositor's.
    pub fn open_decorated(compositor: &Compositor, title: &str) -> Self {
        Self::open_framed(compositor, title, true, None, false)
    }

    /// Opens it with a text field, which it takes into use as it gets the
    /// keyboard, for an input method to type into.
    pub fn open_with_text_field(compositor: &Compositor, title: &str) -> Self {
        Self::open_framed(
            compositor,
            title,
            false,
            Some(ContentPurpose::Normal),
            false,
        )
    }

    /// As [`Window::open_with_text_field`], the field a terminal's, as
    /// terminals mark theirs, and like theirs telling none of its text.
    pub fn open_with_terminal_field(compositor: &Compositor, title: &str) -> Self {
        Self::open_framed(
            compositor,
            title,
            false,
            Some(ContentPurpose::Terminal),
            false,
        )
    }

    /// As [`Window::open_with_text_field`], the field telling its text as
    /// browsers do: only as the input method's edits come, and then as it
    /// was before them.
    pub fn open_with_browser_field(compositor: &Compositor, title: &str) -> Self {
        Self::open_framed(compositor, title, false, Some(ContentPurpose::Normal), true)
    }

    fn open_framed(
        compositor: &Compositor,
        title: &str,
        decorated: bool,
        field: Option<ContentPurpose>,
        browser: bool,
    ) -> Self {
        let (connection, stream, globals, queue) = connect::<WindowClient>(compositor);
        let handle = queue.handle();
        let shm: WlShm = globals.bind(&handle, 1..=1, ()).expect("wl_shm");
        let wm_base: XdgWmBase = globals.bind(&handle, 1..=6, ()).expect("xdg_wm_base");
        let surfaces: WlCompositor = globals.bind(&handle, 4..=6, ()).expect("wl_compositor");
        let surface = surfaces.create_surface(&handle, ());
        let xdg_surface = wm_base.get_xdg_surface(&surface, &handle, ());
        let toplevel = xdg_surface.get_toplevel(&handle, ());
        toplevel.set_title(title.to_owned());
        toplevel.set_app_id(title.to_owned());
        let decoration = decorated.then(|| {
            let manager: ZxdgDecorationManagerV1 = globals
                .bind(&handle, 1..=1, ())
                .expect("zxdg_decoration_manager_v1");
            let decoration = manager.get_toplevel_decoration(&toplevel, &handle, ());
            decoration.set_mode(zxdg_toplevel_decoration_v1::Mode::ServerSide);
            decoration
        });
        surface.commit();
        let seat: WlSeat = globals.bind(&handle, 1..=9, ()).expect("wl_seat");
        let holding = globals
            .bind(&handle, 1..=1, ())
            .expect("zwp_pointer_constraints_v1");
        let relative = globals
            .bind(&handle, 1..=1, ())
            .expect("zwp_relative_pointer_manager_v1");
        let inhibit = globals
            .bind(&handle, 1..=1, ())
            .expect("zwp_idle_inhibit_manager_v1");
        let icons = globals
            .bind(&handle, 1..=1, ())
            .expect("xdg_toplevel_icon_manager_v1");
        let bell = globals
            .bind(&handle, 1..=1, ())
            .expect("xdg_system_bell_v1");
        let activation = globals.bind(&handle, 1..=1, ()).expect("xdg_activation_v1");
        let input = Arc::default();
        let typed = Arc::default();
        let text_inputs = field.map(|_| {
            globals
                .bind::<ZwpTextInputManagerV3, _, _>(&handle, 1..=1, ())
                .expect("zwp_text_input_manager_v3")
        });
        let canvas = Arc::new(Mutex::new(Canvas {
            size: WINDOW_SIZE,
            color: 0x3070B0,
        }));
        let client = WindowClient {
            surface: surface.clone(),
            shm: shm.clone(),
            canvas: Arc::clone(&canvas),
            input: Arc::clone(&input),
            typed: Arc::clone(&typed),
            keymap: None,
            modifiers: [0; 4],
            text_inputs,
            purpose: field.unwrap_or(ContentPurpose::Normal),
            browser,
            told: None,
            committing: None,
            deleting: 0,
            field: None,
            keyboard: None,
            pointer: None,
            touch: None,
            _wm_base: wm_base.clone(),
            xdg_surface,
            toplevel: toplevel.clone(),
            _decoration: decoration,
        };
        let running = Running::spawn(connection, stream, queue, client);
        running.flush();
        compositor.wait_window(title);
        Self {
            seat,
            holding,
            relative,
            input,
            typed,
            canvas,
            shm,
            surface,
            inhibit,
            inhibitor: Mutex::default(),
            icons,
            bell,
            activation,
            toplevel,
            surfaces,
            wm_base,
            handle,
            running,
        }
    }

    /// Opens a dialog over it titled `title`, with no app ID of its own as
    /// some toolkits' dialogs have, and waits until the compositor has it.
    pub fn open_dialog(&self, compositor: &Compositor, title: &str) {
        let surface = self.surfaces.create_surface(&self.handle, ());
        let xdg_surface = self
            .wm_base
            .get_xdg_surface(&surface, &self.handle, surface.clone());
        let toplevel = xdg_surface.get_toplevel(&self.handle, Dialog);
        toplevel.set_title(title.to_owned());
        toplevel.set_parent(Some(&self.toplevel));
        surface.commit();
        self.running.flush();
        compositor.wait_window(title);
    }

    /// Asks for the focus with a token for no input, as an app does by
    /// itself, which leaves it wanting attention.
    pub fn ask_focus(&self) {
        let token = self.activation.get_activation_token(
            &self.handle,
            (self.activation.clone(), self.surface.clone()),
        );
        token.set_surface(&self.surface);
        token.commit();
        self.running.flush();
    }

    /// Asks to come forward with `token`, as an app does with one another
    /// handed it.
    pub fn activate(&self, token: &str) {
        self.activation.activate(token.to_owned(), &self.surface);
        self.running.flush();
    }

    /// Rings the bell, as a terminal does for a program that rang it.
    pub fn ring_bell(&self) {
        self.bell.ring(Some(&self.surface));
        self.running.flush();
    }

    /// Everything that reached it so far.
    pub fn input(&self) -> Vec<Input> {
        self.input.lock().expect("the input heard").clone()
    }

    /// The text typed into it so far, by an input method into its field or
    /// as keys, read with the keymap it was given, at a cursor the arrows
    /// move; Backspace takes out the character before the cursor, and the
    /// word before it with Control.
    pub fn typed(&self) -> String {
        self.typed.lock().expect("the text typed").text.clone()
    }

    /// Waits until the text typed into it is `text`.
    #[track_caller]
    pub fn wait_typed(&self, text: &str) {
        wait_until(&format!("{text:?} typed into the window"), || {
            self.typed() == text
        });
    }

    /// The keys pressed on it so far, each by its keysym's name after the
    /// modifiers held for it: "Control+Shift+t".
    pub fn pressed(&self) -> Vec<String> {
        self.typed.lock().expect("the text typed").pressed.clone()
    }

    /// Waits until the keys pressed on it are `keys`.
    #[track_caller]
    pub fn wait_pressed(&self, keys: &[&str]) {
        wait_until(&format!("{keys:?} pressed on the window"), || {
            self.pressed() == keys
        });
    }

    /// The evdev codes of the keys pressed on it so far.
    pub fn keys(&self) -> Vec<u32> {
        self.input()
            .into_iter()
            .filter_map(|input| match input {
                Input::Key {
                    code,
                    pressed: true,
                } => Some(code),
                _ => None,
            })
            .collect()
    }

    /// Waits until the key with evdev code `code` was pressed on it.
    #[track_caller]
    pub fn wait_key(&self, code: u32) {
        wait_until(&format!("key {code} on the window"), || {
            self.keys().contains(&code)
        });
    }

    /// Paints it all in `color`, 0xRRGGBB.
    pub fn paint(&self, color: u32) {
        let mut canvas = self.canvas.lock().expect("the canvas");
        canvas.color = color;
        let (width, height) = canvas.size;
        self.show(
            &solid(&self.shm, canvas.size, color, &self.handle),
            (0, 0, width, height),
        );
    }

    /// Paints every pixel of it a color of its own, from `seed`.
    pub fn paint_speckled(&self, seed: u32) {
        let canvas = self.canvas.lock().expect("the canvas");
        let (width, height) = canvas.size;
        self.show(
            &speckled(&self.shm, canvas.size, seed, &self.handle),
            (0, 0, width, height),
        );
    }

    /// Paints `area` of it, x, y, width and height, in `color`, saying that
    /// nothing else changed. The rest keeps the color it was painted in.
    pub fn paint_area(&self, area: Area, color: u32) {
        let canvas = self.canvas.lock().expect("the canvas");
        let buffer = painted(
            &self.shm,
            canvas.size,
            canvas.color,
            Some((area, color)),
            &self.handle,
        );
        self.show(&buffer, area);
    }

    fn show(&self, buffer: &WlBuffer, (x, y, width, height): Area) {
        self.surface.attach(Some(buffer), 0, 0);
        self.surface.damage_buffer(x, y, width, height);
        self.surface.commit();
        self.running.flush();
    }

    /// Gives it an icon of its own: a square of `color`, 0xRRGGBB.
    pub fn set_icon(&self, color: u32) {
        let icon = self.icons.create_icon(&self.handle, ());
        icon.add_buffer(&solid(&self.shm, (16, 16), color, &self.handle), 1);
        self.icons.set_icon(&self.toplevel, Some(&icon));
        icon.destroy();
        self.surface.commit();
        self.running.flush();
    }

    /// Asks to hold the pointer where it is, as a game does, and to hear how it
    /// moves.
    pub fn lock_pointer(&self) {
        let pointer = self.seat.get_pointer(&self.handle, ());
        self.relative
            .get_relative_pointer(&pointer, &self.handle, ());
        self.holding.lock_pointer(
            &self.surface,
            &pointer,
            None,
            Lifetime::Persistent,
            &self.handle,
            (),
        );
        self.running.flush();
    }

    /// Whether it keeps the session from going idle while it is shown.
    pub fn inhibit_idle(&self, inhibit: bool) {
        let mut inhibitor = self.inhibitor.lock().expect("the inhibitor");
        if let Some(inhibitor) = inhibitor.take() {
            inhibitor.destroy();
        }
        if inhibit {
            *inhibitor = Some(
                self.inhibit
                    .create_inhibitor(&self.surface, &self.handle, ()),
            );
        }
        self.running.flush();
    }
}

struct Canvas {
    size: (i32, i32),
    color: u32,
}

struct WindowClient {
    surface: WlSurface,
    shm: WlShm,
    canvas: Arc<Mutex<Canvas>>,
    input: Arc<Mutex<Vec<Input>>>,
    typed: Arc<Mutex<Typed>>,
    keymap: Option<String>,
    modifiers: [u32; 4],
    text_inputs: Option<ZwpTextInputManagerV3>,
    purpose: ContentPurpose,
    browser: bool,
    told: Option<(String, i32)>,
    committing: Option<String>,
    deleting: u32,
    field: Option<ZwpTextInputV3>,
    keyboard: Option<WlKeyboard>,
    pointer: Option<WlPointer>,
    touch: Option<WlTouch>,
    _wm_base: XdgWmBase,
    xdg_surface: XdgSurface,
    toplevel: XdgToplevel,
    _decoration: Option<ZxdgToplevelDecorationV1>,
}

impl Dispatch<XdgActivationTokenV1, (XdgActivationV1, WlSurface)> for WindowClient {
    fn event(
        _: &mut Self,
        token: &XdgActivationTokenV1,
        event: xdg_activation_token_v1::Event,
        (activation, surface): &(XdgActivationV1, WlSurface),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_activation_token_v1::Event::Done { token: given } = event {
            activation.activate(given, surface);
            token.destroy();
        }
    }
}

impl Dispatch<XdgWmBase, ()> for WindowClient {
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

impl Dispatch<XdgSurface, ()> for WindowClient {
    fn event(
        client: &mut Self,
        xdg_surface: &XdgSurface,
        event: xdg_surface::Event,
        (): &(),
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg_surface.ack_configure(serial);
            let canvas = client.canvas.lock().expect("the canvas");
            let buffer = solid(&client.shm, canvas.size, canvas.color, handle);
            client.surface.attach(Some(&buffer), 0, 0);
            client
                .surface
                .damage_buffer(0, 0, canvas.size.0, canvas.size.1);
            client.surface.commit();
        }
    }
}

struct Dialog;

impl Dispatch<XdgSurface, WlSurface> for WindowClient {
    fn event(
        client: &mut Self,
        xdg_surface: &XdgSurface,
        event: xdg_surface::Event,
        surface: &WlSurface,
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg_surface.ack_configure(serial);
            let buffer = solid(&client.shm, DIALOG_SIZE, 0xF0F0F0, handle);
            surface.attach(Some(&buffer), 0, 0);
            surface.damage_buffer(0, 0, DIALOG_SIZE.0, DIALOG_SIZE.1);
            surface.commit();
        }
    }
}

impl Dispatch<XdgToplevel, Dialog> for WindowClient {
    fn event(
        _: &mut Self,
        _: &XdgToplevel,
        _: xdg_toplevel::Event,
        _: &Dialog,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<XdgToplevel, ()> for WindowClient {
    fn event(
        client: &mut Self,
        _: &XdgToplevel,
        event: xdg_toplevel::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_toplevel::Event::Configure { width, height, .. } => {
                client.canvas.lock().expect("the canvas").size = if width > 0 && height > 0 {
                    (width, height)
                } else {
                    WINDOW_SIZE
                };
            }
            // Asked to close, it does, as an app with nothing to save would.
            xdg_toplevel::Event::Close => {
                client.toplevel.destroy();
                client.xdg_surface.destroy();
                client.surface.attach(None, 0, 0);
                client.surface.commit();
            }
            _ => {}
        }
    }
}

impl Dispatch<ZxdgDecorationManagerV1, ()> for WindowClient {
    fn event(
        _: &mut Self,
        _: &ZxdgDecorationManagerV1,
        _: <ZxdgDecorationManagerV1 as wayland_client::Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZxdgToplevelDecorationV1, ()> for WindowClient {
    fn event(
        _: &mut Self,
        _: &ZxdgToplevelDecorationV1,
        _: zxdg_toplevel_decoration_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlSeat, ()> for WindowClient {
    fn event(
        client: &mut Self,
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
            if capabilities.contains(wl_seat::Capability::Keyboard) && client.keyboard.is_none() {
                client.keyboard = Some(seat.get_keyboard(handle, ()));
                if let Some(text_inputs) = &client.text_inputs {
                    text_inputs.get_text_input(seat, handle, ());
                }
            }
            if capabilities.contains(wl_seat::Capability::Pointer) && client.pointer.is_none() {
                client.pointer = Some(seat.get_pointer(handle, ()));
            }
            if capabilities.contains(wl_seat::Capability::Touch) && client.touch.is_none() {
                client.touch = Some(seat.get_touch(handle, ()));
            }
        }
    }
}

impl WindowClient {
    fn heard(&self, input: Input) {
        self.input.lock().expect("the input heard").push(input);
    }
}

impl Dispatch<WlTouch, ()> for WindowClient {
    fn event(
        client: &mut Self,
        _: &WlTouch,
        event: wl_touch::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_touch::Event::Down { x, y, .. } => client.heard(Input::TouchDown { x, y }),
            wl_touch::Event::Motion { x, y, .. } => client.heard(Input::TouchMotion { x, y }),
            wl_touch::Event::Up { .. } => client.heard(Input::TouchUp),
            _ => {}
        }
    }
}

impl Dispatch<ZwpRelativePointerV1, ()> for WindowClient {
    fn event(
        client: &mut Self,
        _: &ZwpRelativePointerV1,
        event: zwp_relative_pointer_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwp_relative_pointer_v1::Event::RelativeMotion {
            dx_unaccel,
            dy_unaccel,
            ..
        } = event
        {
            client.heard(Input::Moved {
                x: dx_unaccel,
                y: dy_unaccel,
            });
        }
    }
}

impl Dispatch<WlPointer, ()> for WindowClient {
    fn event(
        client: &mut Self,
        _: &WlPointer,
        event: wl_pointer::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let vertical = |axis: &WEnum<wl_pointer::Axis>| {
            *axis == WEnum::Value(wl_pointer::Axis::VerticalScroll)
        };
        match event {
            wl_pointer::Event::Enter {
                surface_x,
                surface_y,
                ..
            }
            | wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => client.heard(Input::Motion {
                x: surface_x,
                y: surface_y,
            }),
            wl_pointer::Event::Button { button, state, .. } => client.heard(Input::Button {
                code: button,
                pressed: state == WEnum::Value(wl_pointer::ButtonState::Pressed),
            }),
            wl_pointer::Event::Axis { axis, value, .. } => client.heard(Input::Axis {
                vertical: vertical(&axis),
                value,
            }),
            wl_pointer::Event::AxisStop { axis, .. } => client.heard(Input::AxisStop {
                vertical: vertical(&axis),
            }),
            wl_pointer::Event::AxisValue120 { axis, value120 } => {
                client.heard(Input::AxisDiscrete {
                    vertical: vertical(&axis),
                    value: value120,
                });
            }
            _ => {}
        }
    }
}

impl Dispatch<WlKeyboard, ()> for WindowClient {
    fn event(
        client: &mut Self,
        _: &WlKeyboard,
        event: wl_keyboard::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Keymap { fd, size, .. } => {
                // Every client is handed the same file, and so its offset.
                let mut text = vec![0; size as usize];
                let _ = std::fs::File::from(fd).read_exact_at(&mut text, 0);
                client.keymap = Some(
                    String::from_utf8_lossy(&text)
                        .trim_end_matches('\0')
                        .to_owned(),
                );
            }
            wl_keyboard::Event::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            } => client.modifiers = [mods_depressed, mods_latched, mods_locked, group],
            wl_keyboard::Event::Key {
                key,
                state: WEnum::Value(state),
                ..
            } => {
                let pressed = state == wl_keyboard::KeyState::Pressed;
                client.heard(Input::Key { code: key, pressed });
                if pressed {
                    client.type_key(key);
                }
            }
            _ => {}
        }
    }
}

impl WindowClient {
    fn type_key(&self, key: u32) {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let Some(keymap) = self.keymap.clone().and_then(|text| {
            xkb::Keymap::new_from_string(
                &context,
                text,
                xkb::KEYMAP_FORMAT_TEXT_V1,
                xkb::KEYMAP_COMPILE_NO_FLAGS,
            )
        }) else {
            return;
        };
        let mut keys = xkb::State::new(&keymap);
        let [depressed, latched, locked, group] = self.modifiers;
        keys.update_mask(depressed, latched, locked, 0, 0, group);
        let code = xkb::Keycode::new(key + 8);
        let mut typed = self.typed.lock().expect("the text typed");
        let control = keys.mod_name_is_active(xkb::MOD_NAME_CTRL, xkb::STATE_MODS_EFFECTIVE);
        let mut pressed = String::new();
        for (modifier, name) in [
            (xkb::MOD_NAME_CTRL, "Control+"),
            (xkb::MOD_NAME_ALT, "Alt+"),
            (xkb::MOD_NAME_LOGO, "Super+"),
            (xkb::MOD_NAME_SHIFT, "Shift+"),
        ] {
            if keys.mod_name_is_active(modifier, xkb::STATE_MODS_EFFECTIVE) {
                pressed.push_str(name);
            }
        }
        pressed.push_str(&xkb::keysym_get_name(keys.key_get_one_sym(code)));
        typed.pressed.push(pressed);
        match keys.key_get_one_sym(code) {
            xkb::Keysym::BackSpace if control => typed.delete_word(),
            xkb::Keysym::BackSpace => typed.delete(),
            xkb::Keysym::Left => typed.cursor = typed.cursor.saturating_sub(1),
            xkb::Keysym::Right => typed.cursor = (typed.cursor + 1).min(typed.len()),
            _ => {
                let text = keys.key_get_utf8(code);
                if !text.chars().any(char::is_control) {
                    typed.insert(&text);
                }
            }
        }
        drop(typed);
        self.tell_field();
    }

    fn tell_field(&self) {
        let Some(field) = &self.field else {
            return;
        };
        if self.browser {
            return;
        }
        if self.purpose != ContentPurpose::Terminal {
            let typed = self.typed.lock().expect("the text typed");
            let cursor = u32::try_from(typed.at(typed.cursor)).unwrap_or(u32::MAX);
            field.set_surrounding_text(
                typed.text.clone(),
                cursor.cast_signed(),
                cursor.cast_signed(),
            );
        }
        field.commit();
    }

    fn tell_as_browsers_do(&mut self, field: &ZwpTextInputV3) {
        let typed = self.typed.lock().expect("the text typed");
        let cursor = i32::try_from(typed.at(typed.cursor)).unwrap_or(i32::MAX);
        let telling = (typed.text.clone(), cursor);
        drop(typed);
        if self.told.as_ref() != Some(&telling) {
            field.set_surrounding_text(telling.0.clone(), telling.1, telling.1);
            field.commit();
            self.told = Some(telling);
        }
    }
}

#[derive(Default)]
struct Typed {
    text: String,
    cursor: usize,
    pressed: Vec<String>,
}

impl Typed {
    fn len(&self) -> usize {
        self.text.chars().count()
    }

    fn at(&self, cursor: usize) -> usize {
        self.text
            .char_indices()
            .nth(cursor)
            .map_or(self.text.len(), |(at, _)| at)
    }

    fn insert(&mut self, text: &str) {
        let at = self.at(self.cursor);
        self.text.insert_str(at, text);
        self.cursor += text.chars().count();
    }

    fn delete(&mut self) {
        if self.cursor > 0 {
            self.cursor -= 1;
            let at = self.at(self.cursor);
            self.text.remove(at);
        }
    }

    fn delete_before(&mut self, bytes: usize) {
        let end = self.at(self.cursor);
        let mut start = end.saturating_sub(bytes);
        while !self.text.is_char_boundary(start) {
            start -= 1;
        }
        self.cursor -= self.text[start..end].chars().count();
        self.text.replace_range(start..end, "");
    }

    fn delete_word(&mut self) {
        let before: Vec<char> = self.text.chars().take(self.cursor).collect();
        let spaces = before
            .iter()
            .rev()
            .take_while(|c| c.is_whitespace())
            .count();
        let word = before
            .iter()
            .rev()
            .skip(spaces)
            .take_while(|c| !c.is_whitespace())
            .count();
        for _ in 0..spaces + word {
            self.delete();
        }
    }
}

impl Dispatch<ZwpTextInputV3, ()> for WindowClient {
    fn event(
        client: &mut Self,
        text_input: &ZwpTextInputV3,
        event: zwp_text_input_v3::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_text_input_v3::Event::Enter { .. } => {
                text_input.enable();
                text_input.set_content_type(zwp_text_input_v3::ContentHint::None, client.purpose);
                client.field = Some(text_input.clone());
                if client.browser {
                    client.told = None;
                    text_input.commit();
                } else {
                    client.tell_field();
                }
            }
            zwp_text_input_v3::Event::Leave { .. } => client.field = None,
            zwp_text_input_v3::Event::CommitString { text } => client.committing = text,
            // A terminal's field, telling none of its text, has none to
            // delete either.
            zwp_text_input_v3::Event::DeleteSurroundingText { before_length, .. }
                if client.purpose != ContentPurpose::Terminal =>
            {
                client.deleting = before_length;
            }
            zwp_text_input_v3::Event::Done { .. } => {
                let mut deleting = std::mem::take(&mut client.deleting);
                if client.browser {
                    // A browser deletes by the text it told before, not by
                    // what is there.
                    let told = client.told.as_ref().map_or(0, |(_, cursor)| *cursor);
                    deleting = deleting.min(told.cast_unsigned());
                    client.tell_as_browsers_do(text_input);
                }
                let committing = client.committing.take();
                if deleting == 0 && committing.is_none() {
                    return;
                }
                let mut typed = client.typed.lock().expect("the text typed");
                typed.delete_before(deleting as usize);
                if let Some(text) = committing {
                    typed.insert(&text);
                }
                drop(typed);
                client.tell_field();
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwpTextInputManagerV3, ()> for WindowClient {
    fn event(
        _: &mut Self,
        _: &ZwpTextInputManagerV3,
        _: <ZwpTextInputManagerV3 as wayland_client::Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

/// A screen locker covering every output in one color.
pub struct Locker {
    heard: Arc<Mutex<Vec<Locking>>>,
    lock: ExtSessionLockV1,
    running: Running,
}

/// What a [`Locker`] was told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Locking {
    /// The session is its to hold.
    Locked,
    /// It was refused the lock, or the lock was taken back.
    Finished,
}

impl Locker {
    /// Asks for the lock, covering each output in `color` (0xRRGGBB).
    pub fn lock(compositor: &Compositor, color: u32) -> Self {
        let (connection, stream, globals, queue) = connect::<LockerClient>(compositor);
        let handle = queue.handle();
        let manager: ExtSessionLockManagerV1 = globals
            .bind(&handle, 1..=1, ())
            .expect("ext_session_lock_manager_v1");
        let surfaces = globals
            .bind::<WlCompositor, _, _>(&handle, 4..=6, ())
            .expect("wl_compositor");
        let lock = manager.lock(&handle, ());
        let mut lock_surfaces = Vec::new();
        for global in globals.contents().clone_list() {
            if global.interface == "wl_output" {
                let output: WlOutput = globals.registry().bind(global.name, 4, &handle, ());
                let surface = surfaces.create_surface(&handle, ());
                let lock_surface =
                    lock.get_lock_surface(&surface, &output, &handle, surface.clone());
                lock_surfaces.push(lock_surface);
            }
        }
        let heard = Arc::default();
        let client = LockerClient {
            shm: globals.bind(&handle, 1..=1, ()).expect("wl_shm"),
            color,
            heard: Arc::clone(&heard),
            _lock_surfaces: lock_surfaces,
        };
        let running = Running::spawn(connection, stream, queue, client);
        running.flush();
        Self {
            heard,
            lock,
            running,
        }
    }

    pub fn heard(&self) -> Vec<Locking> {
        self.heard.lock().expect("what it heard").clone()
    }

    #[track_caller]
    pub fn wait_for(&self, locking: Locking) {
        wait_until(&format!("the locker told {locking:?}"), || {
            self.heard().contains(&locking)
        });
    }

    pub fn unlock(&self) {
        self.lock.unlock_and_destroy();
        self.running.flush();
    }
}

struct LockerClient {
    shm: WlShm,
    color: u32,
    heard: Arc<Mutex<Vec<Locking>>>,
    _lock_surfaces: Vec<ExtSessionLockSurfaceV1>,
}

impl Dispatch<ExtSessionLockV1, ()> for LockerClient {
    fn event(
        client: &mut Self,
        _: &ExtSessionLockV1,
        event: ext_session_lock_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let heard = match event {
            ext_session_lock_v1::Event::Locked => Locking::Locked,
            ext_session_lock_v1::Event::Finished => Locking::Finished,
            _ => return,
        };
        client.heard.lock().expect("what it heard").push(heard);
    }
}

impl Dispatch<ExtSessionLockSurfaceV1, WlSurface> for LockerClient {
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
            let size = (width.cast_signed(), height.cast_signed());
            let buffer = solid(&client.shm, size, client.color, handle);
            surface.attach(Some(&buffer), 0, 0);
            surface.damage_buffer(0, 0, size.0, size.1);
            surface.commit();
        }
    }
}

/// A stand-in for the on-screen keyboard's surface: a band of one color
/// along the bottom, there for meridian to bring up and send down.
pub struct Keys {
    _surface: ZwlrLayerSurfaceV1,
    _running: Running,
}

impl Keys {
    /// Keys `height` tall, all `color` (0xRRGGBB).
    pub fn open(compositor: &Compositor, height: u32, color: u32) -> Self {
        let (connection, stream, globals, queue) = connect::<KeysClient>(compositor);
        let handle = queue.handle();
        let shell: ZwlrLayerShellV1 = globals
            .bind(&handle, 1..=4, ())
            .expect("zwlr_layer_shell_v1");
        let surface = globals
            .bind::<WlCompositor, _, _>(&handle, 4..=6, ())
            .expect("wl_compositor")
            .create_surface(&handle, ());
        let layer_surface = shell.get_layer_surface(
            &surface,
            None,
            zwlr_layer_shell_v1::Layer::Overlay,
            "keyboard".to_owned(),
            &handle,
            surface.clone(),
        );
        layer_surface.set_anchor(Anchor::Left | Anchor::Right | Anchor::Bottom);
        layer_surface.set_size(0, height);
        surface.commit();
        let client = KeysClient {
            shm: globals.bind(&handle, 1..=1, ()).expect("wl_shm"),
            color,
        };
        let running = Running::spawn(connection, stream, queue, client);
        running.flush();
        Self {
            _surface: layer_surface,
            _running: running,
        }
    }
}

struct KeysClient {
    shm: WlShm,
    color: u32,
}

impl Dispatch<ZwlrLayerSurfaceV1, WlSurface> for KeysClient {
    fn event(
        client: &mut Self,
        layer_surface: &ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        surface: &WlSurface,
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        if let zwlr_layer_surface_v1::Event::Configure {
            serial,
            width,
            height,
        } = event
        {
            layer_surface.ack_configure(serial);
            let size = (width.cast_signed(), height.cast_signed());
            let buffer = solid(&client.shm, size, client.color, handle);
            surface.attach(Some(&buffer), 0, 0);
            surface.damage_buffer(0, 0, size.0, size.1);
            surface.commit();
        }
    }
}

/// An app putting text on the clipboard, and serving it for as long as it
/// is there.
pub struct Copier {
    read: Arc<Mutex<Vec<String>>>,
    manager: ExtDataControlManagerV1,
    device: ExtDataControlDeviceV1,
    handle: QueueHandle<CopierClient>,
    running: Running,
}

impl Copier {
    pub fn new(compositor: &Compositor) -> Self {
        let (connection, stream, globals, queue) = connect::<CopierClient>(compositor);
        let handle = queue.handle();
        let manager: ExtDataControlManagerV1 = globals
            .bind(&handle, 1..=1, ())
            .expect("ext_data_control_manager_v1");
        let seat: WlSeat = globals.bind(&handle, 1..=1, ()).expect("wl_seat");
        let device = manager.get_data_device(&seat, &handle, ());
        let read = Arc::default();
        let client = CopierClient {
            read: Arc::clone(&read),
            unended: Vec::new(),
        };
        let running = Running::spawn(connection, stream, queue, client);
        Self {
            read,
            manager,
            device,
            handle,
            running,
        }
    }

    pub fn copy(&self, text: &str) {
        self.offer(text, &["text/plain;charset=utf-8", "text/plain"], true);
    }

    /// Copies `text` marked as a password, as password managers do.
    pub fn copy_password(&self, text: &str) {
        self.offer(
            text,
            &[
                "text/plain;charset=utf-8",
                "text/plain",
                "x-kde-passwordManagerHint",
            ],
            true,
        );
    }

    /// Copies `data` offered as each of `types`, as a picture is offered
    /// as `image/png`.
    pub fn copy_as(&self, data: &str, types: &[&str]) {
        self.offer(data, types, true);
    }

    /// Copies `text`, and writes it to whoever reads it without ever
    /// closing what it writes to, as an app that hangs does.
    pub fn copy_unended(&self, text: &str) {
        self.offer(text, &["text/plain;charset=utf-8", "text/plain"], false);
    }

    /// Offers `chunk` as plain text, writing it repeatedly to whoever reads
    /// until `stop` becomes true, then closing the pipe.
    pub fn copy_streaming(&self, chunk: &str, stop: Arc<AtomicBool>) {
        self.offer_with(
            chunk,
            &["text/plain;charset=utf-8", "text/plain"],
            true,
            Some(stop),
        );
    }

    fn offer(&self, text: &str, types: &[&str], ends: bool) {
        self.offer_with(text, types, ends, None);
    }

    fn offer_with(&self, text: &str, types: &[&str], ends: bool, stop: Option<Arc<AtomicBool>>) {
        let source = self.manager.create_data_source(
            &self.handle,
            Copied {
                text: text.to_owned(),
                ends,
                stop,
            },
        );
        for text_type in types {
            source.offer((*text_type).to_owned());
        }
        self.device.set_selection(Some(&source));
        self.running.flush();
    }

    /// What of the text it copied others have read, in the order they did.
    pub fn read(&self) -> Vec<String> {
        self.read.lock().expect("what was read").clone()
    }

    #[track_caller]
    pub fn wait_read(&self, text: &str) {
        wait_until(&format!("{text:?} read from the clipboard"), || {
            self.read().iter().any(|read| read == text)
        });
    }
}

struct CopierClient {
    read: Arc<Mutex<Vec<String>>>,
    unended: Vec<std::fs::File>,
}

struct Copied {
    text: String,
    ends: bool,
    stop: Option<Arc<AtomicBool>>,
}

impl Dispatch<ExtDataControlSourceV1, Copied> for CopierClient {
    fn event(
        client: &mut Self,
        source: &ExtDataControlSourceV1,
        event: ext_data_control_source_v1::Event,
        copied: &Copied,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_data_control_source_v1::Event::Send { fd, .. } => {
                let mut written = std::fs::File::from(fd);
                if let Some(stop) = &copied.stop {
                    let _ = rustix::pipe::fcntl_setpipe_size(&written, 512 * 1024);
                    let bytes = Arc::new(copied.text.as_bytes().to_vec());
                    if let Ok(mut extra) = written.try_clone() {
                        let bytes = Arc::clone(&bytes);
                        let stop = Arc::clone(stop);
                        std::thread::spawn(move || {
                            while !stop.load(Ordering::Relaxed) {
                                if extra.write_all(&bytes).is_err() {
                                    break;
                                }
                            }
                        });
                    }
                    let stop = Arc::clone(stop);
                    let read = Arc::clone(&client.read);
                    std::thread::spawn(move || {
                        let mut chunks = 0usize;
                        while !stop.load(Ordering::Relaxed) {
                            if written.write_all(&bytes).is_err() {
                                break;
                            }
                            chunks += 1;
                            if chunks == 1 {
                                read.lock()
                                    .expect("what was read")
                                    .push("streaming".to_owned());
                            }
                        }
                    });
                } else {
                    let _ = written.write_all(copied.text.as_bytes());
                    if !copied.ends {
                        client.unended.push(written);
                    }
                    client
                        .read
                        .lock()
                        .expect("what was read")
                        .push(copied.text.clone());
                }
            }
            ext_data_control_source_v1::Event::Cancelled => source.destroy(),
            _ => {}
        }
    }
}

impl Dispatch<ExtDataControlDeviceV1, ()> for CopierClient {
    fn event(
        _: &mut Self,
        _: &ExtDataControlDeviceV1,
        _: ext_data_control_device_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }

    wayland_client::event_created_child!(CopierClient, ExtDataControlDeviceV1, [
        ext_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (ExtDataControlOfferV1, ()),
    ]);
}

/// An app reading what is on the clipboard as text each time it changes.
pub struct Paster {
    pasted: Arc<Mutex<Vec<String>>>,
    _running: Running,
}

impl Paster {
    pub fn new(compositor: &Compositor) -> Self {
        let (connection, stream, globals, queue) = connect::<PasterClient>(compositor);
        let handle = queue.handle();
        let manager: ExtDataControlManagerV1 = globals
            .bind(&handle, 1..=1, ())
            .expect("ext_data_control_manager_v1");
        let seat: WlSeat = globals.bind(&handle, 1..=1, ()).expect("wl_seat");
        manager.get_data_device(&seat, &handle, ());
        let pasted = Arc::default();
        let client = PasterClient {
            pasted: Arc::clone(&pasted),
        };
        let running = Running::spawn(connection, stream, queue, client);
        running.flush();
        Self {
            pasted,
            _running: running,
        }
    }

    /// What the clipboard held, each time it changed, in order.
    pub fn pasted(&self) -> Vec<String> {
        self.pasted.lock().expect("what was pasted").clone()
    }

    #[track_caller]
    pub fn wait_pasted(&self, pasted: &[&str]) {
        wait_until(&format!("{pasted:?} on the clipboard"), || {
            self.pasted() == pasted
        });
    }
}

struct PasterClient {
    pasted: Arc<Mutex<Vec<String>>>,
}

impl Dispatch<ExtDataControlDeviceV1, ()> for PasterClient {
    fn event(
        client: &mut Self,
        _: &ExtDataControlDeviceV1,
        event: ext_data_control_device_v1::Event,
        (): &(),
        connection: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let ext_data_control_device_v1::Event::Selection { id: Some(offer) } = event else {
            return;
        };
        let (mut reader, writer) = std::io::pipe().expect("a pipe");
        offer.receive("text/plain;charset=utf-8".to_owned(), writer.as_fd());
        connection.flush().expect("the receive sent");
        drop(writer);
        let mut text = String::new();
        reader.read_to_string(&mut text).expect("what was pasted");
        client.pasted.lock().expect("what was pasted").push(text);
        offer.destroy();
    }

    wayland_client::event_created_child!(PasterClient, ExtDataControlDeviceV1, [
        ext_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (ExtDataControlOfferV1, ()),
    ]);
}

/// An input method, as one typing a script a keyboard has no keys for: told
/// of the text field in use, and composing text in it.
pub struct InputMethod {
    method: ZwpInputMethodV2,
    heard: Arc<Mutex<Composer>>,
    running: Running,
}

/// What an input method was told of the text field in use: the text round
/// its caret, with the caret and the selection's start in it, and its
/// purpose.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TextField {
    pub surrounding: Option<(String, u32, u32)>,
    pub purpose: Option<ContentPurpose>,
}

#[derive(Debug, Default)]
struct Composer {
    field: Option<TextField>,
    pending: Option<TextField>,
    done: u32,
}

impl InputMethod {
    pub fn new(compositor: &Compositor) -> Self {
        let (connection, stream, globals, queue) = connect::<InputMethodClient>(compositor);
        let handle = queue.handle();
        let seat: WlSeat = globals.bind(&handle, 1..=1, ()).expect("wl_seat");
        let manager: ZwpInputMethodManagerV2 = globals
            .bind(&handle, 1..=1, ())
            .expect("zwp_input_method_manager_v2");
        let method = manager.get_input_method(&seat, &handle, ());
        let heard = Arc::default();
        let client = InputMethodClient {
            heard: Arc::clone(&heard),
        };
        let running = Running::spawn(connection, stream, queue, client);
        running.flush();
        Self {
            method,
            heard,
            running,
        }
    }

    /// The text field in use, if any.
    pub fn field(&self) -> Option<TextField> {
        self.heard.lock().expect("what was heard").field.clone()
    }

    /// Types `text` into the text field in use.
    pub fn type_text(&self, text: &str) {
        self.method.commit_string(text.to_owned());
        self.commit();
    }

    /// Shows `text` composed in the text field in use, the caret at its
    /// end.
    pub fn compose(&self, text: &str) {
        let end = i32::try_from(text.len()).expect("a short text");
        self.method.set_preedit_string(text.to_owned(), end, end);
        self.commit();
    }

    /// Takes `before` bytes before the caret and `after` after it out of
    /// the text field in use.
    pub fn delete(&self, before: u32, after: u32) {
        self.method.delete_surrounding_text(before, after);
        self.commit();
    }

    fn commit(&self) {
        let done = self.heard.lock().expect("what was heard").done;
        self.method.commit(done);
        self.running.flush();
    }
}

struct InputMethodClient {
    heard: Arc<Mutex<Composer>>,
}

impl Dispatch<ZwpInputMethodV2, ()> for InputMethodClient {
    fn event(
        client: &mut Self,
        _: &ZwpInputMethodV2,
        event: zwp_input_method_v2::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let mut heard = client.heard.lock().expect("what was heard");
        match event {
            zwp_input_method_v2::Event::Activate => heard.pending = Some(TextField::default()),
            zwp_input_method_v2::Event::Deactivate => heard.pending = None,
            zwp_input_method_v2::Event::SurroundingText {
                text,
                cursor,
                anchor,
            } => {
                if let Some(field) = &mut heard.pending {
                    field.surrounding = Some((text, cursor, anchor));
                }
            }
            zwp_input_method_v2::Event::ContentType { purpose, .. } => {
                if let Some(field) = &mut heard.pending {
                    field.purpose = purpose.into_result().ok();
                }
            }
            zwp_input_method_v2::Event::Done => {
                heard.done += 1;
                let heard = &mut *heard;
                heard.field.clone_from(&heard.pending);
            }
            zwp_input_method_v2::Event::Unavailable => panic!("another input method is in use"),
            _ => {}
        }
    }
}

macro_rules! ignore_events {
    ($client:ty: $($proxy:ty),+) => {
        $(
            impl Dispatch<$proxy, ()> for $client {
                fn event(
                    _: &mut Self,
                    _: &$proxy,
                    _: <$proxy as wayland_client::Proxy>::Event,
                    (): &(),
                    _: &Connection,
                    _: &QueueHandle<Self>,
                ) {
                }
            }
        )+
    };
}

ignore_events!(WindowClient: WlCompositor, WlSurface, WlShm, WlShmPool, ZwpIdleInhibitManagerV1, ZwpIdleInhibitorV1, XdgToplevelIconManagerV1, XdgToplevelIconV1, XdgSystemBellV1, XdgActivationV1);
ignore_events!(LockerClient: WlCompositor, WlSurface, WlShm, WlShmPool, WlOutput, ExtSessionLockManagerV1);
ignore_events!(KeysClient: WlCompositor, WlSurface, WlShm, WlShmPool, ZwlrLayerShellV1);
ignore_events!(CopierClient: ExtDataControlManagerV1, ExtDataControlOfferV1, WlSeat);
ignore_events!(InputMethodClient: WlSeat, ZwpInputMethodManagerV2);
ignore_events!(PasterClient: ExtDataControlManagerV1, ExtDataControlOfferV1, WlSeat);

impl Dispatch<WlBuffer, ()> for WindowClient {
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

impl Dispatch<WlBuffer, ()> for LockerClient {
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

impl Dispatch<WlRegistry, GlobalListContents> for WindowClient {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wayland_client::protocol::wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for LockerClient {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wayland_client::protocol::wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlBuffer, ()> for KeysClient {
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

impl Dispatch<WlRegistry, GlobalListContents> for KeysClient {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wayland_client::protocol::wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for CopierClient {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wayland_client::protocol::wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for InputMethodClient {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wayland_client::protocol::wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for PasterClient {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wayland_client::protocol::wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

wayland_client::delegate_noop!(WindowClient: ignore ZwpPointerConstraintsV1);
wayland_client::delegate_noop!(WindowClient: ignore ZwpLockedPointerV1);
wayland_client::delegate_noop!(WindowClient: ignore ZwpRelativePointerManagerV1);
