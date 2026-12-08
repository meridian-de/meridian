//! What can be asked of a running compositor, over its control socket or
//! from the process embedding it.

mod notation;
mod socket;
pub(crate) mod text;

use std::{
    collections::VecDeque,
    os::unix::{fs::OpenOptionsExt, net::UnixStream},
    sync::{Mutex, OnceLock},
    time::Duration,
};

use rustix::event::{PollFd, PollFlags, Timespec};
use serde::{Deserialize, Serialize};

pub(crate) use self::socket::ControlSocket;
pub use self::text::NEWLINE;
pub use crate::settings::{Action, WorkspaceTarget};
use crate::window::WindowId;

/// The mode an output is made at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlugMode {
    pub width: i32,
    pub height: i32,
    pub millihertz: i32,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Request {
    /// Every window, or those a match picks.
    Windows(Option<WindowMatch>),
    Window(WindowId),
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
    /// A finger on the touchscreen.
    Touch(TouchAction),
    /// A finger as a touchscreen read late tells of it: seen this long
    /// before it is taken, for tests.
    LateTouch(TouchAction, Duration),
    /// Which app is prioritized for CPU time and for graphics memory.
    Priority,
    /// How frames came over the last second, as the performance overlay
    /// shows it.
    Performance,
    /// What the compositor's GPU memory holds, by what it is for.
    GpuMemory,
    /// The GPU drawing the desktop.
    Gpu,
    /// Stops sending a stream's display to whoever is watching it. The
    /// display and what is on it stay, for connecting again.
    StopStream,
    /// A key, found by its keysym in the keymap, with Shift when it is on the
    /// shifted level.
    Key {
        keysym: String,
        action: KeyAction,
    },
    /// Each character as a key tapped.
    Type(String),
    /// Shows or sets the look, the session's settings being kept where they
    /// are read.
    Style(StyleAsk),
    /// Opens or closes the overview, if asked, and answers with where it has
    /// the windows.
    Overview(Option<Switch>),
    /// What the shell tells of the search it shows over the overview.
    OverviewSearch(SearchSignal),
    /// Shows the workspace of this number, counted from 1, if one is given,
    /// and answers with how many there are and which is shown.
    Workspaces(Option<usize>),
    /// Every display's workspaces.
    WorkspaceList,
    /// Shows a workspace on a display, the one under the pointer unless
    /// named, and answers as [`Request::Workspaces`] does.
    GoToWorkspace {
        output: Option<String>,
        target: WorkspaceTarget,
    },
    /// Takes a window, with its dialogs, to a workspace of its display,
    /// which is shown.
    MoveToWorkspace {
        window: WindowId,
        workspace: WorkspaceTarget,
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
    /// A new output that is memory or a window, named as asked or numbered,
    /// and of the mode asked or a default one.
    Plug {
        name: Option<String>,
        mode: Option<PlugMode>,
    },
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
    /// What `meridian action` can run.
    Actions,
    /// What a shortcut runs.
    Action(Action),
    /// Every shortcut, and what it runs.
    Shortcuts,
    /// The window rules, and the windows each matches.
    Rules,
    Version,
    /// The input devices.
    Devices,
    /// Where the pointer is.
    PointerPlace,
    /// Starts a program with its arguments, as apps are started.
    Spawn(Vec<String>),
    /// Answers with the window clicked next.
    PickWindow,
    /// Turns a display, or all of them, dark or lit again; any input lights
    /// them.
    OutputPower {
        output: Option<String>,
        on: bool,
    },
    /// Dims every display, as they are before they turn off when idle, or
    /// brings them back; any input brings them back too.
    Dim(bool),
    /// How far up from the bottom of its output the dock's plate reaches at
    /// rest, in logical pixels, headroom for magnified icons left out; 0
    /// when the dock is gone. The overview leaves room for it.
    DockReach(i32),
    /// Goes home, every window shown put aside, as a finger flicked up
    /// from the bottom edge does.
    Home,
    /// Brings the on-screen keyboard up or sends it down, if asked, and
    /// answers whether it is up.
    OnScreenKeyboard(Option<Switch>),
    /// A device as if it were there, for tests.
    Fake(Fake),
    /// What a test's vibration motor was made to feel since asked last.
    Felt,
}

/// What a test has the compositor take as there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fake {
    Touchscreen(bool),
    /// A vibration motor, which keeps what it is made to feel.
    Motor(bool),
    /// The session's terminal switched away, nothing drawn shown, or back.
    Away(bool),
}

