//! The desktop's settings, as Meridian uses them: how windows look and move,
//! and how input behaves. The session keeps them in `GSettings`.

mod rules;
mod session;
mod shortcuts;
mod style;

pub use self::rules::{WindowRule, window_rule};
pub(crate) use self::session::{SettingsTold, Watcher};
pub use self::shortcuts::{
    ACTION_NAMES, Action, Modifiers, ShellAction, Shortcut, Side, WorkspaceTarget,
    default_shortcuts, lower, parse_accelerator,
};
/// How each set of displays was kept, which `meridian output` and the
/// settings app keep too.
pub use meridian_displays::layouts as displays;
pub use meridian_displays::{eight_bit, hdr_peak};

use std::time::Duration;

pub use crate::render::text::Hinting;
use crate::{animation::Spring, render::canvas::model::Pace};

/// Everything Meridian follows of the session's settings.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Desktop {
    pub look: Look,
    pub animations: Animations,
    pub input: Input,
    pub workspaces: WorkspaceCount,
    /// How each set of displays was kept.
    pub layouts: Vec<displays::Layout>,
    /// Displays held to 8 bits a color channel though they could show 10.
    pub eight_bit: Vec<displays::Identity>,
    /// Where SDR white sits on displays in HDR, in cd/m²; none without the
    /// displays' settings.
    pub sdr_brightness: Option<f64>,
    /// Displays in HDR drawn up to a peak, in cd/m², in place of their
    /// EDID's.
    pub hdr_peaks: Vec<(displays::Identity, f64)>,
    /// Displays that have a variable refresh rate turned on use it all the
    /// time, not only while a window fills them.
    pub variable_refresh_rate_always: bool,
    /// The pointer is shown as it moves over a window the refresh rate
    /// follows, decoupled from the window's frame rate.
    pub full_rate_pointer: bool,
    /// Every window is drawn into the frame, none shown on an overlay
    /// plane.
    pub overlay_planes_off: bool,
    /// Minimized windows keep drawing, and docks are given their pictures
    /// again as they change.
    pub live_previews: bool,
    pub behaviour: Behaviour,
    /// The shell is made of glass, and so is what the overview shows behind
    /// its cards: the wallpaper, blurred.
    pub glass: bool,
    /// How clear glass is, from 0 for frosted to 1 for as clear as it gets.
    pub glass_clarity: f64,
    /// Applied to windows as they open, in order.
    pub window_rules: Vec<WindowRule>,
    pub night_light: NightLight,
    pub auto_brightness: AutoBrightness,
    pub vibration: Vibration,
}

/// Which touches the vibration motor is felt for, on a device that has one,
/// and how strongly.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Vibration {
    pub long_press: bool,
    pub edges: bool,
    pub keys: bool,
    pub controls: bool,
    /// Of the most the motor does.
    pub strength: f64,
}

impl Default for Vibration {
    fn default() -> Self {
        Self {
            long_press: true,
            edges: true,
            keys: true,
            controls: true,
            strength: 1.0,
        }
    }
}

/// The built-in display's brightness following the light sensor.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct AutoBrightness {
    pub enabled: bool,
    /// Added to the lightness the light calls for, from -1 to 1.
    pub offset: f64,
    /// The lowest level the brightness is set to, from 0 to 1.
    pub lowest: f64,
}

/// The displays shown warmer, all the time or from one hour of the day to
/// another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NightLight {
    pub enabled: bool,
    /// In kelvin.
    pub temperature: u32,
    /// Only from `from` to `to`, hours of the day; else all the time.
    pub scheduled: bool,
    pub from: u32,
    pub to: u32,
}

impl Default for NightLight {
    fn default() -> Self {
        Self {
            enabled: false,
            temperature: 4000,
            scheduled: false,
            from: 20,
            to: 6,
        }
    }
}

