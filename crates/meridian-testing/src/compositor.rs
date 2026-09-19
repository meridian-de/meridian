use std::{os::unix::net::UnixStream, time::Duration};

use meridian::{
    Config, Instance,
    control::{Image, KeyAction, OutputInfo, PointerAction, Request, Response, Shot, WindowInfo},
};

use crate::PATIENCE;

const BTN_LEFT: u32 = 0x110;

/// Meridian running in the test's process.
pub struct Compositor {
    instance: Instance,
}

impl Compositor {
    pub fn start(config: Config) -> Self {
        Self {
            instance: Instance::start(config).expect("meridian starts"),
        }
    }

    /// A connection for a Wayland client.
    pub fn connect(&self) -> UnixStream {
        self.instance.connect().expect("a connection to meridian")
    }

    /// Takes `stream` as a Wayland client's connection.
    pub fn add_client(&self, stream: UnixStream) {
        self.instance
            .add_client(stream)
            .expect("the connection handed to meridian");
    }

    #[track_caller]
    pub fn request(&self, request: Request) -> Response {
        let asked = format!("{request:?}");
        match self.instance.request(request) {
            Response::Error(message) => panic!("{asked}: {message}"),
            response => response,
        }
    }

    pub fn windows(&self) -> Vec<WindowInfo> {
        match self.request(Request::Windows) {
            Response::Windows(windows) => windows,
            other => panic!("windows: {other:?}"),
        }
    }

    /// The outputs, left to right.
    pub fn outputs(&self) -> Vec<OutputInfo> {
        match self.request(Request::Outputs) {
            Response::Outputs(mut outputs) => {
                outputs.sort_by_key(|output| (output.x, output.y));
                outputs
            }
            other => panic!("outputs: {other:?}"),
        }
    }

    pub fn output(&self, name: &str) -> OutputInfo {
        self.outputs()
            .into_iter()
            .find(|output| output.name == name)
            .unwrap_or_else(|| panic!("no output {name}"))
    }

    /// Waits for a window whose title or app id matches `pattern`.
    pub fn wait_window(&self, pattern: &str) -> WindowInfo {
        match self.request(Request::WaitWindow {
            pattern: pattern.to_owned(),
            timeout: PATIENCE,
        }) {
            Response::Window(window) => window,
            other => panic!("waiting for {pattern}: {other:?}"),
        }
    }

    /// Waits out client commits, and the frame they are drawn in.
    pub fn settle(&self) {
        self.request(Request::WaitIdle {
            timeout: Duration::from_secs(3),
        });
    }

    pub fn key(&self, keysym: &str, action: KeyAction) {
        self.request(Request::Key {
            keysym: keysym.to_owned(),
            action,
        });
    }

    pub fn tap(&self, keysym: &str) {
        self.key(keysym, KeyAction::Tap);
    }

    pub fn type_text(&self, text: &str) {
        self.request(Request::Type(text.to_owned()));
    }

    pub fn move_pointer(&self, x: i32, y: i32) {
        self.request(Request::Pointer(PointerAction::MoveTo {
            x: f64::from(x),
            y: f64::from(y),
        }));
    }

    pub fn click(&self, x: i32, y: i32) {
        self.move_pointer(x, y);
        self.request(Request::Pointer(PointerAction::Press(BTN_LEFT)));
        self.request(Request::Pointer(PointerAction::Release(BTN_LEFT)));
    }

    pub fn screenshot(&self) -> Image {
        match self.request(Request::Screenshot(Shot::Screen)) {
            Response::Screenshot(image) => image,
            other => panic!("screenshot: {other:?}"),
        }
    }

    /// The screen, or None while there is nothing to take, such as with
    /// every output off.
    pub fn try_screenshot(&self) -> Option<Image> {
        match self.instance.request(Request::Screenshot(Shot::Screen)) {
            Response::Screenshot(image) => Some(image),
            _ => None,
        }
    }
}
