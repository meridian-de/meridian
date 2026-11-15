//! Meridian started in-process for a test, and what tests ask of it.

#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]
#![allow(
    dead_code,
    unused_imports,
    reason = "each test binary uses its own part of the support code"
)]

pub mod alpha;
pub mod blur;
pub mod bus;
pub mod canvas;
pub mod capture;
pub mod clipboard;
pub mod color;
pub mod content;
pub mod displays;
pub mod dmabuf;
pub mod dnd;
pub mod eis;
pub mod fractional;
pub mod frames;
pub mod gamma;
pub mod handoff;
pub mod haptics;
pub mod hdr;
pub mod heard;
pub mod idle;
pub mod input_capture;
pub mod input_method;
pub mod layer_shell;
pub mod layout;
pub mod locker;
pub mod pacing;
pub mod pixel;
pub mod screencopy;
pub mod shm;
pub mod shortcuts;
pub mod solid;
pub mod stream_workspace;
pub mod subsurfaces;
pub mod syncobj;
pub mod toplevels;
pub mod turns;
pub mod viewport;
pub mod virtual_input;
pub mod wl_outputs;
pub mod workspaces;
pub mod xdg;
pub mod xdnd;

use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    process::Command,
    sync::{OnceLock, mpsc},
    thread,
    time::Duration,
};

use meridian::geometry::Size;
use meridian::{
    Config, Instance, WindowId,
    control::{
        Image, KeyAction, OutputInfo, PointerAction, Request, Response, Shot, Switch, WindowInfo,
    },
    settings::Desktop,
};

pub use self::{
    heard::Heard,
    solid::{Decorations, Solid},
};

pub const BACKGROUND: [u8; 3] = [0xD0, 0xD0, 0xD0];
pub const RED: [u8; 3] = [0xFF, 0x00, 0x00];
pub const BLUE: [u8; 3] = [0x00, 0x00, 0xFF];
pub const SIZE: (i32, i32) = (960, 640);
pub const BTN_LEFT: u32 = 0x110;
/// Longer than any test takes: past it, a test is taken to hang, and the
/// whole test binary aborts instead of hanging indefinitely.
const HANG: Duration = Duration::from_mins(2);

pub struct Session {
    instance: Instance,
    desktop: RefCell<Desktop>,
    pub size: (i32, i32),
    _watchdog: Watchdog,
}

/// Stops the test binary when the test that made it hangs.
struct Watchdog(mpsc::Sender<()>);

impl Watchdog {
    fn start() -> Self {
        let test = thread::current().name().unwrap_or("a test").to_owned();
        let (done, finished) = mpsc::channel::<()>();
        thread::spawn(move || {
            if finished.recv_timeout(HANG) == Err(mpsc::RecvTimeoutError::Timeout) {
                eprintln!("{test} still running after {HANG:?}, stopping");
                std::process::abort();
            }
        });
        Self(done)
    }
}

impl Session {
    /// One output, a flat background, and no animations.
    pub fn start() -> Self {
        Self::configured(|_| {})
    }

    /// As [`Session::start`], with windows maximized against the screen's
    /// edges without outer tile gaps, unlike when
    /// windows tile at the edges.
    pub fn maximizing() -> Self {
        Self::configured(|config| config.desktop.behaviour.edge_tiling = false)
    }

    /// Starts from what [`Session::start`] does, changed.
    pub fn configured(change: impl FnOnce(&mut Config)) -> Self {
        let background = f32::from(BACKGROUND[0]) / 255.0;
        let mut config = Config {
            output_size: Some(Size::from(SIZE)),
            ..Config::default()
        };
        config.desktop.look.wallpaper.primary = [background, background, background, 1.0];
        // Titles in the tests' own font, which the stored pictures were drawn
        // in, avoiding variance from the host's default sans-serif.
        meridian_testing::register_font();
        config.desktop.look.title_font =
            meridian_text::Font::HEADING.family(meridian_testing::FONT_FAMILY);
        config.desktop.animations.enabled = false;
        change(&mut config);
        let size = config.output_size.map_or(SIZE, |size| (size.w, size.h));
        let desktop = RefCell::new(config.desktop.clone());
        let instance = Instance::start(config).expect("meridian starts");
        Self {
            instance,
            desktop,
            size,
            _watchdog: Watchdog::start(),
        }
    }

