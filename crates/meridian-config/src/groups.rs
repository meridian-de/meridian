//! The desktop's groups of settings, read by its parts and written by
//! Settings and `meridian settings`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{Choices, Device, Group, Keys};

/// The workspaces.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
pub struct Workspaces {
    /// One empty workspace always waits after the others, and an empty
    /// one goes once it is left. Otherwise there are `count`.
    pub dynamic: bool,
    /// How many workspaces there are while they are not dynamic.
    #[key(range = Self::COUNTS)]
    pub count: u32,
}

impl Default for Workspaces {
    fn default() -> Self {
        Self {
            dynamic: true,
            count: 4,
        }
    }
}

impl Workspaces {
    pub const COUNTS: std::ops::RangeInclusive<u32> = 1..=36;
}

impl Group for Workspaces {
    const NAME: &'static str = "workspaces";
}

/// Streaming this PC to a device, and another PC here.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
pub struct Stream {
    /// On top of pairing and the password, someone at this PC allows each
    /// device that connects. While the session is already with a stream
    /// nobody can, so reconnecting then needs unlocking here first.
    pub confirm_connections: bool,
    /// The key of the paired PC a stream last played from, which the
    /// Control Center's Stream tile connects to.
    pub last_pc: String,
    /// A stream from a PC whose workspace is not the one shown goes on
    /// playing in its preview in the overview, a few pictures a second.
    /// Without a hardware decoder, they are decoded on the processor.
    pub live_previews: bool,
}

impl Group for Stream {
    const NAME: &'static str = "stream";
}

/// The dock, and the order of the icons in Show Apps.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
pub struct Dock {
    /// Desktop file ids, in the order the dock shows them.
    /// "default:browser" and "default:terminal" stand for whichever app is
    /// the default browser or terminal at the time.
    pub favorite_apps: Vec<String>,
    pub visibility: DockVisibility,
    /// The edge it is along on a display wider than tall.
    pub edge_landscape: DockEdge,
    /// The edge it is along on a display taller than wide: a monitor
    /// turned upright, or a phone or a tablet held upright.
    pub edge_portrait: DockEdge,
    pub style: EdgeStyle,
    /// The color of a solid dock, as "#rrggbb". What is drawn on it is
    /// white or black, whichever shows better on it.
    pub solid_color: String,
    /// In pixels, from 16 to 128.
    #[key(range = Self::ICON_SIZES)]
    pub icon_size: u32,
    /// Only the apps with windows on the workspace shown; pinned apps stay,
    /// and the pictures of windows minimized on other workspaces go too.
    pub current_workspace_only: bool,
    /// Apps with windows open join the pinned apps. Off, the dock holds the
    /// pinned apps alone, a pinned app with windows open keeping its dot.
    pub show_running_apps: bool,
    /// An app that cannot open another window leaves the dock while all its
    /// windows are minimized, the pictures of its windows standing for it,
    /// while "minimized" is among the applets.
    pub hide_minimized_apps: bool,
    /// How Show Apps looks: an icon of the theme by name, or an image's URI.
    pub launcher_icon: String,
    /// Everything on the dock, in order: pairs of "start", "center" or
    /// "end" and what goes there. "show-apps" is Show Apps, "apps" the apps
    /// pinned and those with windows, "separator" (and "separator#2", and
    /// so on) a line, "minimized" the pictures of minimized windows,
    /// "folders" Downloads and the folders added, "drives" the drives
    /// plugged in, "trash" the Trash; anything else is an applet's id.
    /// Without "minimized", a window minimizes into its app's icon. On a
    /// dock along its whole edge the start's are at its start, the end's at
    /// its end and the middle's in its middle; on a shorter one they come
    /// one after the other.
    pub applets: Vec<(String, String)>,
    /// In the floating bar, floating and attached styles, which otherwise
    /// make it only as long as what is on it, it spans its edge. Floating,
    /// it keeps as far from the display's ends, and from the top bar, as
    /// tiled windows do.
    pub whole_edge: bool,
    /// The Downloads folder is among the dock's folders.
    pub show_downloads: bool,
    /// More folders' URIs, in the order the dock shows them, each opening
    /// to what is newest in it.
    pub folders: Vec<String>,
    /// Minimized windows keep drawing in the dock, using more power;
    /// otherwise each shows as it was minimized.
    pub live_previews: bool,
    /// Icons grow under the pointer, by `magnification-scale` times their
    /// size at rest, from 1.25 to 2.5, never past 128 pixels.
    pub magnification: bool,
    #[key(range = Self::MAGNIFICATION_SCALES)]
    pub magnification_scale: f64,
}

impl Dock {
    pub const ICON_SIZES: std::ops::RangeInclusive<u32> = 16..=128;
    pub const MAGNIFICATION_SCALES: std::ops::RangeInclusive<f64> = 1.25..=2.5;
}

impl Default for Dock {
    fn default() -> Self {
        Self {
            favorite_apps: [
                "default:browser",
                "io.github.sachesi.spiral.desktop",
                "default:terminal",
            ]
            .map(ToOwned::to_owned)
            .to_vec(),
            visibility: DockVisibility::Always,
            edge_landscape: DockEdge::Bottom,
            edge_portrait: DockEdge::Bottom,
            style: EdgeStyle::FloatingBar,
            solid_color: "#000000".to_owned(),
            icon_size: 48,
            current_workspace_only: false,
            show_running_apps: true,
            hide_minimized_apps: true,
            launcher_icon: "view-app-grid-symbolic".to_owned(),
            applets: [
                "show-apps",
                "apps",
                "separator",
                "minimized",
                "separator#2",
                "folders",
                "drives",
                "trash",
            ]
            .map(|applet| ("center".to_owned(), applet.to_owned()))
            .to_vec(),
            whole_edge: false,
            show_downloads: true,
            folders: Vec::new(),
            live_previews: false,
            magnification: false,
            magnification_scale: 1.75,
        }
    }
}

impl Group for Dock {
    const NAME: &'static str = "dock";

    /// A phone's dock holds its pinned apps alone, without a plate, and
    /// keeps out of the way of the app in use.
    fn default_on(device: Device) -> Self {
        let mut dock = Self::default();
        if device == Device::Phone {
            dock.visibility = DockVisibility::Dodge;
            dock.style = EdgeStyle::Transparent;
            dock.applets = vec![("center".to_owned(), "apps".to_owned())];
            dock.show_running_apps = false;
        }
        dock
    }
}

/// When the dock is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Choices)]
#[serde(rename_all = "kebab-case")]
pub enum DockVisibility {
    /// Shown, and windows kept clear of it.
    Always,
    /// Hidden while the window in use or a tiled window covers it.
    Dodge,
    /// Hidden until the pointer reaches its edge.
    Autohide,
}

/// The edge of a display the dock is along.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Choices)]
#[serde(rename_all = "kebab-case")]
pub enum DockEdge {
    Bottom,
    Left,
    Right,
}

/// How the panel or the dock looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Choices)]
#[serde(rename_all = "kebab-case")]
pub enum EdgeStyle {
    /// A bar along the whole edge, following the light or dark style.
    Scheme,
    /// Such a bar in its solid color.
    Solid,
    /// Each group between separators on an island of its own, clear of the
    /// edge.
    Floating,
    /// A rounded plate as long as what is on it, clear of the edge.
    FloatingBar,
    /// That plate hung from the edge, its corners curving out into it.
    Attached,
    /// No plate at all, what is on it drawn light or dark by what is under
    /// it.
    Transparent,
    /// The panel alone: a bar in the color of the app in use.
    AppColor,
}

impl EdgeStyle {
    /// As its settings name it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Scheme => "scheme",
            Self::Solid => "solid",
            Self::Floating => "floating",
            Self::FloatingBar => "floating-bar",
            Self::Attached => "attached",
            Self::Transparent => "transparent",
            Self::AppColor => "app-color",
        }
    }
}

/// The top bar: how it looks, the applets on it and what each is set to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
pub struct Panel {
    /// The panel alone takes [`EdgeStyle::AppColor`]: the color along the
    /// top of the window right under it, as transparent where none is.
    pub style: EdgeStyle,
    /// The color of a solid bar, as "#rrggbb". Its text is white or
    /// black, whichever reads better on it.
    pub solid_color: String,
    /// How wide a floating or attached bar is, in percent of the display,
    /// from 30 to 100, centered. At 100 its sides line up with tiled
    /// windows. The other styles always span the display.
    #[key(range = Self::WIDTHS)]
    pub width: u32,
    /// In pixels, from 32 to 64; a floating bar's islands as tall. Its
    /// icons and text stay their size, and its buttons grow with it.
    #[key(range = Self::HEIGHTS)]
    pub height: u32,
    /// By the connector a display is plugged in at, such as "DP-1", and ""
    /// for every display without a layout of its own: each applet placed,
    /// in order, with its lane ("start", "center" or "end"). An applet
    /// placed more than once is named "kind#2", "kind#3" and on.
    pub layouts: BTreeMap<String, Vec<(String, String)>>,
    /// The applets enabled to run, by id, "author/name". An applet runs
    /// only from where it was enabled, and from a repository only at the
    /// commit approved.
    pub enabled_applets: BTreeMap<String, EnabledApplet>,
    /// Where else applets are found, by name. Applets in the user's data
    /// folder are always found. Nothing is fetched from a repository but
    /// when a source is added or updated.
    pub applet_sources: BTreeMap<String, AppletSource>,
    /// What each applet placed is set to, by instance as the layouts name
    /// them: each setting its kind has, such as a clock's "timezone", or
    /// those an applet's manifest lists.
    pub applet_settings: BTreeMap<String, BTreeMap<String, AppletValue>>,
    /// The focused window's icon is shown.
    pub window_icon: bool,
    /// What names the focused window; clicking it opens the app's menu.
    pub window_label: WindowLabel,
    /// The battery's percentage is written beside its icon.
    pub battery_percentage: bool,
    /// Where the battery's percentage is written, while it is.
    pub battery_percentage_place: BatteryPercentagePlace,
    /// Tray icons kept behind the chevron, by the ids their apps give
    /// them. Icons an app says are passive go there too.
    pub hidden_tray_items: Vec<String>,
    /// Cities whose time the calendar shows, by time zone names such as
    /// "Asia/Tokyo", each a row under the month.
    pub world_clocks: Vec<String>,
    /// The calendar has each week's number beside it.
    pub week_numbers: bool,
    /// How the session's clocks write the hours: the panel's, the lock
    /// screen's and those in Settings.
    pub clock_format: HourFormat,
    /// The clock tells the date beside the time.
    pub clock_date: bool,
    /// The clock tells the weekday beside the date.
    pub clock_weekday: bool,
    /// The clock tells the seconds.
    pub clock_seconds: bool,
}