// Holds Unicode app-id and title expressions while blocking quantifier blowups.
const MAX_PATTERN_SIZE: usize = 256 << 10;
// Bounds lazy DFA cache memory per compiled control-socket window pattern.
const MAX_PATTERN_DFA_SIZE: usize = 256 << 10;
// Keeps recent queries compiled without letting cache memory grow unbounded.
const MAX_CACHED_PATTERNS: usize = 32;

/// A compiled regular expression for matching a window's app ID or title.
#[derive(Debug, Clone)]
pub struct Pattern(regex::Regex);

impl Pattern {
    /// Compiles `pattern` within the control-socket size bounds, reusing a
    /// cached compilation when the same source was compiled recently.
    ///
    /// # Errors
    ///
    /// Returns [`regex::Error`] when `pattern` is invalid or exceeds the size
    /// limit.
    pub fn compile(pattern: &str) -> Result<Self, regex::Error> {
        static CACHE: OnceLock<Mutex<VecDeque<Pattern>>> = OnceLock::new();
        let cache = CACHE.get_or_init(|| Mutex::new(VecDeque::with_capacity(MAX_CACHED_PATTERNS)));
        if let Some(hit) = lookup_cached(cache, pattern) {
            return Ok(hit);
        }
        let compiled = Self(
            regex::RegexBuilder::new(pattern)
                .size_limit(MAX_PATTERN_SIZE)
                .dfa_size_limit(MAX_PATTERN_DFA_SIZE)
                .build()?,
        );
        insert_cached(cache, &compiled);
        Ok(compiled)
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    pub fn is_match(&self, text: &str) -> bool {
        self.0.is_match(text)
    }
}

fn lookup_cached(cache: &Mutex<VecDeque<Pattern>>, pattern: &str) -> Option<Pattern> {
    let mut entries = cache.lock().expect("pattern cache");
    let index = entries.iter().position(|entry| entry.as_str() == pattern)?;
    let hit = entries.remove(index)?;
    entries.push_back(hit.clone());
    Some(hit)
}

fn insert_cached(cache: &Mutex<VecDeque<Pattern>>, pattern: &Pattern) {
    let mut entries = cache.lock().expect("pattern cache");
    if entries
        .iter()
        .any(|entry| entry.as_str() == pattern.as_str())
    {
        return;
    }
    if entries.len() >= MAX_CACHED_PATTERNS {
        entries.pop_front();
    }
    entries.push_back(pattern.clone());
}

impl PartialEq for Pattern {
    fn eq(&self, other: &Self) -> bool {
        self.as_str() == other.as_str()
    }
}

impl Eq for Pattern {}

/// Which windows a request is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WindowMatch {
    Focused,
    Id(WindowId),
    /// A regular expression the app ID has a match of.
    App(Pattern),
    Title(Pattern),
    Pid(i32),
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

/// What `meridian style` picks among.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StyleKind {
    Gtk,
    Icon,
    Cursor,
    Accent,
    Wallpaper,
    Sound,
}

impl StyleKind {
    pub fn word(self) -> &'static str {
        match self {
            Self::Gtk => "gtk",
            Self::Icon => "icon",
            Self::Cursor => "cursor",
            Self::Accent => "accent",
            Self::Wallpaper => "wallpaper",
            Self::Sound => "sound",
        }
    }
}

/// The light or the dark style alone, where each has a choice of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StyleSide {
    Light,
    Dark,
}