/// How windows answer the pointer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Behaviour {
    /// Super and the right button resize a window; otherwise the middle
    /// button does.
    pub resize_with_right_button: bool,
    /// A window dropped against an output's side covers half of it, a
    /// quarter at its corners, all of it at its top.
    pub edge_tiling: bool,
    pub tile_gaps: TileGaps,
    /// Opens each new window offset down and across from the previous one
    /// instead of centering it on the output.
    pub cascade_windows: bool,
    /// A window opened by a program run from a terminal takes the
    /// terminal's place until it closes.
    pub swallow_terminals: bool,
    /// How long the screen is in use each day, and each app, is kept.
    pub screen_time: bool,
    /// The pointer resting on a maximize button shows the ways the window
    /// can lie on its output.
    pub snap_layouts: bool,
    /// Pushing the pointer into an output's top left corner opens the
    /// overview, and closes it.
    pub hot_corner: bool,
    /// The top bar and the dock fade out while the overview is open.
    pub overview_hides_top_bar: bool,
    pub overview_hides_dock: bool,
    /// How fast frames come, in a corner of every output.
    pub performance_overlay: bool,
    /// The focused app gets most of the CPU while it is busy, where the
    /// system lets it.
    pub cpu_for_focused_app: bool,
    /// The focused app keeps most of the graphics memory, where the system
    /// lets it.
    pub vram_for_focused_app: bool,
    /// Num Lock is locked as the session starts.
    pub num_lock_at_start: bool,
    /// The built-in display keeps its orientation as the device turns.
    pub rotation_locked: bool,
    /// Opens the on-screen keyboard automatically when a text field is
    /// touched.
    pub on_screen_keyboard_opens: bool,
    /// The on-screen keyboard stays up until sent down by hand: a text
    /// field going out of use or a key typed on a hardware keyboard leaves
    /// it up.
    pub on_screen_keyboard_pinned: bool,
    /// The built-in display, or the only one, is in the Mobile layout: it
    /// holds every app's window filling it.
    pub mobile_layout: bool,
    /// A handle marks the bottom edge of the Mobile display, apps ending
    /// a strip above it: how tall the strip is and how wide the handle.
    pub gesture_handle: Option<GestureHandle>,
    /// The session runs on a phone or a tablet, whose power button turns
    /// the screen off and on instead of suspending.
    pub handheld: bool,
    /// Two taps on a handheld's dark screen light it.
    pub double_tap_to_wake: bool,
    /// One finger from the bottom edge of a touchscreen stands in for three:
    /// up and held, the overview; along it, the workspaces.
    pub bottom_edge_gestures: bool,
    /// The pointer hides as a key types, until a pointing device is used.
    pub pointer_hides_while_typing: bool,
    /// The pointer hides once it has lain still this long, until a pointing
    /// device is used.
    pub pointer_hides_when_still: Option<Duration>,
    /// What the power button does where Meridian takes it from logind.
    pub power_button: PowerButton,
}

/// The handle over the bottom edge of the Mobile display.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GestureHandle {
    /// How tall the strip along the bottom that apps end above is, the
    /// handle centered in it.
    pub room: i32,
    /// How wide the handle is.
    pub width: i32,
}

impl GestureHandle {
    /// How tall the strip can be made, and how wide the handle.
    pub const ROOMS: (i32, i32) = (20, 40);
    pub const WIDTHS: (i32, i32) = (80, 240);
}

impl Default for GestureHandle {
    fn default() -> Self {
        Self {
            room: 20,
            width: 160,
        }
    }
}

impl Default for Behaviour {
    fn default() -> Self {
        Self {
            resize_with_right_button: true,
            edge_tiling: true,
            tile_gaps: TileGaps { inner: 8, outer: 8 },
            cascade_windows: false,
            swallow_terminals: false,
            screen_time: false,
            snap_layouts: true,
            hot_corner: true,
            overview_hides_top_bar: false,
            overview_hides_dock: false,
            performance_overlay: false,
            cpu_for_focused_app: true,
            vram_for_focused_app: true,
            num_lock_at_start: true,
            rotation_locked: false,
            on_screen_keyboard_opens: true,
            on_screen_keyboard_pinned: false,
            mobile_layout: false,
            gesture_handle: Some(GestureHandle::default()),
            handheld: false,
            double_tap_to_wake: false,
            bottom_edge_gestures: false,
            pointer_hides_while_typing: false,
            pointer_hides_when_still: None,
            power_button: PowerButton::Suspend,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerButton {
    Suspend,
    PowerOff,
}

impl PowerButton {
    fn parse(value: &str) -> Self {
        if value == "power-off" {
            Self::PowerOff
        } else {
            Self::Suspend
        }
    }
}

/// Room kept around tiled windows, in pixels: between two of them, and to
/// the edges of the area they tile.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TileGaps {
    pub inner: i32,
    pub outer: i32,
}

/// How many workspaces there are.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum WorkspaceCount {
    /// One more than those with windows: an empty one waits at the end, and
    /// others go once they are empty and left.
    #[default]
    Dynamic,
    Fixed(usize),
}

/// What the desktop looks like.
#[derive(Debug, Clone, PartialEq)]
pub struct Look {
    pub wallpaper: Wallpaper,
    pub dark: bool,
    pub buttons: ButtonLayout,
    /// A Pango font description.
    pub title_font: String,
    /// Where the titlebar buttons' icons come from.
    pub icon_theme: String,
    /// What the desktop picks things out in, `0xRRGGBB`.
    pub accent: u32,
    /// How far glass' tints are mixed with the accent, 0 for not at all.
    pub glass_tint: f32,
    /// The pointer's theme, and its size in logical pixels; empty and 0
    /// for those the environment names.
    pub cursor_theme: String,
    pub cursor_size: u32,
    pub hinting: Hinting,
    /// The line around round windows; none without settings that ask
    /// for one.
    pub border: Option<WindowBorder>,
}

impl Default for Look {
    fn default() -> Self {
        Self {
            wallpaper: Wallpaper::default(),
            dark: false,
            buttons: ButtonLayout::default(),
            title_font: "Adwaita Sans Bold 11".to_owned(),
            icon_theme: "Adwaita".to_owned(),
            accent: meridian_accent::LIBADWAITA[0].color,
            glass_tint: 0.0,
            cursor_theme: String::new(),
            cursor_size: 0,
            hinting: Hinting::default(),
            border: None,
        }
    }
}

/// The line drawn around round windows' content.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindowBorder {
    /// In logical pixels.
    pub width: i32,
    /// The focused window's and the others', or none for the style's
    /// neutral one on every window.
    pub colors: Option<[BorderGradient; 2]>,
}