/// How a clock writes the hours.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Choices)]
pub enum HourFormat {
    #[serde(rename = "24h")]
    TwentyFourHour,
    #[serde(rename = "12h")]
    TwelveHour,
}

impl Panel {
    pub const WIDTHS: std::ops::RangeInclusive<u32> = 30..=100;
    pub const HEIGHTS: std::ops::RangeInclusive<u32> = 32..=64;
    /// The layout of every display without one of its own.
    pub const EVERY_DISPLAY: &'static str = "";

    /// Every display laid out alike, with `placed`'s lanes and applets.
    pub fn laid_out(placed: &[(&str, &str)]) -> BTreeMap<String, Vec<(String, String)>> {
        let placed = (placed.iter())
            .map(|&(lane, applet)| (lane.to_owned(), applet.to_owned()))
            .collect();
        BTreeMap::from([(Self::EVERY_DISPLAY.to_owned(), placed)])
    }
}

impl Default for Panel {
    fn default() -> Self {
        Self {
            style: EdgeStyle::FloatingBar,
            solid_color: "#000000".to_owned(),
            width: 100,
            height: 32,
            layouts: Self::laid_out(&[
                ("start", "search"),
                ("start", "workspaces"),
                ("start", "window"),
                ("center", "clock"),
                ("center", "privacy"),
                ("end", "tray"),
                ("end", "keyboard-layout"),
                ("end", "control-center"),
            ]),
            enabled_applets: BTreeMap::new(),
            applet_sources: BTreeMap::new(),
            applet_settings: BTreeMap::new(),
            window_icon: true,
            window_label: WindowLabel::Title,
            battery_percentage: false,
            battery_percentage_place: BatteryPercentagePlace::Beside,
            hidden_tray_items: Vec::new(),
            world_clocks: Vec::new(),
            week_numbers: false,
            clock_format: HourFormat::TwentyFourHour,
            clock_date: true,
            clock_weekday: false,
            clock_seconds: false,
        }
    }
}

impl Group for Panel {
    const NAME: &'static str = "panel";

    fn default_on(device: Device) -> Self {
        let mut panel = Self::default();
        if matches!(device, Device::Phone | Device::Tablet) {
            panel.height = 40;
        }
        if device == Device::Phone {
            panel.clock_date = false;
            panel.style = EdgeStyle::AppColor;
            panel.layouts = Self::laid_out(&[
                ("start", "space"),
                ("start", "clock"),
                ("end", "privacy"),
                ("end", "control-center"),
                ("end", "space#2"),
            ]);
        }
        panel
    }
}

/// Where an applet enabled to run was enabled from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Keys)]
#[serde(rename_all = "kebab-case")]
pub struct EnabledApplet {
    /// The source's name, "local" for the user's data folder.
    pub source: String,
    /// The commit approved; empty for a folder.
    pub commit: String,
}

/// Where else applets are found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Keys)]
#[serde(rename_all = "kebab-case")]
pub struct AppletSource {
    pub kind: AppletSourceKind,
    /// A repository's address, or a folder's path.
    pub location: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Choices)]
#[serde(rename_all = "kebab-case")]
pub enum AppletSourceKind {
    Git,
    Folder,
}

/// What an applet's setting is set to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Choices)]
#[serde(untagged)]
pub enum AppletValue {
    Switch(bool),
    Number(i32),
    Text(String),
}

/// What names the focused window on the bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Choices)]
#[serde(rename_all = "kebab-case")]
pub enum WindowLabel {
    Title,
    AppName,
    None,
}

/// Where the battery's percentage is written on the bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Choices)]
#[serde(rename_all = "kebab-case")]
pub enum BatteryPercentagePlace {
    Beside,
    Inside,
}

/// What Search finds besides the apps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
pub struct Search {
    /// Sums are worked out as they are typed, and Enter copies the result.
    pub sums: bool,
    /// Open windows are found by their titles, and brought forward.
    pub open_windows: bool,
    /// The Settings app's pages, opened where they are found.
    pub settings_pages: bool,
}

impl Default for Search {
    fn default() -> Self {
        Self {
            sums: true,
            open_windows: true,
            settings_pages: true,
        }
    }
}

impl Group for Search {
    const NAME: &'static str = "search";
}

/// When the computer suspends by itself, how low its battery may run, and
/// what the power button does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
pub struct Power {
    /// Seconds without input before the screen blanks, dimming for the
    /// last sixth of them; 0 never.
    pub blank_screen_delay: u32,
    /// Seconds without input before suspending while on battery; 0 never.
    /// Windows that keep the session awake, and anything playing, hold it
    /// off.
    pub idle_suspend_on_battery: u32,
    /// The same while plugged in, or with no battery.
    pub idle_suspend_plugged_in: u32,
    /// The percentage at or below which, on battery, a notification warns
    /// of it, and Power Saver turns on where `low-battery-power-saver`
    /// says. From 5 to 50.
    #[key(range = Self::LOW_LEVELS)]
    pub low_battery_level: u32,
    /// The percentage at or below which, on battery, a notification warns
    /// again that the computer is about to run out. From 1 to 20.
    #[key(range = Self::CRITICAL_LEVELS)]
    pub critical_battery_level: u32,
    /// Power Saver turns on as the battery gets to the low level, and the
    /// power mode before it comes back once the computer is plugged in,
    /// unless another was picked meanwhile.
    pub low_battery_power_saver: bool,
    /// The shell takes the button over from logind while it runs, and the
    /// compositor does on the login screen; logind's own setting applies
    /// otherwise. Should logind refuse, the displays go dark instead.
    pub power_button: PowerButton,
}

impl Power {
    pub const LOW_LEVELS: std::ops::RangeInclusive<u32> = 5..=50;
    pub const CRITICAL_LEVELS: std::ops::RangeInclusive<u32> = 1..=20;
}

impl Default for Power {
    fn default() -> Self {
        Self {
            blank_screen_delay: 300,
            idle_suspend_on_battery: 900,
            idle_suspend_plugged_in: 0,
            low_battery_level: 20,
            critical_battery_level: 5,
            low_battery_power_saver: true,
            power_button: PowerButton::Suspend,
        }
    }
}

impl Group for Power {
    const NAME: &'static str = "power";

    fn default_on(device: Device) -> Self {
        let mut power = Self::default();
        if device == Device::Phone {
            power.blank_screen_delay = 30;
        }
        power
    }
}

/// What the power button does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Choices)]
#[serde(rename_all = "kebab-case")]
pub enum PowerButton {
    Suspend,
    PowerOff,
}

/// How windows are moved, tiled and opened, and what the overview and the
/// top left corner do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
pub struct Windows {
    /// Super and the right button resize a window; otherwise Super and the
    /// middle button do. Super and the left button always move it.
    pub resize_with_right_button: bool,
    /// A window dragged against the left or right edge of a display covers
    /// that half of it, against a corner that quarter, and against the top
    /// all of it.
    pub edge_tiling: bool,
    /// Opens each new window offset down and across from the previous one
    /// instead of centering it on the display.
    pub cascade_windows: bool,
    /// A window opened by a program run from a terminal takes the
    /// terminal's tile or place, the terminal hidden until the window
    /// closes and gives the place back.
    pub swallow_terminals: bool,
    /// Tiled and maximized windows keep room apart from each other and from
    /// the edges of the screen, the top bar and the dock, with round
    /// corners and shadows. Off, they touch, square and without shadows.
    pub window_gaps: bool,
    /// In pixels, between windows tiled side by side, while `window-gaps`
    /// is on; from 1 to 48.
    #[key(range = Self::GAPS)]
    pub tile_gap_inner: u32,
    /// In pixels, between tiled and maximized windows and the edges of the
    /// screen, the top bar and the dock, while `window-gaps` is on; from 1
    /// to 48.
    #[key(range = Self::GAPS)]
    pub tile_gap_outer: u32,
    /// The pointer resting on a window's maximize button shows the ways the
    /// window can lie on the display, in halves, thirds and quarters.
    pub snap_layouts: bool,
    /// Pushing the pointer on into the top left corner of a display opens
    /// the overview, and closes it; not while a window is fullscreen there.
    pub hot_corner: bool,
    /// The top bar fades out while the overview is open.
    pub overview_hides_top_bar: bool,
    /// The dock fades out while the overview is open.
    pub overview_hides_dock: bool,
    /// The desktop's icons stay in the overview's workspace cards.
    pub overview_shows_desktop_icons: bool,
    /// The titlebar buttons at a window's left and right, by name, either
    /// side of a colon: "appmenu:minimize,maximize,close". `appmenu` is the
    /// app's menu, for apps that draw their own titlebar.
    pub button_layout: String,
}

impl Windows {
    pub const GAPS: std::ops::RangeInclusive<u32> = 1..=48;