    /// Still answering.
    pub fn alive(&self) -> bool {
        !matches!(
            self.instance.request(Request::Windows(None)),
            Response::Error(_)
        )
    }

    /// The answer to `request`, a refusal too.
    pub fn answer(&self, request: Request) -> Response {
        self.instance.request(request)
    }

    pub fn request(&self, request: Request) -> Response {
        let asked = format!("{request:?}");
        match self.instance.request(request) {
            Response::Error(message) => panic!("{asked}: {message}"),
            response => response,
        }
    }

    /// Asks, for the answer to come later; asked before what is asked
    /// after it.
    pub fn ask(&self, request: Request) -> std::sync::mpsc::Receiver<Response> {
        self.instance.ask(request)
    }

    pub fn subscribe(&self, kinds: &[&str]) -> std::sync::mpsc::Receiver<meridian::control::Event> {
        self.instance.subscribe(kinds)
    }

    /// A connection for a Wayland client.
    pub fn connect(&self) -> std::os::unix::net::UnixStream {
        self.instance.connect().expect("a connection to meridian")
    }

    /// Takes a connection a client made itself, as one accepted on a
    /// Wayland socket, for Meridian to know its process by.
    pub fn add_client(&self, stream: std::os::unix::net::UnixStream) {
        self.instance
            .add_client(stream)
            .expect("a connection to meridian");
    }

    pub fn open(&self, solid: Solid) -> solid::Running {
        solid.run(self.connect())
    }

    /// Opens a window and waits until it is drawn and settled.
    pub fn open_window(&self, solid: Solid) -> (solid::Running, WindowInfo) {
        let app_id = solid.app_id.clone();
        let running = self.open(solid);
        let window = self.wait_window(&app_id);
        self.settle();
        (running, window)
    }

    pub fn wait_window(&self, pattern: &str) -> WindowInfo {
        match self.request(Request::WaitWindow {
            pattern: pattern.to_owned(),
            timeout: Duration::from_secs(10),
        }) {
            Response::Window(window) => window,
            other => panic!("waiting for {pattern}: {other:?}"),
        }
    }

    pub fn windows(&self) -> Vec<WindowInfo> {
        match self.request(Request::Windows(None)) {
            Response::Windows(windows) => windows,
            other => panic!("windows: {other:?}"),
        }
    }

    pub fn window(&self, id: WindowId) -> WindowInfo {
        self.windows()
            .into_iter()
            .find(|window| window.id == id)
            .unwrap_or_else(|| panic!("window {id} is gone"))
    }

    pub fn outputs(&self) -> Vec<OutputInfo> {
        match self.request(Request::Outputs) {
            Response::Outputs(outputs) => outputs,
            other => panic!("outputs: {other:?}"),
        }
    }

    pub fn wait_count(&self, count: usize) {
        wait_until(
            || self.windows().len() == count,
            &format!("{count} windows"),
        );
    }

    /// The X11 display it runs, as `DISPLAY` names it.
    pub fn x11_display(&self) -> Option<&str> {
        self.instance.x11_display()
    }

    /// Waits out client commits, and the frame they are drawn in.
    pub fn settle(&self) {
        self.request(Request::WaitIdle {
            timeout: Duration::from_secs(10),
        });
    }

    pub fn screenshot(&self) -> Image {
        self.shot(Shot::Screen)
    }

    /// A screenshot, or why there is none.
    pub fn try_shot(&self, shot: Shot) -> Result<Image, String> {
        match self.instance.request(Request::Screenshot(shot)) {
            Response::Screenshot { image, .. } => Ok(image),
            Response::Error(message) => Err(message),
            other => panic!("screenshot: {other:?}"),
        }
    }

    pub fn output(&self, name: &str) -> OutputInfo {
        self.outputs()
            .into_iter()
            .find(|output| output.name == name)
            .unwrap_or_else(|| panic!("no output {name}"))
    }

    pub fn shot(&self, shot: Shot) -> Image {
        match self.request(Request::Screenshot(shot)) {
            Response::Screenshot { image, .. } => image,
            other => panic!("screenshot: {other:?}"),
        }
    }