/// What `meridian style` is asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StyleAsk {
    /// Everything in use.
    InUse,
    /// The dark style for on.
    Go(Switch),
    Choices(StyleKind),
    Pick(StyleKind, String),
    Cursor {
        name: Option<String>,
        side: Option<StyleSide>,
        size: Option<i32>,
    },
    Wallpaper {
        name: String,
        side: Option<StyleSide>,
    },
}

/// The look in use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StyleInUse {
    pub style: &'static str,
    pub accent: String,
    pub gtk: String,
    pub icon: String,
    pub cursor: StyleCursor,
    pub wallpaper: StylePictures,
    pub sound: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StyleCursor {
    pub light: String,
    pub dark: String,
    pub size: i32,
}

/// The URIs of each style's picture.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StylePictures {
    pub light: String,
    pub dark: String,
}

/// Something to pick, and what shows it now: "in use", or the styles that do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StyleChoice {
    pub id: String,
    pub name: String,
    pub uses: Vec<&'static str>,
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
    /// That window, whole, by its ID, whatever is over it or off the output.
    WindowAlone(WindowId),
    /// What the output named holds as drawn frame by frame (without
    /// redrawing): only of outputs that are memory.
    Drawn(String),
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

/// A finger, numbered to tell it from others down at once, on the
/// touchscreen at a point of the layout.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TouchAction {
    Down { finger: u32, x: f64, y: f64 },
    Move { finger: u32, x: f64, y: f64 },
    Up { finger: u32 },
    Cancel { finger: u32 },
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

/// The frames that changed the picture over the last second: how many, how
/// long drawing them took on the CPU and on the GPU, and input waited to show,
/// on average and at most, how many a display showed late, how much later
/// than they could have been they were shown, summed, and how many refreshes
/// went by without them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameNumbers {
    pub frames: usize,
    pub drawing: (std::time::Duration, std::time::Duration),
    /// None where the renderer does not say.
    pub gpu: Option<(std::time::Duration, std::time::Duration)>,
    /// From input to the frame answering it on the screen; none without
    /// input.
    pub input: Option<(std::time::Duration, std::time::Duration)>,
    pub late: usize,
    pub hitch: std::time::Duration,
    pub skipped: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Response {
    Done,
    Windows(Vec<WindowInfo>),
    Window(WindowInfo),
    Outputs(Vec<OutputInfo>),
    Output(OutputInfo),
    /// A picture, and where a window's frame is in it, in its pixels.
    Screenshot {
        image: Image,
        frame: Option<[i32; 4]>,
    },
    StyleIs {
        dark: bool,
    },
    StyleInUse(Box<StyleInUse>),
    StyleChoices(Vec<StyleChoice>),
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
    Performance(FrameNumbers),
    /// The textures alive, by what each is for, most bytes first, and the
    /// bytes kept for reuse.
    GpuMemory {
        held: Vec<meridian_vulkan::Holding>,
        spare: u64,
    },
    /// The name its driver gives the GPU.
    Gpu(String),
    /// How many workspaces there are, and the number of the one shown.
    Workspaces {
        count: usize,
        active: usize,
    },
    WorkspaceList(Vec<WorkspaceInfo>),
    Layers(Vec<LayerInfo>),
    /// The layouts' names, each short too, and the number of the active
    /// one.
    KeyboardLayouts {
        names: Vec<String>,
        short: Vec<String>,
        active: usize,
    },
    /// Red, green and blue.
    Color([u8; 3]),
    Actions(Vec<String>),
    Shortcuts(Vec<ShortcutInfo>),
    Rules(Vec<RuleInfo>),
    Version(String),
    Devices(Vec<DeviceInfo>),
    PointerPlace {
        x: f64,
        y: f64,
        output: Option<String>,
    },
    OnScreenKeyboard {
        shown: bool,
    },
    /// What a test's vibration motor was made to feel, in order.
    Felt(Vec<String>),
    Error(String),
}

impl Response {
    pub(crate) fn error(message: impl Into<String>) -> Self {
        Self::Error(message.into())
    }
}