    /// The room kept between tiled windows and around them: none while
    /// gaps are off.
    pub fn gaps(&self) -> (u32, u32) {
        if self.window_gaps {
            (self.tile_gap_inner, self.tile_gap_outer)
        } else {
            (0, 0)
        }
    }
}

impl Default for Windows {
    fn default() -> Self {
        Self {
            resize_with_right_button: true,
            edge_tiling: true,
            cascade_windows: false,
            swallow_terminals: false,
            window_gaps: true,
            tile_gap_inner: 8,
            tile_gap_outer: 8,
            snap_layouts: true,
            hot_corner: true,
            overview_hides_top_bar: false,
            overview_hides_dock: false,
            overview_shows_desktop_icons: true,
            // Read from the window's edge inwards on each side; the
            // maximize button is where snap layouts open.
            button_layout: "appmenu:minimize,maximize,close".to_owned(),
        }
    }
}

impl Group for Windows {
    const NAME: &'static str = "windows";
}

/// Whether windows show their titlebar buttons, as the shell finds it: not
/// while a Mobile display has no other display beside it, where windows
/// close from the app switcher.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
pub struct WindowButtons {
    pub hidden: bool,
}

impl WindowButtons {
    /// The layout windows show: `set`, or no buttons while they are
    /// hidden.
    pub fn layout<'a>(&self, set: &'a str) -> &'a str {
        if self.hidden { ":" } else { set }
    }
}

impl Group for WindowButtons {
    const NAME: &'static str = "window-buttons";
    const STATE: bool = true;
}

/// The kind of device the desktop runs on, and how it answers the
/// device's dark screen, keypad and edges.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
pub struct DeviceSettings {
    /// Picks the defaults that differ between phones, tablets, laptops and
    /// desktops, such as the bar's height and when the dock shows; a
    /// setting changed by hand keeps its value. A phone's built-in
    /// display, or its only one, is laid out as a phone's.
    pub device_type: DeviceType,
    /// Two quick taps close together on the dark screen light it; a touch
    /// there otherwise goes to no app and leaves it dark.
    pub double_tap_to_wake: bool,
    /// A finger up from the bottom edge and held opens the overview, and
    /// one along the bottom edge goes between workspaces, as three fingers
    /// do. A short swipe up still only brings out a hidden dock.
    pub bottom_edge_gestures: bool,
    /// The keypad types numbers from the start of the session.
    pub num_lock_at_start: bool,
}

impl Default for DeviceSettings {
    fn default() -> Self {
        Self {
            device_type: DeviceType::Automatic,
            double_tap_to_wake: false,
            bottom_edge_gestures: false,
            num_lock_at_start: true,
        }
    }
}

impl Group for DeviceSettings {
    const NAME: &'static str = "device";

    fn default_on(device: Device) -> Self {
        Self {
            double_tap_to_wake: device.handheld(),
            bottom_edge_gestures: device == Device::Phone,
            ..Self::default()
        }
    }
}

/// Which kind of device the desktop runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Choices)]
#[serde(rename_all = "kebab-case")]
pub enum DeviceType {
    /// What the chassis the system tells is; set another only where it
    /// tells it wrong.
    Automatic,
    Phone,
    Tablet,
    Laptop,
    Desktop,
}

impl DeviceType {
    pub const ALL: [Self; 5] = [
        Self::Automatic,
        Self::Phone,
        Self::Tablet,
        Self::Laptop,
        Self::Desktop,
    ];

    /// The device named, or none for automatic.
    pub fn device(self) -> Option<Device> {
        match self {
            Self::Automatic => None,
            Self::Phone => Some(Device::Phone),
            Self::Tablet => Some(Device::Tablet),
            Self::Laptop => Some(Device::Laptop),
            Self::Desktop => Some(Device::Desktop),
        }
    }
}

/// What the desktop shows of its own speed, and how it favors the app in
/// use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
pub struct Performance {
    /// Frames a second, drawing time and input delay in a corner of every
    /// display.
    pub overlay: bool,
    /// While the CPU is fully busy, apps in the background wait longer.
    pub cpu_for_focused_app: bool,
    /// As VRAM runs out, apps in the background are moved to system
    /// memory first.
    pub vram_for_focused_app: bool,
}

impl Default for Performance {
    fn default() -> Self {
        Self {
            overlay: false,
            cpu_for_focused_app: true,
            vram_for_focused_app: true,
        }
    }
}

impl Group for Performance {
    const NAME: &'static str = "performance";
}

/// When the pointer hides, and how the mouse and the touchpad move it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
pub struct Mouse {
    /// A key typing into a window hides the pointer until the mouse, the
    /// touchpad or a pen moves it.
    pub pointer_hides_while_typing: bool,
    /// The seconds the pointer lies still before it hides; 0 never hides
    /// it.
    pub pointer_hides_when_still: u32,
    /// The right button clicks, on the mouse and on a touchpad that
    /// follows it.
    pub left_handed: bool,
    /// From -1 to 1, as libinput takes it.
    #[key(range = -1.0..=1.0)]
    pub speed: f64,
    pub accel_profile: AccelProfile,
    /// The content moves the way the wheel turns.
    pub natural_scroll: bool,
    pub touchpad_send_events: SendEvents,
    pub touchpad_disable_while_typing: bool,
    /// From -1 to 1, as libinput takes it.
    #[key(range = -1.0..=1.0)]
    pub touchpad_speed: f64,
    pub touchpad_accel_profile: AccelProfile,
    pub touchpad_tap_to_click: bool,
    /// The content moves the way the fingers do.
    pub touchpad_natural_scroll: bool,
    pub touchpad_scrolling: ScrollMethod,
    pub touchpad_click_method: ClickMethod,
    pub touchpad_hand: TouchpadHand,
}

impl Default for Mouse {
    fn default() -> Self {
        Self {
            pointer_hides_while_typing: false,
            pointer_hides_when_still: 0,
            left_handed: false,
            speed: 0.0,
            accel_profile: AccelProfile::Default,
            natural_scroll: false,
            touchpad_send_events: SendEvents::Enabled,
            touchpad_disable_while_typing: true,
            touchpad_speed: 0.0,
            touchpad_accel_profile: AccelProfile::Default,
            touchpad_tap_to_click: true,
            touchpad_natural_scroll: true,
            touchpad_scrolling: ScrollMethod::TwoFingers,
            touchpad_click_method: ClickMethod::Fingers,
            touchpad_hand: TouchpadHand::Mouse,
        }
    }
}

impl Group for Mouse {
    const NAME: &'static str = "mouse";
}

/// How pointer motion speeds up; `Default` is the device's own.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, Choices)]
#[serde(rename_all = "kebab-case")]
pub enum AccelProfile {
    #[default]
    Default,
    Flat,
    Adaptive,
}

/// Whether a touchpad is used at all.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, Choices)]
#[serde(rename_all = "kebab-case")]
pub enum SendEvents {
    #[default]
    Enabled,
    Disabled,
    DisabledOnExternalMouse,
}

/// How a touchpad scrolls.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, Choices)]
#[serde(rename_all = "kebab-case")]
pub enum ScrollMethod {
    #[default]
    TwoFingers,
    Edge,
    None,
}

/// Which button a touchpad click is: `Default` is the device's own.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, Choices)]
#[serde(rename_all = "kebab-case")]
pub enum ClickMethod {
    Default,
    None,
    /// Where on the pad it is pressed.
    Areas,
    /// How many fingers press it.
    #[default]
    Fingers,
}

/// The hand a touchpad is used with.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, Choices)]
#[serde(rename_all = "kebab-case")]
pub enum TouchpadHand {
    /// As the mouse's primary button says.
    #[default]
    Mouse,
    Left,
    Right,
}

/// What the desktop keeps of what was done, and when it locks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
pub struct Privacy {
    /// The session locks as the screen blanks, after `lock_delay`, and
    /// before the computer sleeps.
    pub automatic_screen_lock: bool,
    /// Seconds after the screen blanks that it locks.
    pub lock_delay: u32,
    /// The time the screen is in use and each app in front is counted,
    /// day by day; turned off, all of it is forgotten.
    pub screen_time: bool,
    /// The text copied since login is kept, in memory only.
    pub clipboard_history: bool,
    /// Switching to the login screen or another terminal locks the session.
    pub lock_on_switch_away: bool,
}

impl Default for Privacy {
    fn default() -> Self {
        Self {
            automatic_screen_lock: true,
            lock_delay: 0,
            screen_time: false,
            clipboard_history: true,
            lock_on_switch_away: true,
        }
    }
}

impl Group for Privacy {
    const NAME: &'static str = "privacy";

    fn default_on(device: Device) -> Self {
        let mut privacy = Self::default();
        if device.handheld() {
            privacy.lock_delay = 5;
        }
        privacy
    }
}

/// Switches flipped often that hold no preference, kept as state.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
pub struct Toggles {
    /// The built-in display keeps its orientation as the device turns.
    pub rotation_locked: bool,
    /// The on-screen keyboard stays up until sent down by hand, whatever
    /// text field is in use and whatever is typed on a hardware keyboard.
    pub on_screen_keyboard_pinned: bool,
    /// Only critical notifications show as banners and make a sound.
    pub do_not_disturb: bool,
    /// Wi-Fi, Bluetooth and the modems are off together while it is set;
    /// Wi-Fi or Bluetooth can be switched on again inside it.
    pub airplane_mode: bool,
    /// The radios switched back on as Airplane Mode ends: those that were
    /// on as it was set.
    pub airplane_mode_restores: Vec<Radio>,
}

impl Group for Toggles {
    const NAME: &'static str = "toggles";
    const STATE: bool = true;
}

/// The order the app grid's apps and folders were dragged into, kept as
/// state.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
pub struct AppGrid {
    /// Desktop file ids, and folders as "folder:" and their id, an empty
    /// one between two pages. What is not listed comes after the rest;
    /// empty, the folders come first and then the apps, each by name.
    pub order: Vec<String>,
}

