//! The room meridian keeps around tiled windows, which the clear margins
//! of the bar and the dock merge with instead of stacking on top of.

use gio::prelude::*;

use crate::motion::settings_if_installed;

thread_local! {
    static BEHAVIOUR: Option<gio::Settings> = settings_if_installed("org.meridian.behaviour");
}

/// What of `org.meridian.behaviour` the room depends on.
pub const KEYS: [&str; 3] = ["edge-tiling", "window-gaps", "tile-gap-outer"];

/// `org.meridian.behaviour`, when it is installed.
pub fn behaviour() -> Option<gio::Settings> {
    BEHAVIOUR.with(Clone::clone)
}

/// The room kept between tiled windows and the display's sides, tiling or
/// not.
pub fn outer_gap() -> i32 {
    behaviour().map_or(0, |behaviour| room_around(&behaviour))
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

fn room_around(behaviour: &gio::Settings) -> i32 {
    let gaps = KEYS[1..]
        .iter()
        .all(|key| crate::motion::has_key(behaviour, key))
        && behaviour.boolean("window-gaps");
    if gaps {
        behaviour.int("tile-gap-outer").max(1)
    } else {
        0
    }
}

/// How much of a clear `margin` between a part of the shell and the
/// windows is left to the room kept around tiles, while windows tile.
pub fn given_to_tiles(margin: i32) -> i32 {
    let Some(behaviour) = behaviour() else {
        return 0;
    };
    let tiling =
        crate::motion::has_key(&behaviour, "edge-tiling") && behaviour.boolean("edge-tiling");
    if !tiling {
        return 0;
    }
    room_around(&behaviour).clamp(0, margin.max(0))
}