/// Something that happened, told to whoever subscribed.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "event", rename_all = "kebab-case")]
pub enum Event {
    Window {
        change: WindowChange,
        window: Box<WindowInfo>,
    },
    /// The workspaces of a display: how many, or which is shown.
    Workspace {
        workspace: WorkspaceInfo,
    },
    Output {
        change: OutputChange,
        output: Box<OutputInfo>,
    },
    /// The keyboard's layouts, or the one in use, changed; the active one
    /// is counted from 1.
    KeyboardLayout {
        layouts: Vec<String>,
        short: Vec<String>,
        active: usize,
    },
    Overview {
        open: bool,
    },
    Lock {
        locked: bool,
    },
    Layer {
        change: LayerChange,
        layer: LayerInfo,
    },
    /// Whether the keys are up, whether there are keys to bring up, and the
    /// display and height they take from the bottom of while docked.
    /// `floating` while keys pulled in from a side edge show, floating
    /// whatever their mode, until they are gone.
    OnScreenKeyboard {
        shown: bool,
        available: bool,
        output: Option<String>,
        height: i32,
        floating: bool,
    },
    /// Home was gone to, whether or not anything was in the way.
    Home,
}

impl Event {
    /// Its kind, and its change where it has kinds of change.
    pub fn kind(&self) -> (&'static str, Option<&'static str>) {
        match self {
            Self::Window { change, .. } => ("window", Some(change.name())),
            Self::Workspace { .. } => ("workspace", None),
            Self::Output { change, .. } => ("output", Some(change.name())),
            Self::KeyboardLayout { .. } => ("keyboard-layout", None),
            Self::Overview { .. } => ("overview", None),
            Self::Lock { .. } => ("lock", None),
            Self::Layer { change, .. } => ("layer", Some(change.name())),
            Self::OnScreenKeyboard { .. } => ("on-screen-keyboard", None),
            Self::Home => ("home", None),
        }
    }