impl Group for AppGrid {
    const NAME: &'static str = "app-grid";
    const STATE: bool = true;
}

/// The app grid's folders.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
pub struct AppFolders {
    /// Each folder, in the order they were made.
    pub folders: Vec<AppFolder>,
}

impl Group for AppFolders {
    const NAME: &'static str = "app-folders";
}

/// A folder of the app grid.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
pub struct AppFolder {
    /// What the app grid's order knows it by, after "folder:".
    pub id: String,
    pub name: String,
    /// The apps it holds, by desktop file id, in the order it shows them.
    pub apps: Vec<String>,
    /// Desktop entry categories whose apps it holds besides.
    pub categories: Vec<String>,
    /// Apps of its categories it leaves out.
    pub excluded_apps: Vec<String>,
}

/// Home's icons and the dock of a display in the Mobile layout, as they
/// were arranged, kept as state.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
pub struct MobileHome {
    /// Where home's icons are. Until any are set, the icons fill the cells
    /// in the app grid's order; an icon not listed goes to the first free
    /// cell of the last page.
    pub places: Vec<HomePlace>,
    /// The apps in the dock, by desktop file id, in order, at most
    /// [`Mobile::MOST_DOCK_APPS`]. Until set, the dock holds the first of
    /// the apps pinned to the dock elsewhere.
    #[key(items = Mobile::MOST_DOCK_APPS)]
    pub dock_apps: Option<Vec<String>>,
}

impl Group for MobileHome {
    const NAME: &'static str = "mobile-home";
    const STATE: bool = true;
}

/// What automatic brightness learned from the brightness set by hand,
/// kept as state.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
pub struct LearnedBrightness {
    /// Added to the lightness the light around calls for, from -1 to 1, as
    /// the brightness was last set by hand while automatic brightness was
    /// on.
    #[key(range = -1.0..=1.0)]
    pub offset: f64,
}

impl Group for LearnedBrightness {
    const NAME: &'static str = "learned-brightness";
    const STATE: bool = true;
}

/// The apps that sent a notification, first to last, so that their
/// notification settings can be listed, kept as state.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
pub struct NotifyingApps {
    pub apps: Vec<NotifyingApp>,
}

impl Group for NotifyingApps {
    const NAME: &'static str = "notifying-apps";
    const STATE: bool = true;
}

/// An app that sent a notification.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
pub struct NotifyingApp {
    /// The name its notification settings go by.
    pub name: String,
    /// Its desktop entry's id, or the name it gave without one.
    pub id: String,
}

/// The emoji picked last, which the shell's picker and the on-screen
/// keyboard keep alike, kept as state.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
pub struct PickedEmoji {
    /// The latest first.
    pub recent: Vec<String>,
}

impl Group for PickedEmoji {
    const NAME: &'static str = "emoji";
    const STATE: bool = true;
}

/// A radio Airplane Mode switches off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Choices)]
#[serde(rename_all = "kebab-case")]
pub enum Radio {
    Wifi,
    Bluetooth,
}

/// Rules for windows as they open; where two rules matching a window both
/// say, the later one wins.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
pub struct WindowRules {
    pub rules: Vec<WindowRule>,
}

impl Group for WindowRules {
    const NAME: &'static str = "window-rules";
}

/// Which windows a rule is for and what it does to them; a rule's file
/// holds only what it sets, and what it leaves out stays as it would be.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
pub struct WindowRule {
    /// Matched whole, whatever the case; empty for every app.
    #[serde(skip_serializing_if = "unset")]
    pub app_id: String,
    /// Found anywhere in the title; empty for every title.
    #[serde(skip_serializing_if = "unset")]
    pub title: String,
    /// Matched whole: the tag the app gives the window, which stays as its
    /// title changes; empty for every window.
    #[serde(skip_serializing_if = "unset")]
    pub tag: String,
    /// Counted from one.
    pub workspace: Option<u32>,
    /// The size of what the app draws, the titlebar aside; taken only with
    /// both.
    pub width: Option<i32>,
    pub height: Option<i32>,
    /// From the top left corner of what the display leaves windows; taken
    /// only with both.
    pub x: Option<i32>,
    pub y: Option<i32>,
    #[serde(skip_serializing_if = "unset")]
    pub maximized: bool,
    /// Kept above other windows.
    #[serde(skip_serializing_if = "unset")]
    pub above: bool,
    /// On every workspace.
    #[serde(skip_serializing_if = "unset")]
    pub sticky: bool,
    /// Below one; at least 0.1, so a window is never lost.
    pub opacity: Option<f64>,
    /// The desktop's titlebar on the window, or none, whatever the app
    /// asks for.
    pub titlebar: Option<bool>,
    /// The desktop's shadow and corners on the window, or none, whatever
    /// it looks like.
    pub shadow: Option<bool>,
    /// Black in screenshots, recordings and screen sharing.
    #[serde(skip_serializing_if = "unset")]
    pub hidden_from_captures: bool,
}

fn unset<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

/// Where screenshots and recordings go, and how they are made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
pub struct Screenshots {
    /// A folder's path; empty for Screenshots in the Pictures folder.
    pub folder: String,
    /// Screenshots show the pointer. Set from the screenshot tool, for the
    /// shots after too.
    pub pointer: bool,
    pub compression: Compression,
    /// Recordings take in what the computer plays. Set from the screenshot
    /// tool, for the recordings after too.
    pub recording_system_sound: bool,
    /// Recordings take in the microphone. Set from the screenshot tool,
    /// for the recordings after too.
    pub recording_microphone: bool,
    pub recording_quality: RecordingQuality,
    /// A folder's path; empty for Screencasts in the Videos folder.
    pub recording_folder: String,
}

impl Default for Screenshots {
    fn default() -> Self {
        Self {
            folder: String::new(),
            pointer: false,
            compression: Compression::Fast,
            recording_system_sound: false,
            recording_microphone: false,
            recording_quality: RecordingQuality::Standard,
            recording_folder: String::new(),
        }
    }
}

impl Group for Screenshots {
    const NAME: &'static str = "screenshots";
}

/// How screenshots are compressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Choices)]
#[serde(rename_all = "kebab-case")]
pub enum Compression {
    /// Saved at once, in larger files.
    Fast,
    /// Takes longer, for smaller files.
    Small,
}

/// How good recordings look.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Choices)]
#[serde(rename_all = "kebab-case")]
pub enum RecordingQuality {
    Standard,
    /// More detail, in larger files.
    High,
}

/// The Control Center.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
pub struct ControlCenter {
    /// Each control's id and size: "small" takes one of the card's four
    /// columns, "medium" two, "large" two across and two down, "wide" all
    /// four. They go in this order, each into the first room it fits in.
    /// Tiles of one's own are named "custom:" and their id.
    pub layout: Vec<(String, String)>,
    /// How many rows of tiles a page has, from 2 to 6; tiles that do not
    /// fit go on to the next page.
    #[key(range = Self::FEWEST_ROWS..=Self::MOST_ROWS)]
    pub visible_rows: u32,
    /// A big tile is tinted while it is on; otherwise only its round icon
    /// lights up.
    pub tint_tiles: bool,
    /// The top row's buttons and battery have a background.
    pub top_row_glass: bool,
    /// Automatic Brightness, Mobile Data and Airplane Mode were put on the
    /// layout once a light sensor or a modem was first seen; taken off
    /// after that, they are not put back.
    pub auto_brightness_placed: bool,
    pub mobile_data_placed: bool,
    pub airplane_mode_placed: bool,
    pub custom_tiles: Vec<CustomTile>,
}

impl ControlCenter {
    pub const FEWEST_ROWS: u32 = 2;
    pub const MOST_ROWS: u32 = 6;

    fn laid_out(tiles: &[(&str, &str)]) -> Vec<(String, String)> {
        (tiles.iter())
            .map(|&(id, size)| (id.to_owned(), size.to_owned()))
            .collect()
    }
}

impl Default for ControlCenter {
    fn default() -> Self {
        Self {
            layout: Self::laid_out(&[
                ("network", "medium"),
                ("media", "large"),
                ("bluetooth", "medium"),
                ("dark-style", "small"),
                ("keep-awake", "small"),
                ("power-mode", "small"),
                ("night-light", "small"),
                ("display", "medium"),
                ("sound", "medium"),
                ("mobile-data", "medium"),
                ("do-not-disturb", "medium"),
                ("glass", "medium"),
                ("auto-brightness", "medium"),
                ("rotation-lock", "medium"),
                ("stream", "medium"),
            ]),
            visible_rows: 4,
            tint_tiles: true,
            top_row_glass: false,
            auto_brightness_placed: false,
            mobile_data_placed: false,
            airplane_mode_placed: false,
            custom_tiles: Vec::new(),
        }
    }
}

impl Group for ControlCenter {
    const NAME: &'static str = "control-center";

    fn default_on(device: Device) -> Self {
        let mut center = Self::default();
        if device == Device::Phone {
            center.layout = Self::laid_out(&[
                ("network", "medium"),
                ("media", "large"),
                ("mobile-data", "medium"),
                ("bluetooth", "medium"),
                ("do-not-disturb", "small"),
                ("torch", "small"),
                ("display", "medium"),
                ("sound", "medium"),
                ("airplane-mode", "small"),
                ("rotation-lock", "small"),
                ("dark-style", "small"),
                ("night-light", "small"),
                ("power-mode", "medium"),
                ("auto-brightness", "medium"),
                ("glass", "medium"),
            ]);
        }
        center
    }
}

/// A Control Center tile of one's own, which runs commands.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
pub struct CustomTile {
    pub id: String,
    pub title: String,
    pub icon: String,
    /// "button" or "toggle".
    pub kind: String,
    pub command: String,
    /// What switches a toggle off.
    pub off_command: String,
    /// What tells whether a toggle is on: it is while this exits with 0,
    /// and the first line it prints shows under the title.
    pub check: String,
}

