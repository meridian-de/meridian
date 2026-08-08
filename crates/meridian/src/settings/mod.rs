//! The desktop's settings, as Meridian uses them: how windows look and move,
//! and how input behaves. The session keeps them in `GSettings`.

mod session;
mod shortcuts;

pub(crate) use self::session::Watcher;
pub use self::shortcuts::{
    Action, Modifiers, Shortcut, default_shortcuts, lower, parse_accelerator,
};

/// Everything Meridian follows of the session's settings.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Desktop {
    pub look: Look,
    pub animations: Animations,
    pub input: Input,
}

/// What the desktop looks like.
#[derive(Debug, Clone, PartialEq)]
pub struct Look {
    /// Shown where no window or wallpaper is, as linear 0..1 RGBA.
    pub background: [f32; 4],
    pub dark: bool,
    pub buttons: ButtonLayout,
    /// A Pango font description.
    pub title_font: String,
}

impl Default for Look {
    fn default() -> Self {
        Self {
            background: [0.0, 0.0, 0.0, 1.0],
            dark: false,
            buttons: ButtonLayout::default(),
            title_font: "Adwaita Sans Bold 11".to_owned(),
        }
    }
}

/// How windows go between states.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Animations {
    pub enabled: bool,
    /// How many times faster than usual they play.
    pub speed: f64,
}

impl Default for Animations {
    fn default() -> Self {
        Self {
            enabled: true,
            speed: 1.0,
        }
    }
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
}

impl Default for Input {
    fn default() -> Self {
        Self {
            layout: KeyboardLayout::default(),
            repeat: KeyRepeat::default(),
            shortcuts: default_shortcuts(),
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