    /// Whether it is of one of `kinds`, each a kind or a kind and change
    /// such as `window:focus`; all are with none named.
    pub fn is_any(&self, kinds: &[String]) -> bool {
        let (kind, change) = self.kind();
        kinds.is_empty()
            || kinds.iter().any(|wanted| match wanted.split_once(':') {
                Some((wanted, wanted_change)) => wanted == kind && Some(wanted_change) == change,
                None => wanted == kind,
            })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum WindowChange {
    Open,
    Close,
    Focus,
    Title,
    /// Maximized, minimized, fullscreen, above, sticky or wanting attention.
    State,
    /// Taken to another workspace.
    Workspace,
    /// Moved or resized, told once it settles.
    Frame,
}

impl WindowChange {
    pub const ALL: [Self; 7] = [
        Self::Open,
        Self::Close,
        Self::Focus,
        Self::Title,
        Self::State,
        Self::Workspace,
        Self::Frame,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Close => "close",
            Self::Focus => "focus",
            Self::Title => "title",
            Self::State => "state",
            Self::Workspace => "workspace",
            Self::Frame => "frame",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum OutputChange {
    Added,
    Removed,
    Changed,
}

impl OutputChange {
    pub fn name(self) -> &'static str {
        match self {
            Self::Added => "added",
            Self::Removed => "removed",
            Self::Changed => "changed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LayerChange {
    Mapped,
    Unmapped,
}

impl LayerChange {
    pub fn name(self) -> &'static str {
        match self {
            Self::Mapped => "mapped",
            Self::Unmapped => "unmapped",
        }
    }
}

/// The kinds of event, as subscribers name them.
pub const EVENT_KINDS: [&str; 9] = [
    "window",
    "workspace",
    "output",
    "keyboard-layout",
    "overview",
    "lock",
    "layer",
    "on-screen-keyboard",
    "home",
];

pub(crate) struct Subscriber {
    kinds: Vec<String>,
    tell: Box<dyn FnMut(&Event) -> bool>,
}

impl Subscriber {
    pub fn new(kinds: Vec<String>, tell: impl FnMut(&Event) -> bool + 'static) -> Self {
        Self {
            kinds,
            tell: Box::new(tell),
        }
    }

    pub fn tell(&mut self, event: &Event) -> bool {
        !event.is_any(&self.kinds) || (self.tell)(event)
    }

    /// Whether it hears any events of `kind`.
    pub fn wants(&self, kind: &str) -> bool {
        self.kinds.is_empty()
            || self
                .kinds
                .iter()
                .any(|wanted| wanted.split(':').next() == Some(kind))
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
    /// Whether it shows 10 bits a color channel.
    #[serde(default)]
    pub ten_bit: bool,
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

/// The workspaces of one display.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceInfo {
    pub output: String,
    pub count: usize,
    /// Counted from 1.
    pub active: usize,
    /// Whether the pointer is on its display, which workspace requests go
    /// to unless told.
    pub pointer: bool,
}

/// A shortcut: its keys, `Super+Shift+Tab`, and what it does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShortcutInfo {
    pub keys: String,
    /// As `meridian action` names it, or `command` and its command, or
    /// `app` for one an app holds through the portal.
    pub action: String,
}

/// A window rule, what it does, and the windows it matches.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuleInfo {
    pub app_id: String,
    pub title: String,
    pub tag: String,
    /// What it does to the windows it matches, a word or two each.
    pub does: Vec<String>,
    pub windows: Vec<WindowId>,
}

/// An input device, and what it is: keyboard, pointer, touchpad, touch,
/// tablet, tablet-pad or switch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub name: String,
    pub kinds: Vec<String>,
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
        self.write_png_compressed(path, png::Compression::Fast)
    }

    /// Smaller than [`Self::write_png`] writes it, and slower.
    ///
    /// # Errors
    /// When the file cannot be written.
    pub fn write_small_png(&self, path: &std::path::Path) -> anyhow::Result<()> {
        self.write_png_compressed(path, png::Compression::Balanced)
    }

    fn write_png_compressed(
        &self,
        path: &std::path::Path,
        compression: png::Compression,
    ) -> anyhow::Result<()> {
        // What is on the screen is the user's alone.
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?;
        let file = std::io::BufWriter::new(file);
        let mut encoder = png::Encoder::new(file, self.width, self.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(compression);
        encoder.write_header()?.write_image_data(&self.pixels)?;
        Ok(())
    }
}

pub(crate) struct Reply {
    send: Box<dyn FnOnce(Response)>,
    /// The connection the request came on, which may hang up before it
    /// is answered.
    asker: Option<UnixStream>,
}

impl Reply {
    pub fn new(send: impl FnOnce(Response) + 'static) -> Self {
        Self {
            send: Box::new(send),
            asker: None,
        }
    }

    /// The same, for a request that came on `asker`.
    pub fn on(asker: UnixStream, send: impl FnOnce(Response) + 'static) -> Self {
        Self {
            asker: Some(asker),
            ..Self::new(send)
        }
    }

    pub fn send(self, response: Response) {
        (self.send)(response);
    }

    /// Whether the connection the request came on hung up, with no one
    /// left to answer. One that only stopped writing still waits.
    pub fn abandoned(&self) -> bool {
        self.asker.as_ref().is_some_and(|asker| {
            let mut fds = [PollFd::new(asker, PollFlags::empty())];
            rustix::event::poll(&mut fds, Some(&Timespec::default())).is_ok()
                && fds[0].revents().contains(PollFlags::HUP)
        })
    }
}

impl std::fmt::Debug for Reply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Reply")
    }
}

#[cfg(test)]
mod tests {
    use std::net::Shutdown;

    use super::*;

    #[test]
    fn a_reply_is_abandoned_once_its_asker_hangs_up() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let reply = Reply::on(ours, |_| {});
        assert!(!reply.abandoned());
        theirs.shutdown(Shutdown::Write).unwrap();
        assert!(!reply.abandoned(), "only done writing");
        drop(theirs);
        assert!(reply.abandoned());
        assert!(!Reply::new(|_| {}).abandoned());
    }
}