/// Mobile data.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
pub struct MobileNetwork {
    /// The access points added in Settings. Those an operator gives out
    /// are read from the operator database and not kept here.
    pub access_points: Vec<AccessPoint>,
}

impl Group for MobileNetwork {
    const NAME: &'static str = "mobile-network";
}

/// An access point added by hand.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
pub struct AccessPoint {
    /// The country and network code of the operator it is for.
    pub operator: String,
    /// What it is listed by.
    pub name: String,
    pub apn: String,
    /// Empty for none, as the password.
    pub username: String,
    pub password: String,
}

/// Notifications.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
pub struct Notifications {
    /// The lock screen tells how many notifications wait from each app,
    /// but for the apps in `apps_hidden_when_locked`.
    pub on_lock_screen: bool,
    pub apps_hidden_when_locked: Vec<String>,
    /// The apps whose notifications are kept from sight, by the name their
    /// notification settings go by.
    pub apps_off: Vec<String>,
    /// The apps whose notifications are listed but not shown as banners.
    pub apps_without_banners: Vec<String>,
    /// The apps whose notifications make no sound.
    pub apps_without_sound: Vec<String>,
    /// Do Not Disturb turns on at `do_not_disturb_from` each day and off
    /// at `do_not_disturb_until`, both minutes after midnight; the hours
    /// may run past midnight.
    pub do_not_disturb_scheduled: bool,
    #[key(range = 0..=Self::LAST_MINUTE)]
    pub do_not_disturb_from: u32,
    #[key(range = 0..=Self::LAST_MINUTE)]
    pub do_not_disturb_until: u32,
    /// An app with a notification listed has a dot on its icon, but for
    /// the apps in `apps_without_dots`, by the name their notification
    /// settings go by.
    pub dots: bool,
    pub apps_without_dots: Vec<String>,
    /// The apps whose notifications do not vibrate.
    pub apps_without_vibration: Vec<String>,
}

impl Notifications {
    /// The last minute of a day, for the hours of Do Not Disturb.
    pub const LAST_MINUTE: u32 = 24 * 60 - 1;
}

impl Default for Notifications {
    fn default() -> Self {
        Self {
            on_lock_screen: true,
            apps_hidden_when_locked: Vec::new(),
            apps_off: Vec::new(),
            apps_without_banners: Vec::new(),
            apps_without_sound: Vec::new(),
            do_not_disturb_scheduled: false,
            do_not_disturb_from: 22 * 60,
            do_not_disturb_until: 7 * 60,
            dots: true,
            apps_without_dots: Vec::new(),
            apps_without_vibration: Vec::new(),
        }
    }
}

impl Group for Notifications {
    const NAME: &'static str = "notifications";
}

/// What the records service keeps on this device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
pub struct Records {
    /// The text and attachments of mail that came within this many days
    /// are kept to read without a network, up to a year; older mail's are
    /// fetched as it is opened. Every mail's headers are kept.
    #[key(range = 0..=Self::MOST_MAIL_DAYS)]
    pub mail_days: u32,
}

impl Records {
    pub const MOST_MAIL_DAYS: u32 = 365;
}

impl Default for Records {
    fn default() -> Self {
        Self { mail_days: 30 }
    }
}

impl Group for Records {
    const NAME: &'static str = "records";
}

/// Volume keys, the desktop's sounds and vibration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
pub struct Sound {
    /// In percent, for each press of a volume key and again for each
    /// repeat while it is held, from 1 to 25.
    #[key(range = Self::VOLUME_STEPS)]
    pub volume_step: u32,
    /// The edge of a phone's screen the volume keys' upright slider is at,
    /// with a mute button and a button opening the Control Center's Sound
    /// page under it.
    pub volume_slider_side: Side,
    /// The volume goes up to 150%, which can distort the sound.
    pub louder: bool,
    /// How loud alerts, notifications, the bell and the volume keys' sound
    /// are, from 0 to 1, under the output's own volume and on the same
    /// scale as its slider.
    #[key(range = 0.0..=1.0)]
    pub alert_volume: f64,
    /// The sound theme the desktop's sounds and apps' are found in, by the
    /// name of its folder.
    pub theme: String,
    /// Alerts, notifications and the volume keys make a sound; a call
    /// rings whatever this says.
    pub event_sounds: bool,
    /// Plays the theme's bell sound when an app rings the system bell.
    pub audible_bell: bool,
    /// On a device with a vibration motor: a tick as a finger held on an
    /// icon, a tile or a banner opens its menu or lifts it.
    pub vibrate_long_press: bool,
    /// A tick as a finger up from the bottom edge rests to open the app
    /// switcher, and as a pull of the Control Center or Search passes the
    /// point where letting go opens it.
    pub vibrate_edges: bool,
    /// A very short tick for every on-screen key pressed.
    pub vibrate_keys: bool,
    /// A tick as a tile or a switch turns on or off, and as a slider
    /// reaches its end.
    pub vibrate_controls: bool,
    /// How strong the ticks and buzzes are, of the most the motor does,
    /// from 0.2 to 1.
    #[key(range = Self::LEAST_VIBRATION..=1.0)]
    pub vibration_strength: f64,
}

impl Sound {
    pub const VOLUME_STEPS: std::ops::RangeInclusive<u32> = 1..=25;
    pub const LEAST_VIBRATION: f64 = 0.2;
}

impl Default for Sound {
    fn default() -> Self {
        Self {
            volume_step: 5,
            volume_slider_side: Side::Right,
            louder: false,
            alert_volume: 1.0,
            theme: "Meridian".to_owned(),
            event_sounds: true,
            audible_bell: true,
            vibrate_long_press: true,
            vibrate_edges: true,
            vibrate_keys: true,
            vibrate_controls: true,
            vibration_strength: 1.0,
        }
    }
}

impl Group for Sound {
    const NAME: &'static str = "sound";
}

/// A side of the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Choices)]
#[serde(rename_all = "kebab-case")]
pub enum Side {
    Left,
    Right,
}

/// The bar, home and the dock on a display in the Mobile layout, which
/// follow neither the panel's nor the dock's settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
pub struct Mobile {
    /// How the bar writes the time.
    pub clock_format: ClockFormat,
    /// How tall the bar is, in pixels, from 32 to 64. Its time and icons
    /// stay their size.
    #[key(range = Self::BAR_HEIGHTS)]
    pub bar_height: u32,
    /// How far the bar keeps from each side, in pixels, up to 96: room for
    /// a display's rounded corners, which the time and the icons on the
    /// bar would otherwise run into. The Control Center's header there
    /// keeps the same room.
    #[key(range = 0..=Self::MOST_SIDE_ROOM)]
    pub side_room: u32,
    /// The battery's percentage is written on the bar.
    pub battery_percentage: bool,
    /// The cells of each page of home, columns by rows held upright, one
    /// of [`Mobile::HOME_GRIDS`]. Icons are as large as the cells let them
    /// be.
    #[key(one_of = Self::HOME_GRIDS)]
    pub home_grid: String,
    /// How large home's icons are within their cells, each a fifth smaller
    /// or larger than medium, and never so large that a name no longer
    /// fits under its icon. The dock's icons keep their own size.
    pub home_icon_size: IconSize,
    /// A search field under the dock, at the foot of the display; tapped,
    /// it brings Search in over home.
    pub home_search: bool,
    pub dock_style: DockStyle,
    /// The color of a solid dock, as "#rrggbb". The icons' names and
    /// marks are white or black, whichever shows better on it.
    pub dock_solid_color: String,
}

impl Mobile {
    pub const BAR_HEIGHTS: std::ops::RangeInclusive<u32> = 32..=64;
    pub const MOST_SIDE_ROOM: u32 = 96;
    pub const HOME_GRIDS: [&'static str; 8] =
        ["3x4", "4x3", "4x6", "5x4", "5x5", "5x6", "6x5", "6x6"];
    pub const MOST_DOCK_APPS: usize = 5;
}

impl Default for Mobile {
    fn default() -> Self {
        Self {
            clock_format: ClockFormat::System,
            bar_height: 40,
            side_room: 16,
            battery_percentage: false,
            home_grid: "4x6".to_owned(),
            home_icon_size: IconSize::Medium,
            home_search: true,
            dock_style: DockStyle::Transparent,
            dock_solid_color: "#000000".to_owned(),
        }
    }
}

impl Group for Mobile {
    const NAME: &'static str = "mobile";
}

/// How a clock writes the time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Choices)]
pub enum ClockFormat {
    /// As the panel's clock format says.
    #[serde(rename = "system")]
    System,
    #[serde(rename = "24h")]
    TwentyFourHour,
    #[serde(rename = "12h")]
    TwelveHour,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Choices)]
#[serde(rename_all = "kebab-case")]
pub enum IconSize {
    Small,
    Medium,
    Large,
}

/// A dock with no plate, its icons alone, or a bar along the whole edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Choices)]
#[serde(rename_all = "kebab-case")]
pub enum DockStyle {
    Transparent,
    Solid,
}

/// Where an icon of home is, counted from 0.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Keys)]
#[serde(rename_all = "kebab-case")]
pub struct HomePlace {
    /// An app's desktop file id, or "folder:" and a folder's id.
    pub key: String,
    pub page: u32,
    pub column: u32,
    pub row: u32,
}