    pub fn click(&self, x: i32, y: i32) {
        self.request(Request::Pointer(PointerAction::MoveTo {
            x: f64::from(x),
            y: f64::from(y),
        }));
        self.request(Request::Pointer(PointerAction::Press(BTN_LEFT)));
        self.request(Request::Pointer(PointerAction::Release(BTN_LEFT)));
    }

    /// Presses the left button at one point, and lets go at another.
    pub fn drag(&self, (x, y): (i32, i32), (to_x, to_y): (i32, i32)) {
        let to = |x: i32, y: i32| {
            Request::Pointer(PointerAction::MoveTo {
                x: f64::from(x),
                y: f64::from(y),
            })
        };
        self.request(to(x, y));
        self.request(Request::Pointer(PointerAction::Press(BTN_LEFT)));
        self.request(to(i32::midpoint(x, to_x), i32::midpoint(y, to_y)));
        self.request(to(to_x, to_y));
        self.request(Request::Pointer(PointerAction::Release(BTN_LEFT)));
    }

    pub fn key(&self, keysym: &str, action: KeyAction) {
        self.request(Request::Key {
            keysym: keysym.to_owned(),
            action,
        });
    }

    /// Presses the keys in turn, then lets them go the other way round.
    pub fn chord(&self, keysyms: &[&str]) {
        for keysym in keysyms {
            self.key(keysym, KeyAction::Press);
        }
        for keysym in keysyms.iter().rev() {
            self.key(keysym, KeyAction::Release);
        }
    }

    pub fn type_text(&self, text: &str) {
        self.request(Request::Type(text.to_owned()));
    }

    pub fn change_settings(&self, change: impl FnOnce(&mut Desktop)) {
        let mut desktop = self.desktop.borrow().clone();
        change(&mut desktop);
        self.desktop.replace(desktop.clone());
        self.instance.change_settings(desktop);
    }

    pub fn move_window(&self, id: WindowId, x: i32, y: i32) {
        self.request(Request::Move { window: id, x, y });
    }

    pub fn focus(&self, id: WindowId) {
        self.request(Request::Focus(id));
    }

    pub fn maximize(&self, id: WindowId, switch: Switch) {
        self.request(Request::Maximize(id, switch));
    }

    pub fn minimize(&self, id: WindowId, switch: Switch) {
        self.request(Request::Minimize(id, switch));
    }

    pub fn fullscreen(&self, id: WindowId, switch: Switch) {
        self.request(Request::Fullscreen(id, switch));
    }
}

/// Meridian's settings schemas, compiled once for all tests.
pub fn compiled_schemas() -> PathBuf {
    static COMPILED: OnceLock<PathBuf> = OnceLock::new();
    COMPILED
        .get_or_init(|| {
            let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("schemas");
            std::fs::create_dir_all(&target).expect("a directory for the schemas");
            let sources = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data");
            let status = Command::new("glib-compile-schemas")
                .arg("--targetdir")
                .arg(&target)
                .arg(&sources)
                .status()
                .expect("glib-compile-schemas runs");
            assert!(status.success(), "the schemas did not compile");
            target
        })
        .clone()
}

pub fn wait_until(mut condition: impl FnMut() -> bool, what: &str) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !condition() {
        assert!(std::time::Instant::now() < deadline, "never got {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Whether two colors are within a few steps of each other on every channel.
pub fn close_to(color: [u8; 3], expected: [u8; 3]) -> bool {
    color.iter().zip(expected).all(|(&a, b)| a.abs_diff(b) <= 6)
}

#[track_caller]
pub fn assert_color(image: &Image, (x, y): (i32, i32), expected: [u8; 3]) {
    let color = image.pixel(x, y);
    assert!(
        close_to(color, expected),
        "({x}, {y}) is {color:02x?}, not {expected:02x?}"
    );
}

pub fn frame(window: &WindowInfo) -> (i32, i32, i32, i32) {
    (window.x, window.y, window.width, window.height)
}

/// Writes a PNG of straight RGBA pixels.
pub fn write_png(path: &Path, width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 4]) {
    let file = std::fs::File::create(path).expect("a file for the picture");
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let pixels: Vec<u8> = (0..height)
        .flat_map(|y| (0..width).map(move |x| (x, y)))
        .flat_map(|(x, y)| pixel(x, y))
        .collect();
    encoder
        .write_header()
        .and_then(|mut writer| writer.write_image_data(&pixels))
        .expect("the picture written");
}
