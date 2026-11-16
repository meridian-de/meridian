//! The room meridian keeps around tiled windows, which the clear margins
//! of the bar and the dock merge with instead of stacking on top of.

use meridian_config::groups::Windows;

use crate::{config, motion::settings_if_installed};

thread_local! {
    static BEHAVIOUR: Option<gio::Settings> = settings_if_installed("org.meridian.behaviour");
}

/// `org.meridian.behaviour`, when it is installed.
pub fn behaviour() -> Option<gio::Settings> {
    BEHAVIOUR.with(Clone::clone)
}

/// The room kept between tiled windows and the display's sides, tiling or
/// not: none while gaps are off.
pub fn outer_gap() -> i32 {
    i32::try_from(config::get::<Windows>().gaps().1).unwrap_or(0)
}

/// How far in from the display's ends a floating or attached part along
/// a whole edge keeps: as far as tiled windows, or, while windows keep no
/// room, as far as `clear`, what it keeps from its own edge.
pub fn beside(clear: f32) -> f32 {
    #[expect(clippy::cast_precision_loss, reason = "a few pixels")]
    match outer_gap() {
        0 => clear,
        gap => gap as f32,
    }
}

/// How much of a clear `margin` between a part of the shell and the
/// windows is left to the room kept around tiles, while windows tile.
pub fn given_to_tiles(margin: i32) -> i32 {
    if !config::get::<Windows>().edge_tiling {
        return 0;
    }
    outer_gap().clamp(0, margin.max(0))
}