/// Hardware keyboard layouts, XKB options, and key repeat, alongside
/// on-screen keyboard layout and typing preferences.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
pub struct Keyboard {
    /// The layouts of a hardware keyboard, in the order the layout
    /// shortcut goes through them, each an xkb layout or "layout+variant",
    /// as "us" or "de+nodeadkeys"; none for the system's keymap.
    pub layouts: Vec<String>,
    /// xkb options, as "ctrl:nocaps".
    pub xkb_options: Vec<String>,
    /// A held key types again after `repeat_delay` milliseconds, and then
    /// every `repeat_interval`.
    pub repeat: bool,
    pub repeat_delay: u32,
    pub repeat_interval: u32,
    /// The keys come up as a text field is touched; otherwise only when
    /// asked for, from the bar or with `meridian on-screen-keyboard on`.
    pub opens: bool,
    pub mode_landscape: KeysMode,
    pub mode_portrait: KeysMode,
    /// How tall the keys along the bottom are, docked, centered, split or
    /// one-handed, of the height that suits the display, from 0.7 to 1.5.
    #[key(range = Self::HEIGHTS)]
    pub height_landscape: f64,
    #[key(range = Self::HEIGHTS)]
    pub height_portrait: f64,
    /// How wide the centered keys are, in pixels, until resized the width
    /// that suits the display.
    pub centred_width_landscape: Option<u32>,
    pub centred_width_portrait: Option<u32>,
    pub floating_landscape: FloatingKeys,
    pub floating_portrait: FloatingKeys,
    /// The side the one-handed keys are narrowed to.
    pub one_handed_side: Side,
    /// Escape, Tab, Control, Alt and the arrows, as terminals and shortcuts
    /// need them, over every page but the one of control keys.
    pub extra_keys: bool,
    /// Digits over the letters. Without it, a long press on a key of the
    /// top row of letters types the digit its corner shows.
    pub number_row: bool,
    /// A finger moving from letter to letter without lifting types the word
    /// it traced, from the words of the layout's language.
    pub glide: bool,
    /// A line in the accent color follows the finger as it glides,
    /// thinning and fading behind it.
    pub glide_trail: bool,
    /// Over the keys while a word is tapped out, the words it may go on to
    /// or have been meant as, to tap in its place.
    pub completions: bool,
    /// Space after a word the lists do not have types the likeliest one
    /// meant in its place; Backspace right after puts it back.
    pub autocorrect: bool,
    /// Words held on the strip over the keys to keep them, glided and
    /// offered beside the lists' words in every language.
    pub words: Vec<String>,
}

impl Keyboard {
    pub const HEIGHTS: std::ops::RangeInclusive<f64> = 0.7..=1.5;
}

impl Default for Keyboard {
    fn default() -> Self {
        Self {
            layouts: Vec::new(),
            xkb_options: Vec::new(),
            repeat: true,
            repeat_delay: 500,
            repeat_interval: 30,
            opens: true,
            mode_landscape: KeysMode::Docked,
            mode_portrait: KeysMode::Docked,
            height_landscape: 1.0,
            height_portrait: 1.0,
            centred_width_landscape: None,
            centred_width_portrait: None,
            floating_landscape: FloatingKeys::default(),
            floating_portrait: FloatingKeys::default(),
            one_handed_side: Side::Right,
            extra_keys: false,
            number_row: false,
            glide: true,
            glide_trail: true,
            completions: true,
            autocorrect: true,
            words: Vec::new(),
        }
    }
}

impl Group for Keyboard {
    const NAME: &'static str = "keyboard";

    /// On a phone held on its side the keys float, so that the app keeps
    /// its whole height.
    fn default_on(device: Device) -> Self {
        Self {
            mode_landscape: if device == Device::Phone {
                KeysMode::Floating
            } else {
                KeysMode::Docked
            },
            ..Self::default()
        }
    }
}

/// Where the on-screen keys are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Choices)]
#[serde(rename_all = "kebab-case")]
pub enum KeysMode {
    /// Along the bottom of the display.
    Docked,
    /// Along the bottom, the keys a block in its middle.
    Centred,
    /// Where they were dragged.
    Floating,
    /// Along the bottom, in two halves for the thumbs.
    Split,
    /// Along the bottom, narrowed to one side for one hand.
    OneHanded,
}

/// The floating keys' place and size, in pixels: how far from the left
/// and the bottom of the display, how wide the keys and how tall their
/// rows; each unset until moved or resized.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
pub struct FloatingKeys {
    pub left: Option<i32>,
    pub bottom: Option<i32>,
    pub width: Option<i32>,
    pub row: Option<i32>,
}

/// The displays: how each set plugged in together was laid out, what each
/// is held to, night light and brightness.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
pub struct Displays {
    /// One layout for each set of displays plugged in together, gone back
    /// to whenever that set is plugged in again.
    pub layouts: Vec<Vec<KeptDisplay>>,
    /// The displays held to 8 bits a color channel, the link to them too,
    /// though they could show 10, wherever they are plugged in.
    pub eight_bit: Vec<DisplayIdentity>,
    /// The peak each display in HDR is drawn up to in place of the one its
    /// EDID says, for displays whose EDID is wrong. What is brighter is
    /// eased into that peak.
    pub hdr_peak: Vec<HdrPeak>,
    /// How bright what is not made for high dynamic range is shown on a
    /// display in HDR, in cd/m², from 80 to 480: most windows and the
    /// desktop itself.
    #[key(range = Self::SDR_BRIGHTNESS)]
    pub sdr_brightness: f64,
    /// The displays are shown warmer, with less blue, all the time or from
    /// one hour to another.
    pub night_light: bool,
    /// In kelvin, from 1700 to 6500: 6500 is the displays as they are,
    /// lower is warmer.
    #[key(range = Self::NIGHT_LIGHT_TEMPERATURES)]
    pub night_light_temperature: u32,
    /// From `night-light-from` to `night-light-to`, hours from 0 to 23,
    /// fading in and out over half an hour; otherwise all the time.
    pub night_light_scheduled: bool,
    #[key(range = 0..=Self::LAST_HOUR)]
    pub night_light_from: u32,
    #[key(range = 0..=Self::LAST_HOUR)]
    pub night_light_to: u32,
    /// For the displays that have it turned on.
    pub variable_refresh_rate: VariableRefreshRate,
    /// While a display's refresh rate follows a fullscreen window, the
    /// pointer is shown with the window's frames. On, it is shown on its
    /// own as it moves, up to the display's top rate, which changes the
    /// rate as it moves and can make some displays flicker.
    pub full_rate_pointer: bool,
    /// A window with nothing over it, as a video or a game, is shown by the
    /// display from its own buffer, without being drawn into the rest.
    /// Off, every window is drawn, which can help a display that flickers.
    pub overlay_planes: bool,
    /// The brightness of external displays is set over DDC/CI, for those
    /// that take it. Off, their buses are never opened.
    pub external_brightness: bool,
    /// When the brightness of one display is set, every other display is
    /// set to the same level.
    pub same_brightness: bool,
    /// The lowest brightness, from 0 to 0.5, where sliders and keys stop.
    #[key(range = 0.0..=Self::MOST_LOWEST_BRIGHTNESS)]
    pub lowest_brightness: f64,
    /// On a computer with a light sensor, the built-in display grows
    /// brighter in bright light and dimmer in the dark. Setting the
    /// brightness while it is on moves where it settles, kept as
    /// [`LearnedBrightness`].
    pub auto_brightness: bool,
    /// The displays whose brightness is not set, by connector, such as
    /// DP-1.
    pub brightness_off: Vec<String>,
}

impl Displays {
    pub const SDR_BRIGHTNESS: std::ops::RangeInclusive<f64> = 80.0..=480.0;
    pub const NIGHT_LIGHT_TEMPERATURES: std::ops::RangeInclusive<u32> = 1700..=6500;
    pub const LAST_HOUR: u32 = 23;
    pub const MOST_LOWEST_BRIGHTNESS: f64 = 0.5;
}

impl Default for Displays {
    fn default() -> Self {
        Self {
            layouts: Vec::new(),
            eight_bit: Vec::new(),
            hdr_peak: Vec::new(),
            sdr_brightness: 203.0,
            night_light: false,
            night_light_temperature: 4000,
            night_light_scheduled: false,
            night_light_from: 20,
            night_light_to: 6,
            variable_refresh_rate: VariableRefreshRate::Fullscreen,
            full_rate_pointer: false,
            overlay_planes: true,
            external_brightness: true,
            same_brightness: false,
            lowest_brightness: 0.0,
            auto_brightness: false,
            brightness_off: Vec::new(),
        }
    }
}

impl Group for Displays {
    const NAME: &'static str = "displays";
}

/// When a display's refresh rate follows what it shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Choices)]
#[serde(rename_all = "kebab-case")]
pub enum VariableRefreshRate {
    /// Only while a fullscreen window is on the display, so the desktop
    /// itself refreshes at a steady rate.
    Fullscreen,
    Always,
}

/// Which display is which, across restarts and replugging.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Keys)]
#[serde(default)]
pub struct DisplayIdentity {
    pub connector: String,
    pub make: String,
    pub model: String,
    pub serial: String,
}

impl DisplayIdentity {
    /// Displays of one model tell apart by serial number, or else by where
    /// they are plugged in.
    pub fn same_as(&self, other: &Self) -> bool {
        self.make == other.make
            && self.model == other.model
            && self.serial == other.serial
            && (!self.serial.is_empty() || self.connector == other.connector)
    }
}

/// A display as it was kept in a layout.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Keys)]
#[serde(rename_all = "kebab-case")]
pub struct KeptDisplay {
    pub identity: DisplayIdentity,
    pub enabled: bool,
    /// 0 by 0 for the mode it comes in.
    pub width: i32,
    pub height: i32,
    /// In mHz; 0 for whatever the display does at that size.
    pub refresh: i32,
    pub x: i32,
    pub y: i32,
    /// A `wl_output` transform.
    pub transform: u32,
    pub scale: f64,
    pub primary: bool,
    pub variable_refresh_rate: bool,
    pub hdr: bool,
}

/// A display's peak in HDR, in cd/m².
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Keys)]
pub struct HdrPeak {
    pub identity: DisplayIdentity,
    pub peak: f64,
}