impl WindowBorder {
    /// The neutral line of the style, premultiplied: dark on light, light
    /// on dark, faint either way.
    pub fn neutral(dark: bool) -> BorderGradient {
        let color = if dark {
            [0.12, 0.12, 0.12, 0.12]
        } else {
            [0.0, 0.0, 0.0, 0.12]
        };
        BorderGradient {
            start: color,
            end: color,
            angle: 0.0,
        }
    }
}

/// Colors a border shades through, premultiplied, from `start` to `end`
/// along `angle` degrees: 0 from left to right, 90 from top to bottom.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BorderGradient {
    pub start: [f32; 4],
    pub end: [f32; 4],
    pub angle: f64,
}

pub use meridian_style::LOGIN_BACKDROP as BACKDROP;

/// What shows where no window is: a color or two, and a picture on them.
#[derive(Debug, Clone, PartialEq)]
pub struct Wallpaper {
    /// As 0..1 RGBA.
    pub primary: [f32; 4],
    /// Where the shading ends.
    pub secondary: [f32; 4],
    pub shading: Shading,
    /// The picture's URI, empty for none.
    pub picture: String,
    /// The picture shown with the dark style, when it has its own.
    pub dark_picture: String,
    pub placement: Placement,
}

impl Default for Wallpaper {
    fn default() -> Self {
        Self {
            primary: [0.0, 0.0, 0.0, 1.0],
            secondary: [0.0, 0.0, 0.0, 1.0],
            shading: Shading::Solid,
            picture: String::new(),
            dark_picture: String::new(),
            placement: Placement::Zoomed,
        }
    }
}

impl Wallpaper {
    /// The URI of the picture shown in this style, if any is.
    pub fn picture_uri(&self, dark: bool) -> Option<&str> {
        let uri = if dark && !self.dark_picture.is_empty() {
            &self.dark_picture
        } else {
            &self.picture
        };
        (!uri.is_empty() && self.placement != Placement::None).then_some(uri)
    }

    /// Whether a picture is drawn on it as on `other`, the pictures named
    /// aside.
    #[expect(
        clippy::float_cmp,
        reason = "colours read from the settings, the same when unchanged"
    )]
    pub fn draws_as(&self, other: &Self) -> bool {
        self.primary == other.primary
            && self.secondary == other.secondary
            && self.shading == other.shading
            && self.placement == other.placement
    }
}

/// How the colors of a wallpaper meet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shading {
    Solid,
    /// From the primary color on the left to the secondary on the right.
    Horizontal,
    /// From the primary color at the top to the secondary at the bottom.
    Vertical,
}

impl Shading {
    /// From the session's `color-shading-type`.
    pub fn parse(value: &str) -> Self {
        match value {
            "horizontal" => Self::Horizontal,
            "vertical" => Self::Vertical,
            _ => Self::Solid,
        }
    }
}

