//! The room meridian keeps around tiled windows, which the clear margins
//! of the bar and the dock merge with instead of stacking on top of.

use adw::prelude::*;

use crate::motion::settings_if_installed;

thread_local! {
    static BEHAVIOUR: Option<gio::Settings> = settings_if_installed("org.meridian.behaviour");
}

/// What of `org.meridian.behaviour` the room depends on.
pub const KEYS: [&str; 2] = ["edge-tiling", "tile-gap-outer"];

/// `org.meridian.behaviour`, when it is installed.
pub fn behaviour() -> Option<gio::Settings> {
    BEHAVIOUR.with(Clone::clone)
}

/// The room kept between tiled windows and the display's sides, tiling or
/// not.
pub fn outer_gap() -> i32 {
    behaviour()
        .filter(|behaviour| crate::motion::has_key(behaviour, "tile-gap-outer"))
        .map_or(0, |behaviour| behaviour.int("tile-gap-outer").max(0))
}

/// How much of a clear `margin` between a part of the shell and the
/// windows is left to the room kept around tiles, while windows tile.
pub fn given_to_tiles(margin: i32) -> i32 {
    let Some(behaviour) = behaviour() else {
        return 0;
    };
    let tiling =
        crate::motion::has_key(&behaviour, "edge-tiling") && behaviour.boolean("edge-tiling");
    if !tiling || !crate::motion::has_key(&behaviour, "tile-gap-outer") {
        return 0;
    }
    behaviour.int("tile-gap-outer").clamp(0, margin.max(0))
}