/// The shortcuts the desktop takes before the window in front sees the
/// keys.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
pub struct Shortcuts {
    /// The accelerators of each action set by hand, by its name, as
    /// "<Super>Return"; an action not listed has its defaults, one listed
    /// with none has no shortcut.
    pub actions: BTreeMap<String, Vec<String>>,
    /// Commands of one's own, each on its accelerator.
    pub custom: Vec<CustomShortcut>,
    /// The shortcuts apps were allowed, which they asked for through the
    /// portal.
    pub apps: Vec<AppShortcut>,
}

impl Shortcuts {
    /// Each action's accelerators unless set by hand; an action not here
    /// has none.
    pub const DEFAULTS: &[(&str, &[&str])] = &[
        ("terminal", &["<Super>Return"]),
        ("home-folder", &["<Super>e"]),
        ("lock-screen", &["<Super>l"]),
        ("overview", &["<Super>s"]),
        ("show-desktop", &["<Super>d"]),
        ("scratchpad", &["<Super>Above_Tab"]),
        ("move-to-scratchpad", &["<Shift><Super>Above_Tab"]),
        ("tile-left", &["<Super>Left"]),
        ("tile-right", &["<Super>Right"]),
        ("toggle-fullscreen", &["<Super>f"]),
        ("show-apps", &["<Super>a"]),
        ("search", &["<Super>x"]),
        ("screenshot", &["Print"]),
        ("screenshot-screen", &["<Control>Print"]),
        ("screenshot-window", &["<Shift>Print"]),
        ("record-screen", &["<Control><Shift>Print"]),
        ("clipboard-history", &["<Super>v"]),
        ("emoji-picker", &["<Super>period"]),
        ("pick-color", &["<Shift><Super>c"]),
        ("restore-shortcuts", &["<Super>Escape", "<Super>Insert"]),
        ("performance-overlay", &["<Shift><Super>F12"]),
        ("toggle-style", &["<Control><Super>t"]),
        ("volume-up", &["XF86AudioRaiseVolume"]),
        ("volume-down", &["XF86AudioLowerVolume"]),
        ("volume-mute", &["XF86AudioMute"]),
        ("mic-mute", &["XF86AudioMicMute"]),
        ("brightness-up", &["XF86MonBrightnessUp"]),
        ("brightness-down", &["XF86MonBrightnessDown"]),
        ("play-pause", &["XF86AudioPlay", "XF86AudioPause"]),
        ("next-track", &["XF86AudioNext"]),
        ("previous-track", &["XF86AudioPrev"]),
        ("close", &["<Alt>F4"]),
        ("switch-applications", &["<Super>Tab", "<Alt>Tab"]),
        (
            "switch-applications-backward",
            &["<Shift><Super>Tab", "<Shift><Alt>Tab"],
        ),
        ("switch-group", &["<Alt>Above_Tab"]),
        ("switch-group-backward", &["<Shift><Alt>Above_Tab"]),
        ("minimize", &["<Super>h"]),
        ("maximize", &["<Super>Up"]),
        ("unmaximize", &["<Super>Down", "<Alt>F5"]),
        ("toggle-maximized", &["<Alt>F10"]),
        ("switch-input-source", &["<Super>space", "XF86Keyboard"]),
        (
            "switch-input-source-backward",
            &["<Shift><Super>space", "<Shift>XF86Keyboard"],
        ),
        (
            "switch-to-workspace-left",
            &["<Super>Page_Up", "<Super><Alt>Left"],
        ),
        (
            "switch-to-workspace-right",
            &["<Super>Page_Down", "<Super><Alt>Right"],
        ),
        ("switch-to-workspace-last", &["<Super>End"]),
        (
            "move-to-workspace-left",
            &["<Shift><Super>Page_Up", "<Shift><Super><Alt>Left"],
        ),
        (
            "move-to-workspace-right",
            &["<Shift><Super>Page_Down", "<Shift><Super><Alt>Right"],
        ),
        ("move-to-workspace-last", &["<Shift><Super>End"]),
        ("switch-to-workspace-1", &["<Super>Home"]),
        ("move-to-workspace-1", &["<Shift><Super>Home"]),
    ];

    /// The accelerators `action` has by default.
    pub fn defaults_of(action: &str) -> Vec<String> {
        Self::DEFAULTS
            .iter()
            .find(|(name, _)| *name == action)
            .map(|(_, defaults)| defaults.iter().map(|&text| text.to_owned()).collect())
            .unwrap_or_default()
    }

    /// The accelerators of `action`: as set by hand, else its defaults.
    pub fn of(&self, action: &str) -> Vec<String> {
        self.actions
            .get(action)
            .cloned()
            .unwrap_or_else(|| Self::defaults_of(action))
    }

    /// Whether `action` has accelerators set by hand.
    pub fn is_set(&self, action: &str) -> bool {
        self.actions.contains_key(action)
    }

    /// Gives `action` `accelerators`, by hand unless they are its defaults.
    pub fn set(&mut self, action: &str, accelerators: Vec<String>) {
        if accelerators == Self::defaults_of(action) {
            self.actions.remove(action);
        } else {
            self.actions.insert(action.to_owned(), accelerators);
        }
    }
}

impl Group for Shortcuts {
    const NAME: &'static str = "shortcuts";
}

/// A command of one's own on a shortcut; without a command or an
/// accelerator it is off.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
pub struct CustomShortcut {
    pub name: String,
    pub command: String,
    pub accelerator: String,
}

impl CustomShortcut {
    /// Its name, else its command.
    pub fn title(&self) -> &str {
        if self.name.is_empty() {
            &self.command
        } else {
            &self.name
        }
    }
}

/// A shortcut an app was allowed: the app's id, the shortcut's own, what
/// it does, and its accelerator, empty when it has none.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
pub struct AppShortcut {
    pub app_id: String,
    pub id: String,
    pub description: String,
    pub accelerator: String,
}

/// The desktop's wallpaper: a picture for each style, over colors.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
pub struct Wallpaper {
    /// The picture shown, by its URI; empty for none, the colors alone.
    pub picture: String,
    /// The picture shown with the dark style, by its URI; empty for the
    /// same as the light style's.
    pub dark_picture: String,
    /// How a picture is laid on a display.
    pub placement: Placement,
    /// What shows around a picture that does not cover a display, or in
    /// place of one, as "#rrggbb".
    pub color: String,
    /// Where the colors are shaded, the color this one meets.
    pub second_color: String,
    pub shading: Shading,
}

impl Wallpaper {
    /// Shows `light` with the light style and `dark` with the dark one; a
    /// picture shown where none was laid is laid zoomed.
    pub fn show(&mut self, light: &str, dark: &str) {
        light.clone_into(&mut self.picture);
        dark.clone_into(&mut self.dark_picture);
        if !light.is_empty() && self.placement == Placement::None {
            self.placement = Placement::Zoomed;
        }
    }
}

impl Default for Wallpaper {
    fn default() -> Self {
        Self {
            picture: String::new(),
            dark_picture: String::new(),
            placement: Placement::Zoomed,
            color: "#023c88".to_owned(),
            second_color: "#5789ca".to_owned(),
            shading: Shading::Solid,
        }
    }
}

impl Group for Wallpaper {
    const NAME: &'static str = "wallpaper";
}

/// How a wallpaper's picture is laid on a display.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Choices)]
#[serde(rename_all = "kebab-case")]
pub enum Placement {
    /// Not shown.
    None,
    /// Repeated from the top left.
    Tiled,
    /// At its own size, in the middle.
    Centered,
    /// As large as fits whole.
    Scaled,
    /// Filling the display, out of proportion.
    Stretched,
    /// Filling the display, cropped.
    Zoomed,
    /// Filling the whole layout, cropped, each display showing its part.
    Spanned,
}

/// How a wallpaper's colors meet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Choices)]
#[serde(rename_all = "kebab-case")]
pub enum Shading {
    /// The first color alone.
    Solid,
    /// From the first color on the left to the second on the right.
    Horizontal,
    /// From the first color at the top to the second at the bottom.
    Vertical,
}

/// The fonts text is set in, each a description as "Sans 11": families,
/// styles and a size in points, and how glyphs are drawn.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
pub struct Fonts {
    /// Apps' and the desktop's own text.
    pub interface: String,
    /// What documents are read in.
    pub document: String,
    pub monospace: String,
    /// Windows' titles; empty for the interface font in bold.
    pub titlebar: String,
    /// How far glyphs are fitted to the pixels.
    pub hinting: Hinting,
    pub antialiasing: Antialiasing,
    /// How much larger than chosen all text is, from 0.5 to 3.
    #[key(range = Self::TEXT_SCALING)]
    pub text_scaling: f64,
}

impl Fonts {
    pub const TEXT_SCALING: std::ops::RangeInclusive<f64> = 0.5..=3.0;
}

impl Default for Fonts {
    fn default() -> Self {
        Self {
            interface: "Manrope, Roboto 11".to_owned(),
            document: "Sans 11".to_owned(),
            monospace: "Monospace 11".to_owned(),
            titlebar: String::new(),
            hinting: Hinting::Slight,
            antialiasing: Antialiasing::Grayscale,
            text_scaling: 1.0,
        }
    }
}

impl Group for Fonts {
    const NAME: &'static str = "fonts";
}

/// How far glyphs are fitted to the pixel grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Choices)]
#[serde(rename_all = "kebab-case")]
pub enum Hinting {
    None,
    Slight,
    Medium,
    Full,
}

impl Hinting {
    /// As toolkits name it.
    pub fn name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Slight => "slight",
            Self::Medium => "medium",
            Self::Full => "full",
        }
    }
}

/// How the edges of glyphs are smoothed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Choices)]
#[serde(rename_all = "kebab-case")]
pub enum Antialiasing {
    None,
    Grayscale,
    /// By the display's red, green and blue apart.
    Subpixel,
}