/// How a wallpaper's picture is laid on an output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    /// Not shown.
    None,
    /// Repeated from the top left.
    Tiled,
    /// At its own size, in the middle.
    Centered,
    /// As large as fits whole.
    Scaled,
    /// Filling the output, out of proportion.
    Stretched,
    /// Filling the output, cropped.
    Zoomed,
    /// Filling the whole layout, cropped, each output showing its part.
    Spanned,
}

impl Placement {
    /// From the session's `picture-options`.
    pub fn parse(value: &str) -> Self {
        match value {
            "none" => Self::None,
            "wallpaper" => Self::Tiled,
            "centered" => Self::Centered,
            "scaled" => Self::Scaled,
            "stretched" => Self::Stretched,
            "spanned" => Self::Spanned,
            _ => Self::Zoomed,
        }
    }
}

/// How windows go between states.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Animations {
    pub enabled: bool,
    /// How many times faster than usual they play.
    pub speed: f64,
    pub minimize: MinimizeEffect,
    /// Asked for less motion: windows stay where they are, and only fade.
    pub reduced: bool,
}

impl Animations {
    /// How many times faster than usual they play: at the speed set, and
    /// infinitely, there at once, when animations are off.
    pub fn pace(&self) -> f64 {
        if self.enabled {
            self.speed
        } else {
            f64::INFINITY
        }
    }

    /// How the animations clients start on their canvases play.
    pub fn canvas_pace(&self) -> Pace {
        Pace {
            speed: self.pace(),
            reduced: self.reduced,
        }
    }

    /// `spring` as it plays, at [`Self::pace`].
    pub fn spring(&self, spring: Spring) -> Spring {
        spring.at_speed(self.pace())
    }

    /// As [`Self::spring`], for what moves: there at once too when less
    /// motion is asked for.
    pub fn travel(&self, spring: Spring) -> Spring {
        self.spring(spring)
            .at_speed(if self.reduced { f64::INFINITY } else { 1.0 })
    }
}

impl Default for Animations {
    fn default() -> Self {
        Self {
            enabled: true,
            speed: 1.0,
            minimize: MinimizeEffect::Scale,
            reduced: false,
        }
    }
}

/// How a window goes into its dock icon and comes back.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MinimizeEffect {
    /// Shrunk into it.
    #[default]
    Scale,
    /// Bent down into it, as through a funnel, when the icon is below.
    MagicLamp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowButton {
    Close,
    Maximize,
    Minimize,
}

/// The titlebar buttons on each side, from the outer edge in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ButtonLayout {
    pub left: Vec<WindowButton>,
    pub right: Vec<WindowButton>,
}

impl Default for ButtonLayout {
    fn default() -> Self {
        Self {
            left: Vec::new(),
            right: vec![WindowButton::Close],
        }
    }
}

impl ButtonLayout {
    /// Reads the `button-layout` notation, `"minimize:maximize,close"`.
    /// Unknown names, the app menu among them, are left out.
    pub fn parse(value: &str) -> Self {
        let side = |part: &str| {
            part.split(',')
                .filter_map(|name| match name.trim() {
                    "close" => Some(WindowButton::Close),
                    "maximize" => Some(WindowButton::Maximize),
                    "minimize" => Some(WindowButton::Minimize),
                    _ => None,
                })
                .collect()
        };
        let (left, right) = value.split_once(':').unwrap_or((value, ""));
        Self {
            left: side(left),
            right: side(right).into_iter().rev().collect(),
        }
    }
}

/// A color as the session stores it, `#rrggbb`, as 0..1 RGBA.
pub fn parse_color(text: &str) -> Option<[f32; 4]> {
    let hex = text.strip_prefix('#').filter(|hex| hex.len() == 6)?;
    let value = u32::from_str_radix(hex, 16).ok()?;
    let channel = |shift: u32| ((value >> shift) & 0xFF) as f32 / 255.0;
    Some([channel(16), channel(8), channel(0), 1.0])
}

/// How keys and pointers behave.
#[derive(Debug, Clone, PartialEq)]
pub struct Input {
    pub layout: KeyboardLayout,
    pub repeat: KeyRepeat,
    pub shortcuts: Vec<Shortcut>,
    pub mouse: Mouse,
    pub touchpad: Touchpad,
}

