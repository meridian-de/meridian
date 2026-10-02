//! What can be asked of a running compositor, over its control socket or
//! from the process embedding it.

mod socket;
pub(crate) mod text;

use std::time::Duration;

use serde::{Deserialize, Serialize};

pub(crate) use self::socket::ControlSocket;
use crate::window::WindowId;

#[derive(Debug, Clone, PartialEq)]
pub enum Request {
    Windows,
    Outputs,
    Focus(WindowId),
    Close(WindowId),
    Maximize(WindowId, Switch),
    Minimize(WindowId, Switch),
    Fullscreen(WindowId, Switch),
    /// Keeps a window over those that are not.
    Above(WindowId, Switch),
    /// Shows a window on every workspace.
    Sticky(WindowId, Switch),
    /// Puts the frame's top left corner here.
    Move {
        window: WindowId,
        x: i32,
        y: i32,
    },
    /// The frame's size, titlebar included.
    Resize {
        window: WindowId,
        width: i32,
        height: i32,
    },
    Screenshot(Shot),
    Pointer(PointerAction),
    /// A drawing tablet's pen.
    Pen(PenAction),
    /// Which app is prioritized for CPU time and for graphics memory.
    Priority,
    /// A key, found by its keysym in the keymap, with Shift when it is on the
    /// shifted level.
    Key {
        keysym: String,
        action: KeyAction,
    },
    /// Each character as a key tapped.
    Type(String),
    /// Opens or closes the overview, if asked, and answers with where it has
    /// the windows.
    Overview(Option<Switch>),
    /// What the shell tells of the search it shows over the overview.
    OverviewSearch(SearchSignal),
    /// Shows the workspace of this number, counted from 1, if one is given,
    /// and answers with how many there are and which is shown.
    Workspaces(Option<usize>),
    /// Takes a window, with its dialogs, to the workspace of this number,
    /// which is shown.
    MoveToWorkspace {
        window: WindowId,
        workspace: usize,
    },
    /// Answers with the first mapped window, with a size, whose app id or
    /// title contains the pattern.
    WaitWindow {
        pattern: String,
        timeout: Duration,
    },
    /// Answers once clients have stopped committing for a while.
    WaitIdle {
        timeout: Duration,
    },
    /// A new output, as a display plugged in; only a headless session has
    /// them to give.
    Plug,
    /// Takes an output away, as unplugging its display does.
    Unplug(String),
    Quit,
    /// Every layer surface: panels, docks, wallpapers and the like.
    Layers,
    /// Switches the keyboard layout, if asked, and answers with the
    /// layouts and the number of the active one.
    KeyboardLayouts(Option<LayoutSwitch>),
    /// Answers with the color of the pixel clicked next.
    PickColor,
    /// How far up from the bottom of its output the dock's plate reaches at
    /// rest, in logical pixels, headroom for magnified icons left out; 0
    /// when the dock is gone. The overview leaves room for it.
    DockReach(i32),
}

/// Which keyboard layout to switch to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutSwitch {
    Next,
    Previous,
    /// Counted from 1.
    Number(usize),
}

/// How the search over the overview stands, as the shell has it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchSignal {
    /// It has text, so results show in place of the windows.
    Filled,
    /// Its text is gone and its field with it, so the windows show again.
    Emptied,
    /// The field is gone.
    Ended,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Switch {
    On,
    Off,
    Toggle,
}

impl Switch {
    pub fn apply(self, current: bool) -> bool {
        match self {
            Self::On => true,
            Self::Off => false,
            Self::Toggle => !current,
        }
    }
}

