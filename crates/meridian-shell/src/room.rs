//! The room meridian keeps around tiled windows, which the clear margins
//! of the bar and the dock merge with instead of stacking on top of.

use adw::prelude::*;

use crate::motion::settings_if_installed;

thread_local! {
    static BEHAVIOUR: Option<gio::Settings> = settings_if_installed("org.meridian.behaviour");
}

/// `org.meridian.behaviour`, when it is installed.
pub fn behaviour() -> Option<gio::Settings> {
    BEHAVIOUR.with(Clone::clone)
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