impl Default for Input {
    fn default() -> Self {
        Self {
            layout: KeyboardLayout::default(),
            repeat: KeyRepeat::default(),
            shortcuts: default_shortcuts(),
            mouse: Mouse::default(),
            touchpad: Touchpad::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Mouse {
    /// From -1 to 1, as libinput takes it.
    pub speed: f64,
    pub natural_scroll: bool,
    pub left_handed: bool,
    pub accel: AccelProfile,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Touchpad {
    /// From -1 to 1, as libinput takes it.
    pub speed: f64,
    pub natural_scroll: bool,
    pub tap_to_click: bool,
    pub two_finger_scroll: bool,
    pub edge_scroll: bool,
    pub disable_while_typing: bool,
    /// `None` follows the mouse.
    pub left_handed: Option<bool>,
    pub accel: AccelProfile,
    pub click: ClickMethod,
    pub send_events: SendEvents,
}

impl Default for Touchpad {
    fn default() -> Self {
        Self {
            speed: 0.0,
            natural_scroll: true,
            tap_to_click: false,
            two_finger_scroll: true,
            edge_scroll: false,
            disable_while_typing: true,
            left_handed: None,
            accel: AccelProfile::Default,
            click: ClickMethod::Default,
            send_events: SendEvents::Enabled,
        }
    }
}

/// How pointer motion speeds up; `Default` is the device's own.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AccelProfile {
    #[default]
    Default,
    Flat,
    Adaptive,
}

impl AccelProfile {
    fn parse(text: &str) -> Self {
        match text {
            "flat" => Self::Flat,
            "adaptive" => Self::Adaptive,
            _ => Self::Default,
        }
    }
}

/// Which button a touchpad click is: `Default` is the device's own.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ClickMethod {
    #[default]
    Default,
    None,
    /// Where on the pad it is pressed.
    Areas,
    /// How many fingers press it.
    Fingers,
}

impl ClickMethod {
    fn parse(text: &str) -> Self {
        match text {
            "none" => Self::None,
            "areas" => Self::Areas,
            "fingers" => Self::Fingers,
            _ => Self::Default,
        }
    }
}

/// Whether a touchpad is used at all.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SendEvents {
    #[default]
    Enabled,
    Disabled,
    DisabledOnExternalMouse,
}

impl SendEvents {
    fn parse(text: &str) -> Self {
        match text {
            "disabled" => Self::Disabled,
            "disabled-on-external-mouse" => Self::DisabledOnExternalMouse,
            _ => Self::Enabled,
        }
    }
}

/// xkb rule names, each a comma-separated list with an entry for each
/// layout. All empty leaves xkbcommon to its defaults and `XKB_DEFAULT_*`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeyboardLayout {
    pub layouts: String,
    pub variants: String,
    pub options: String,
}

impl KeyboardLayout {
    /// From input sources as the session lists them, `("xkb", "de+nodeadkeys")`;
    /// input method engines have no layout of their own and are left out.
    pub fn from_sources<'a>(
        sources: impl IntoIterator<Item = (&'a str, &'a str)>,
        options: &[String],
    ) -> Self {
        let (layouts, variants): (Vec<&str>, Vec<&str>) = sources
            .into_iter()
            .filter(|&(kind, _)| kind == "xkb")
            .map(|(_, id)| id.split_once('+').unwrap_or((id, "")))
            .unzip();
        let variants = if variants.iter().all(|variant| variant.is_empty()) {
            String::new()
        } else {
            variants.join(",")
        };
        Self {
            layouts: layouts.join(","),
            variants,
            options: options.join(","),
        }
    }

    /// From the system's keymap as systemd-localed keeps it, each a
    /// comma-separated list; none without a layout.
    pub fn from_system(layouts: &str, variants: &str, options: &str) -> Option<Self> {
        (!layouts.is_empty()).then(|| Self {
            layouts: layouts.to_owned(),
            variants: variants.to_owned(),
            options: options.to_owned(),
        })
    }

    /// The keymap's layouts, `names` in order, each as its language, short:
    /// from the layout it was made of where those line up, else from its
    /// name.
    pub fn short_names(&self, names: &[String]) -> Vec<String> {
        let layouts = if self.layouts.is_empty() {
            std::env::var("XKB_DEFAULT_LAYOUT").unwrap_or_default()
        } else {
            self.layouts.clone()
        };
        let layouts: Vec<&str> = layouts.split(',').collect();
        let lined_up = layouts.len() == names.len();
        names
            .iter()
            .enumerate()
            .map(|(index, name)| short_name(lined_up.then(|| layouts[index]), name))
            .collect()
    }
}