/// What a screenshot shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Shot {
    /// The first output.
    Screen,
    Output(String),
    /// The window's frame on the output under its middle.
    Window(WindowId),
    /// The window at a point of the layout, alone, with its shadow, on
    /// nothing.
    WindowAt(i32, i32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyAction {
    Press,
    Release,
    /// Pressed and released.
    Tap,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PenAction {
    /// Brought near the tablet, over this point.
    Near {
        x: f64,
        y: f64,
    },
    MoveTo {
        x: f64,
        y: f64,
        pressure: f64,
    },
    /// Its tip down on the tablet, or lifted.
    Tip(bool),
    Button {
        button: u32,
        pressed: bool,
    },
    /// Taken away from the tablet.
    Away,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PointerAction {
    MoveTo {
        x: f64,
        y: f64,
    },
    /// As a mouse moves it: kept within the outputs, pushing on where it
    /// cannot go.
    MoveBy {
        dx: f64,
        dy: f64,
    },
    Press(u32),
    Release(u32),
    Scroll {
        dx: f64,
        dy: f64,
    },
    /// A whole swipe on a touchpad, the fingers moving together by this
    /// much.
    Swipe {
        fingers: u32,
        dx: f64,
        dy: f64,
    },
    /// Fingers on a touchpad taking hold of a swipe, moving it, and letting
    /// go of it, as they do apart.
    SwipeBegin {
        fingers: u32,
    },
    SwipeBy {
        dx: f64,
        dy: f64,
    },
    SwipeEnd {
        cancelled: bool,
    },
    /// Two fingers on a touchpad scrolling by this much, and lifted again.
    ScrollFingers {
        dx: f64,
        dy: f64,
    },
    ScrollLifted,
    /// A whole pinch on a touchpad, spreading the fingers to `scale` and
    /// turning them by `rotation` degrees clockwise.
    Pinch {
        fingers: u32,
        scale: f64,
        rotation: f64,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Response {
    Done,
    Windows(Vec<WindowInfo>),
    Window(WindowInfo),
    Outputs(Vec<OutputInfo>),
    Output(OutputInfo),
    Screenshot(Image),
    Overview {
        active: bool,
        selected: Option<WindowId>,
        /// Where each window is laid out, without the selected one's lift.
        places: Vec<Place>,
    },
    Priority {
        cpu: Prioritized,
        vram: Prioritized,
    },
    /// How many workspaces there are, and the number of the one shown.
    Workspaces {
        count: usize,
        active: usize,
    },
    Layers(Vec<LayerInfo>),
    /// The layouts' names, and the number of the active one.
    KeyboardLayouts {
        names: Vec<String>,
        active: usize,
    },
    /// Red, green and blue.
    Color([u8; 3]),
    Error(String),
}

impl Response {
    pub(crate) fn error(message: impl Into<String>) -> Self {
        Self::Error(message.into())
    }
}

/// Something that happened, told to whoever subscribed.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "event", rename_all = "lowercase")]
pub enum Event {
    Window {
        change: WindowChange,
        window: Box<WindowInfo>,
    },
    /// The keyboard's layouts, or the one in use, changed; the active one
    /// is counted from 1.
    #[serde(rename = "keyboard-layout")]
    KeyboardLayout { layouts: Vec<String>, active: usize },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum WindowChange {
    Open,
    Close,
    Focus,
    Title,
}

pub(crate) struct Subscriber(Box<dyn FnMut(&Event) -> bool>);

impl Subscriber {
    pub fn new(tell: impl FnMut(&Event) -> bool + 'static) -> Self {
        Self(Box::new(tell))
    }

    pub fn tell(&mut self, event: &Event) -> bool {
        (self.0)(event)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sandbox {
    pub engine: Option<String>,
    pub app_id: Option<String>,
    pub instance_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    pub id: WindowId,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Place {
    pub fn center(&self) -> (i32, i32) {
        (self.x + self.width / 2, self.y + self.height / 2)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowInfo {
    pub id: WindowId,
    pub app_id: String,
    pub title: String,
    /// What the app calls the window, which stays as its title changes.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tag: String,
    pub pid: i32,
    pub focused: bool,
    pub minimized: bool,
    pub maximized: bool,
    pub fullscreen: bool,
    /// What it says it shows: none, photo, video or game.
    #[serde(default)]
    pub content: String,
    pub above: bool,
    pub sticky: bool,
    /// Asked to be raised without input from the user.
    #[serde(default)]
    pub attention: bool,
    pub modal: bool,
    /// 0 for a window with no parent.
    pub parent: u32,
    pub workspace: u32,
    /// Who vouches for a sandboxed client, and what it runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<Sandbox>,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    /// Where a dock shows its icon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<Rect>,
}

impl WindowInfo {
    pub fn frame(&self) -> Rect {
        Rect {
            x: self.x,
            y: self.y,
            width: self.width,
            height: self.height,
        }
    }

    pub fn center(&self) -> (i32, i32) {
        (self.x + self.width / 2, self.y + self.height / 2)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OutputInfo {
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub scale: f64,
    pub powered: bool,
    pub primary: bool,
    pub usable: Rect,
    /// Whether its refresh rate follows what is drawn.
    pub adaptive_sync: bool,
    /// Whether it shows high dynamic range.
    pub hdr: bool,
    /// Whether it shows frames as soon as they are drawn.
    pub tearing: bool,
    /// Whether the pointer is on it.
    #[serde(default)]
    pub pointer: bool,
    /// Where the pointer is on it, from its top left, while it is.
    #[serde(default)]
    pub pointer_at: Option<(i32, i32)>,
    /// How warm it is shown, in kelvin: 6500 as it is, lower for night
    /// light.
    #[serde(default)]
    pub warmth: u32,
    /// Whether an app set its gamma ramps, shown in place of night light.
    #[serde(default)]
    pub app_gamma: bool,
}

/// How the focused app is prioritized for one resource.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Prioritized {
    /// Whether the system lets it be.
    pub supported: bool,
    /// Whether the settings ask for it.
    pub on: bool,
    /// The systemd unit prioritized, none before an app in one is focused.
    pub unit: Option<String>,
    /// The app ID of the window focused in that unit.
    pub app: Option<String>,
}

/// A layer surface, where it is in the layout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayerInfo {
    pub namespace: String,
    /// background, bottom, top or overlay.
    pub layer: String,
    pub output: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    /// none, exclusive or on-demand.
    pub keyboard: String,
}

/// An 8-bit RGBA picture, top row first.
#[derive(Clone, PartialEq, Eq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl std::fmt::Debug for Image {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Image({}x{})", self.width, self.height)
    }
}

impl Image {
    /// The color at a point, without alpha.
    ///
    /// # Panics
    /// When the point is outside the picture.
    pub fn pixel(&self, x: i32, y: i32) -> [u8; 3] {
        let inside = "the point is inside the picture";
        let (x, y) = (
            u32::try_from(x).expect(inside),
            u32::try_from(y).expect(inside),
        );
        assert!(
            x < self.width && y < self.height,
            "({x}, {y}) is outside {self:?}"
        );
        let start = ((y * self.width + x) * 4) as usize;
        [
            self.pixels[start],
            self.pixels[start + 1],
            self.pixels[start + 2],
        ]
    }

    /// # Errors
    /// When the file cannot be written.
    pub fn write_png(&self, path: &std::path::Path) -> anyhow::Result<()> {
        let file = std::io::BufWriter::new(std::fs::File::create(path)?);
        let mut encoder = png::Encoder::new(file, self.width, self.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.write_header()?.write_image_data(&self.pixels)?;
        Ok(())
    }
}

pub(crate) struct Reply(Box<dyn FnOnce(Response)>);

impl Reply {
    pub fn new(send: impl FnOnce(Response) + 'static) -> Self {
        Self(Box::new(send))
    }

    pub fn send(self, response: Response) {
        (self.0)(response);
    }
}

impl std::fmt::Debug for Reply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Reply")
    }
}
