//! The colors the theme draws in: one hue's tones for folders, screens
//! and file types, a graphite for devices.

use meridian_accent::{IconTones, icon_tones, named};

/// One hue's tones as SVG colors.
pub struct Tones {
    pub deep: String,
    pub base: String,
    pub light: String,
    pub page: String,
    pub fold: String,
    pub pale: String,
    pub ink: String,
}

impl Tones {
    /// The tones of the named accent's hue.
    pub fn of(name: &str) -> Self {
        let IconTones {
            deep,
            base,
            light,
            page,
            fold,
            pale,
            ink,
        } = icon_tones(named(name));
        let hex = |colour: u32| format!("#{colour:06x}");
        Self {
            deep: hex(deep),
            base: hex(base),
            light: hex(light),
            page: hex(page),
            fold: hex(fold),
            pale: hex(pale),
            ink: hex(ink),
        }
    }
}

/// The tone classes the session recolors to follow the accent; a stroke
/// takes the class with `-stroke` after it.
pub mod class {
    pub const BASE: &str = "accent";
    pub const DEEP: &str = "accent-deep";
    pub const LIGHT: &str = "accent-light";
    pub const PALE: &str = "accent-pale";
}

/// Devices' graphite, a hue leaning blue at 250 degrees with hardly any
/// chroma, from dark to light.
pub mod graphite {
    pub const INK: &str = "#292e34";
    pub const DEEP: &str = "#5e646a";
    pub const BASE: &str = "#81878d";
    pub const LIGHT: &str = "#adb1b6";
    pub const PAGE: &str = "#c8cbce";
}