/// The themes of apps, icons and the pointer, each by its folder's name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
pub struct Themes {
    /// GTK 3 apps' theme. One with a dark variant of its own, its name
    /// with "-dark" after it, shows that with the dark style.
    pub gtk: String,
    pub icons: String,
    /// The pointer's.
    pub cursor: String,
    /// The pointer's with the dark style; empty for the same as with the
    /// light one.
    pub dark_cursor: String,
    /// How large the pointer is, in logical pixels.
    pub cursor_size: u32,
}

impl Themes {
    /// The pointer's theme with the dark style or the light one.
    pub fn cursor_of(&self, dark: bool) -> &str {
        if dark && !self.dark_cursor.is_empty() {
            &self.dark_cursor
        } else {
            &self.cursor
        }
    }
}

impl Default for Themes {
    fn default() -> Self {
        Self {
            gtk: "Adwaita".to_owned(),
            icons: "Meridian".to_owned(),
            cursor: "Meridian".to_owned(),
            dark_cursor: String::new(),
            cursor_size: 24,
        }
    }
}

impl Group for Themes {
    const NAME: &'static str = "themes";
}

/// The border round windows with round corners: floating ones, and tiled
/// and maximized ones while window gaps are on. Fullscreen and square
/// windows get none.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
pub struct WindowBorders {
    pub enabled: bool,
    /// A neutral border that follows the style, the same on every window;
    /// off, `focused` and `others` color it.
    pub default_colors: bool,
    /// In pixels, from 1 to 4. Tiled and maximized windows are made
    /// smaller by it, for the border to fit their place.
    #[key(range = Self::WIDTH)]
    pub width: u32,
    pub focused: BorderGradient,
    /// Every window's but the focused one.
    pub others: BorderGradient,
}

impl WindowBorders {
    pub const WIDTH: std::ops::RangeInclusive<u32> = 1..=4;
}

impl Default for WindowBorders {
    fn default() -> Self {
        Self {
            enabled: true,
            default_colors: true,
            width: 1,
            focused: BorderGradient {
                start: "#3584e4".to_owned(),
                end: "#9141ac".to_owned(),
                angle: 45,
            },
            others: BorderGradient::default(),
        }
    }
}

impl Group for WindowBorders {
    const NAME: &'static str = "window-borders";
}

/// A gradient from `start` to `end`, each `#rrggbb`, at `angle` degrees: 0
/// runs left to right, 90 top to bottom. The same color twice is a plain
/// border.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Keys)]
#[serde(default)]
pub struct BorderGradient {
    pub start: String,
    pub end: String,
    pub angle: u32,
}

impl Default for BorderGradient {
    fn default() -> Self {
        Self {
            start: "#77767b".to_owned(),
            end: "#77767b".to_owned(),
            angle: 0,
        }
    }
}

/// How the desktop moves.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
pub struct Motion {
    /// Windows open, close and change size with short animations, as the
    /// dock, the top bar and its menus come and go.
    pub animations: bool,
    /// A multiple of the animations' usual speed, from 0.25 to 4.
    #[key(range = Self::SPEED)]
    pub speed: f64,
    pub minimize_effect: MinimizeEffect,
    /// Less motion: windows stay where they are, and only fade. Apps are
    /// told the same.
    pub reduced_motion: bool,
}

impl Motion {
    pub const SPEED: std::ops::RangeInclusive<f64> = 0.25..=4.0;
}

impl Default for Motion {
    fn default() -> Self {
        Self {
            animations: true,
            speed: 1.0,
            minimize_effect: MinimizeEffect::Scale,
            reduced_motion: false,
        }
    }
}

impl Group for Motion {
    const NAME: &'static str = "motion";
}

/// How a window goes into its dock icon and comes back.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, Choices)]
#[serde(rename_all = "kebab-case")]
pub enum MinimizeEffect {
    /// Shrunk into it.
    #[default]
    Scale,
    /// Bent down into it, as through a funnel, when the icon is below.
    MagicLamp,
}

/// The glass of the dock, the top bar's islands, the menus and the
/// shell's cards.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
pub struct Glass {
    /// What is behind shows through them blurred; otherwise they are
    /// solid.
    pub enabled: bool,
    /// From 0, frosted, to 1, as clear as keeps text over glass readable:
    /// what is behind is blurred less, and dark glass darkens it less.
    #[key(range = 0.0..=1.0)]
    pub clarity: f64,
    /// From 0, straight through, to 1: how far glass bends what is behind
    /// it along its edges, 0.5 as far as a convex glass edge would.
    #[key(range = 0.0..=1.0)]
    pub refraction: f64,
    /// The edges show what lies just outside the glass, compressed into
    /// them; otherwise what lies further in, folded along the bevel.
    pub refraction_outward: bool,
    /// The tint of glass, the shell's and what the compositor draws, is
    /// mixed slightly with the accent color; rims and text are left as
    /// they are.
    pub tint: bool,
    /// From 0, just seen, to 1, the most glass is tinted, which is still
    /// slight.
    #[key(range = 0.0..=1.0)]
    pub tint_strength: f64,
}

impl Default for Glass {
    fn default() -> Self {
        Self {
            enabled: true,
            clarity: 0.0,
            refraction: 0.5,
            refraction_outward: false,
            tint: false,
            tint_strength: 0.5,
        }
    }
}

impl Group for Glass {
    const NAME: &'static str = "glass";
}

/// The plain surfaces apps are drawn on, and the shell's while it has no
/// glass: windows, their sidebars, cards and menus.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
pub struct Surfaces {
    /// They are mixed slightly with the accent color; text and lines are
    /// left as they are.
    pub tint: bool,
    /// From 0, just seen, to 1, the most surfaces are tinted, which is
    /// still slight.
    #[key(range = 0.0..=1.0)]
    pub tint_strength: f64,
    /// Floating elements and boxed cards cast a soft shadow; off keeps
    /// every part flat.
    pub shadows: bool,
}

impl Default for Surfaces {
    fn default() -> Self {
        Self {
            tint: false,
            tint_strength: 0.5,
            shadows: true,
        }
    }
}

impl Group for Surfaces {
    const NAME: &'static str = "surfaces";
}

/// The style apps and the desktop are drawn in, and its accent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
pub struct Appearance {
    pub style: Style,
    /// The dark style turns on each day at `dark_style_from` and back to
    /// the light one at `dark_style_until`, both minutes after midnight;
    /// either can still be chosen by hand in between.
    pub dark_style_scheduled: bool,
    #[key(range = 0..=Notifications::LAST_MINUTE)]
    pub dark_style_from: u32,
    #[key(range = 0..=Notifications::LAST_MINUTE)]
    pub dark_style_until: u32,
    pub accent: Accent,
    /// The accent is taken from the wallpaper, a color for each style,
    /// in place of `accent`.
    pub accent_from_wallpaper: bool,
    /// The dock, the top bar and its menus stay dark in the light style
    /// too.
    pub shell_dark: bool,
    /// How round corners are: windows, every part in them and the shell's.
    pub corners: Corners,
    /// Corners are circular arcs, not curves easing into their sides.
    pub simple_corners: bool,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            style: Style::Light,
            dark_style_scheduled: false,
            dark_style_from: 20 * 60,
            dark_style_until: 7 * 60,
            accent: Accent::Teal,
            accent_from_wallpaper: false,
            shell_dark: false,
            corners: Corners::Default,
            simple_corners: false,
        }
    }
}

impl Group for Appearance {
    const NAME: &'static str = "appearance";
}

/// How round corners are, each step a share of the radii parts are drawn
/// with by default.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, Choices)]
#[serde(rename_all = "kebab-case")]
pub enum Corners {
    None,
    Small,
    #[default]
    Default,
    Large,
    Largest,
}

impl Corners {
    pub const ALL: [Self; 5] = [
        Self::None,
        Self::Small,
        Self::Default,
        Self::Large,
        Self::Largest,
    ];

    /// As its settings name it.
    pub fn name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Small => "small",
            Self::Default => "default",
            Self::Large => "large",
            Self::Largest => "largest",
        }
    }

    /// What every radius is multiplied by.
    pub fn scale(self) -> f32 {
        match self {
            Self::None => 0.0,
            Self::Small => 0.5,
            Self::Default => 1.0,
            Self::Large => 1.5,
            Self::Largest => 2.0,
        }
    }
}

/// The light style or the dark one.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, Choices)]
#[serde(rename_all = "kebab-case")]
pub enum Style {
    #[default]
    Light,
    Dark,
}

/// One of the named accents.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, Choices)]
#[serde(rename_all = "kebab-case")]
pub enum Accent {
    #[default]
    Teal,
    Blue,
    Violet,
    Pink,
    Orange,
    Amber,
    Green,
    Slate,
}

impl Accent {
    pub const ALL: [Self; 8] = [
        Self::Teal,
        Self::Blue,
        Self::Violet,
        Self::Pink,
        Self::Orange,
        Self::Amber,
        Self::Green,
        Self::Slate,
    ];

    /// As its settings name it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Teal => "teal",
            Self::Blue => "blue",
            Self::Violet => "violet",
            Self::Pink => "pink",
            Self::Orange => "orange",
            Self::Amber => "amber",
            Self::Green => "green",
            Self::Slate => "slate",
        }
    }

    /// The accent of that name, if there is one.
    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|accent| accent.name() == name)
    }
}

/// The accents the shell took from the wallpaper, as `#rrggbb`: one for
/// the light style and one for the dark, each empty where the picture has
/// next to no color or there is none.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Keys)]
#[serde(default, rename_all = "kebab-case")]
pub struct WallpaperAccent {
    pub light: String,
    pub dark: String,
}

impl Group for WallpaperAccent {
    const NAME: &'static str = "wallpaper-accent";
    const STATE: bool = true;
}