fn short_name(layout: Option<&str>, name: &str) -> String {
    match layout.filter(|layout| !layout.is_empty()) {
        Some("us" | "gb") => "EN".to_owned(),
        Some(layout) => layout.chars().take(3).collect::<String>().to_uppercase(),
        None => name.chars().take(2).collect::<String>().to_uppercase(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyRepeat {
    /// Keys a second; 0 turns repeating off.
    pub rate: i32,
    pub delay_ms: i32,
}

impl Default for KeyRepeat {
    fn default() -> Self {
        Self {
            rate: 33,
            delay_ms: 500,
        }
    }
}

impl KeyRepeat {
    /// From the session's `repeat`, `repeat-interval` and `delay`.
    pub fn from_session(repeat: bool, interval_ms: u32, delay_ms: u32) -> Self {
        let rate = if repeat {
            (1000 / interval_ms.max(1)).max(1)
        } else {
            0
        };
        Self {
            rate: i32::try_from(rate).unwrap_or(i32::MAX),
            delay_ms: i32::try_from(delay_ms).unwrap_or(i32::MAX),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn button_layout_lists_each_side_from_its_edge() {
        let layout = ButtonLayout::parse("appmenu,minimize:maximize,close");
        assert_eq!(layout.left, [WindowButton::Minimize]);
        assert_eq!(layout.right, [WindowButton::Close, WindowButton::Maximize]);
    }

    #[test]
    fn button_layout_without_a_colon_is_all_left() {
        let layout = ButtonLayout::parse("close");
        assert_eq!(layout.left, [WindowButton::Close]);
        assert!(layout.right.is_empty());
    }

    #[test]
    fn colours_are_read_from_hex() {
        assert_eq!(parse_color("#ff8000"), Some([1.0, 128.0 / 255.0, 0.0, 1.0]));
        assert_eq!(parse_color("ff8000"), None);
        assert_eq!(parse_color("#ff80"), None);
    }

    #[test]
    fn the_dark_picture_is_the_light_one_unless_set() {
        let mut wallpaper = Wallpaper {
            picture: "file:///light.png".to_owned(),
            ..Wallpaper::default()
        };
        assert_eq!(wallpaper.picture_uri(true), Some("file:///light.png"));
        wallpaper.dark_picture = "file:///dark.png".to_owned();
        assert_eq!(wallpaper.picture_uri(true), Some("file:///dark.png"));
        assert_eq!(wallpaper.picture_uri(false), Some("file:///light.png"));
        wallpaper.placement = Placement::None;
        assert_eq!(wallpaper.picture_uri(false), None);
    }

    #[test]
    fn layouts_and_their_variants_line_up() {
        let layout = KeyboardLayout::from_sources(
            [("xkb", "us"), ("ibus", "anthy"), ("xkb", "de+nodeadkeys")],
            &["caps:escape".to_owned()],
        );
        assert_eq!(layout.layouts, "us,de");
        assert_eq!(layout.variants, ",nodeadkeys");
        assert_eq!(layout.options, "caps:escape");
    }

    #[test]
    fn layouts_without_variants_leave_the_variants_out() {
        let layout = KeyboardLayout::from_sources([("xkb", "us"), ("xkb", "ru")], &[]);
        assert_eq!(layout.variants, "");
    }

    #[test]
    fn the_system_keymap_needs_a_layout() {
        assert_eq!(
            KeyboardLayout::from_system("", "", "grp:alt_shift_toggle"),
            None
        );
        let layout = KeyboardLayout::from_system("us,ru", ",", "grp:alt_shift_toggle");
        assert_eq!(
            layout.map(|layout| layout.layouts),
            Some("us,ru".to_owned())
        );
    }

    #[test]
    fn a_layout_is_short_for_its_language() {
        let names = ["English (US)", "Russian", "German"].map(str::to_owned);
        let layout = KeyboardLayout {
            layouts: "us,ru,de".to_owned(),
            ..KeyboardLayout::default()
        };
        assert_eq!(layout.short_names(&names), ["EN", "RU", "DE"]);
        let unknown = KeyboardLayout {
            layouts: "us".to_owned(),
            ..KeyboardLayout::default()
        };
        assert_eq!(unknown.short_names(&names), ["EN", "RU", "GE"]);
    }

    #[test]
    fn repeat_is_counted_in_keys_a_second() {
        assert_eq!(
            KeyRepeat::from_session(true, 50, 300),
            KeyRepeat {
                rate: 20,
                delay_ms: 300
            }
        );
        assert_eq!(KeyRepeat::from_session(false, 30, 500).rate, 0);
    }
}
