use std::{os::unix::net::UnixStream, time::Duration};

use meridian::{
    Config, Instance, WindowId,
    control::{
        Fake, Image, KeyAction, LayerInfo, LayoutSwitch, OutputInfo, PointerAction, Request,
        Response, Shot, Switch, TouchAction, WindowInfo, WorkspaceTarget,
    },
};

use crate::PATIENCE;

const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;
const BTN_MIDDLE: u32 = 0x112;

/// Where a finger starts, and where it ends.
pub type Path = ((i32, i32), (i32, i32));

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

    /// The keyboard's layouts, and the number of the one in use, from 1;
    /// switched first to the one numbered `switch`, when given.
    pub fn keyboard_layouts(&self, switch: Option<usize>) -> (Vec<String>, usize) {
        match self.request(Request::KeyboardLayouts(switch.map(LayoutSwitch::Number))) {
            Response::KeyboardLayouts { names, active, .. } => (names, active),
            other => panic!("not the keyboard layouts: {other:?}"),
        }
    }

    /// The X11 display it holds, as `DISPLAY` names it.
    pub fn x11_display(&self) -> Option<&str> {
        self.instance.x11_display()
    }

    pub fn x11_authority(&self) -> Option<&std::path::Path> {
        self.instance.x11_authority()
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

    /// Tells it to quit, as `meridian quit` does: it stops, and its
    /// clients' connections close.
    pub fn quit(&self) {
        self.request(Request::Quit);
    }

    /// Whether it stopped, as it does when told to quit.
    pub fn stopped(&self) -> bool {
        matches!(
            self.instance.request(Request::Windows(None)),
            Response::Error(_)
        )
    }

    pub fn windows(&self) -> Vec<WindowInfo> {
        match self.request(Request::Windows(None)) {
            Response::Windows(windows) => windows,
            other => panic!("windows: {other:?}"),
        }
    }

    pub fn layers(&self) -> Vec<LayerInfo> {
        match self.request(Request::Layers) {
            Response::Layers(layers) => layers,
            other => panic!("layers: {other:?}"),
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

    /// Plugs in a display named `name`.
    pub fn plug(&self, name: &str) -> OutputInfo {
        match self.request(Request::Plug {
            name: Some(name.to_owned()),
            mode: None,
        }) {
            Response::Output(output) => output,
            other => panic!("plug: {other:?}"),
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

    pub fn window(&self, id: WindowId) -> WindowInfo {
        self.windows()
            .into_iter()
            .find(|window| window.id == id)
            .unwrap_or_else(|| panic!("no window {id:?}"))
    }

    /// Moves a window's frame to `x`, `y`.
    pub fn move_window(&self, window: WindowId, x: i32, y: i32) {
        self.request(Request::Move { window, x, y });
    }

    /// Resizes a window's frame, titlebar included.
    pub fn resize_window(&self, window: WindowId, width: i32, height: i32) {
        self.request(Request::Resize {
            window,
            width,
            height,
        });
    }

    pub fn focus(&self, window: WindowId) {
        self.request(Request::Focus(window));
    }

    pub fn minimize(&self, window: WindowId, minimized: bool) {
        self.request(Request::Minimize(window, switch(minimized)));
    }

    pub fn maximize(&self, window: WindowId, maximized: bool) {
        self.request(Request::Maximize(window, switch(maximized)));
    }

    pub fn fullscreen(&self, window: WindowId, fullscreen: bool) {
        self.request(Request::Fullscreen(window, switch(fullscreen)));
    }

    /// Asks the window to close, as its close button would.
    pub fn close(&self, window: WindowId) {
        self.request(Request::Close(window));
    }

    /// How many workspaces there are.
    pub fn workspaces(&self) -> usize {
        match self.request(Request::Workspaces(None)) {
            Response::Workspaces { count, .. } => count,
            other => panic!("workspaces: {other:?}"),
        }
    }

    /// The number of the workspace shown on the display the pointer is on,
    /// counted from 1.
    pub fn shown_workspace(&self) -> usize {
        match self.request(Request::Workspaces(None)) {
            Response::Workspaces { active, .. } => active,
            other => panic!("workspaces: {other:?}"),
        }
    }

    /// Shows the workspace of `number`, counted from 1, on the display the
    /// pointer is on.
    pub fn show_workspace(&self, number: usize) {
        self.request(Request::Workspaces(Some(number)));
    }

    /// Takes a window to the workspace of `number` on its display, counted
    /// from 1.
    pub fn move_to_workspace(&self, window: WindowId, number: usize) {
        self.request(Request::MoveToWorkspace {
            window,
            workspace: WorkspaceTarget::Number(number),
        });
    }

    /// Whether the overview is open.
    pub fn overview_shown(&self) -> bool {
        match self.request(Request::Overview(None)) {
            Response::Overview { active, .. } => active,
            other => panic!("overview: {other:?}"),
        }
    }

    /// Takes a device as there, or gone.
    pub fn fake(&self, fake: Fake) {
        self.request(Request::Fake(fake));
    }

    /// What a faked vibration motor was made to feel since asked last.
    pub fn felt(&self) -> Vec<String> {
        match self.request(Request::Felt) {
            Response::Felt(felt) => felt,
            other => panic!("felt: {other:?}"),
        }
    }

    /// Whether the on-screen keyboard is up, brought up or sent down
    /// first as `switch` says.
    pub fn on_screen_keyboard(&self, switch: Option<Switch>) -> bool {
        match self.request(Request::OnScreenKeyboard(switch)) {
            Response::OnScreenKeyboard { shown } => shown,
            other => panic!("on-screen keyboard: {other:?}"),
        }
    }

    /// How many frames drew something changed over the last second.
    pub fn frames_drawn(&self) -> usize {
        match self.request(Request::Performance) {
            Response::Performance(numbers) => numbers.frames,
            other => panic!("frame numbers: {other:?}"),
        }
    }

    /// Waits out client commits, and the frame they are drawn in.
    pub fn settle(&self) {
        self.request(Request::WaitIdle {
            timeout: Duration::from_secs(10),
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

    /// Presses the keys in order, then lets go of them in reverse.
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

    pub fn move_pointer(&self, x: i32, y: i32) {
        self.request(Request::Pointer(PointerAction::MoveTo {
            x: f64::from(x),
            y: f64::from(y),
        }));
    }

    /// Moves the pointer by a relative delta like a physical mouse.
    pub fn move_pointer_by(&self, dx: f64, dy: f64) {
        self.request(Request::Pointer(PointerAction::MoveBy { dx, dy }));
    }

    pub fn click(&self, x: i32, y: i32) {
        self.click_with(BTN_LEFT, x, y);
    }

    pub fn right_click(&self, x: i32, y: i32) {
        self.click_with(BTN_RIGHT, x, y);
    }

    pub fn middle_click(&self, x: i32, y: i32) {
        self.click_with(BTN_MIDDLE, x, y);
    }

    fn click_with(&self, button: u32, x: i32, y: i32) {
        self.move_pointer(x, y);
        self.request(Request::Pointer(PointerAction::Press(button)));
        self.request(Request::Pointer(PointerAction::Release(button)));
    }

    /// Turns the wheel where the pointer is, by `dx` and `dy` notches.
    pub fn scroll(&self, dx: f64, dy: f64) {
        self.request(Request::Pointer(PointerAction::Scroll { dx, dy }));
    }

    /// Drags with the left button held, in steps a gesture follows.
    pub fn drag(&self, from: (i32, i32), to: (i32, i32)) {
        self.hold_dragged(from, to);
        self.release();
    }

    /// Presses the left button at `x`, `y` and holds it there.
    pub fn press(&self, x: i32, y: i32) {
        self.move_pointer(x, y);
        self.request(Request::Pointer(PointerAction::Press(BTN_LEFT)));
    }

    pub fn touch(&self, action: TouchAction) {
        self.request(Request::Touch(action));
    }

    /// A finger down at a point and lifted.
    pub fn tap_touch(&self, x: i32, y: i32) {
        self.touch(TouchAction::Down {
            finger: 0,
            x: f64::from(x),
            y: f64::from(y),
        });
        self.touch(TouchAction::Up { finger: 0 });
    }

    /// Fingers down together, each moved in steps from where it starts to
    /// where it ends, and lifted unless `held`.
    pub fn touch_drag(&self, fingers: &[Path], held: bool) {
        const STEPS: i32 = 10;
        let at = |(from, to): Path, step: i32| {
            (
                f64::from(from.0 + (to.0 - from.0) * step / STEPS),
                f64::from(from.1 + (to.1 - from.1) * step / STEPS),
            )
        };
        for (finger, &path) in (0..).zip(fingers) {
            let (x, y) = at(path, 0);
            self.touch(TouchAction::Down { finger, x, y });
        }
        for step in 1..=STEPS {
            for (finger, &path) in (0..).zip(fingers) {
                let (x, y) = at(path, step);
                self.touch(TouchAction::Move { finger, x, y });
            }
            self.settle();
        }
        if !held {
            for finger in (0..).take(fingers.len()) {
                self.touch(TouchAction::Up { finger });
            }
        }
    }

    /// Drags from `from` to `to` in steps, the button still held there.
    pub fn hold_dragged(&self, from: (i32, i32), to: (i32, i32)) {
        const STEPS: i32 = 10;
        self.press(from.0, from.1);
        for step in 1..=STEPS {
            self.move_pointer(
                from.0 + (to.0 - from.0) * step / STEPS,
                from.1 + (to.1 - from.1) * step / STEPS,
            );
            self.settle();
        }
    }

    /// Lets go of the left button.
    pub fn release(&self) {
        self.request(Request::Pointer(PointerAction::Release(BTN_LEFT)));
    }

    pub fn screenshot(&self) -> Image {
        match self.request(Request::Screenshot(Shot::Screen)) {
            Response::Screenshot { image, .. } => image,
            other => panic!("screenshot: {other:?}"),
        }
    }

    /// The output named `name`.
    pub fn screenshot_of(&self, name: &str) -> Image {
        match self.request(Request::Screenshot(Shot::Output(name.to_owned()))) {
            Response::Screenshot { image, .. } => image,
            other => panic!("screenshot of {name}: {other:?}"),
        }
    }

    /// The window `id` drawn alone, whole, on nothing, and where its frame
    /// is in the picture: left, top, width and height.
    pub fn screenshot_alone(&self, id: WindowId) -> (Image, [i32; 4]) {
        match self.request(Request::Screenshot(Shot::WindowAlone(id))) {
            Response::Screenshot {
                image,
                frame: Some(frame),
            } => (image, frame),
            other => panic!("screenshot of window {id:?} alone: {other:?}"),
        }
    }

    /// The screen, or None while there is nothing to take, such as with
    /// every output off.
    pub fn try_screenshot(&self) -> Option<Image> {
        match self.instance.request(Request::Screenshot(Shot::Screen)) {
            Response::Screenshot { image, .. } => Some(image),
            _ => None,
        }
    }
}

fn switch(on: bool) -> Switch {
    if on { Switch::On } else { Switch::Off }
}
