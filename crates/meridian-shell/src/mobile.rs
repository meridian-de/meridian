//! The display in the Mobile layout, where the shell lays itself out as on
//! a phone, as Meridian tells.

use gio::prelude::*;
use meridian_applets::{Lane, Placement};
use meridian_toolkit::Output;

/// Of `outputs`, the one in the Mobile layout, if any.
pub fn display(outputs: &[Output]) -> Option<&Output> {
    outputs.iter().find(|output| output.mobile)
}

/// The few settings of the bar and the dock on a Mobile display, which
/// follow neither the panel's nor the dock's.
pub const SCHEMA: &str = "org.meridian.mobile";

pub fn settings() -> Option<gio::Settings> {
    crate::motion::settings_if_installed(SCHEMA)
}

/// How tall the bar over a Mobile display is, as `bar-height` says, within
/// the schema's range.
pub const BAR_HEIGHT: &str = "bar-height";
const BAR_HEIGHTS: (i32, i32) = (32, 64);
const DEFAULT_BAR_HEIGHT: i32 = 40;

pub fn bar_height(mobile: Option<&gio::Settings>) -> f32 {
    let height = mobile
        .filter(|mobile| crate::motion::has_key(mobile, BAR_HEIGHT))
        .map_or(DEFAULT_BAR_HEIGHT, |mobile| {
            mobile.int(BAR_HEIGHT).clamp(BAR_HEIGHTS.0, BAR_HEIGHTS.1)
        });
    #[expect(clippy::cast_precision_loss, reason = "the height of a bar")]
    {
        height as f32
    }
}

const GESTURE_HANDLE: &str = "gesture-handle";
const HANDLE_HEIGHT: &str = "gesture-handle-height";
const HANDLE_STRIPS: (i32, i32) = (20, 40);

/// How tall the gesture handle's strip along the bottom of a Mobile
/// display is, as `gesture-handle` and its height say: none while it is
/// off.
pub fn handle_strip(mobile: Option<&gio::Settings>) -> f32 {
    let on = mobile
        .filter(|mobile| crate::motion::has_key(mobile, GESTURE_HANDLE))
        .is_none_or(|mobile| mobile.boolean(GESTURE_HANDLE));
    let height = mobile
        .filter(|mobile| crate::motion::has_key(mobile, HANDLE_HEIGHT))
        .map_or(HANDLE_STRIPS.0, |mobile| {
            mobile
                .int(HANDLE_HEIGHT)
                .clamp(HANDLE_STRIPS.0, HANDLE_STRIPS.1)
        });
    #[expect(clippy::cast_precision_loss, reason = "the height of a strip")]
    if on { height as f32 } else { 0.0 }
}

const HOME_SEARCH: &str = "home-search";

/// Whether home on a Mobile display has its search field, as `home-search`
/// says.
pub fn home_search(mobile: Option<&gio::Settings>) -> bool {
    mobile
        .filter(|mobile| crate::motion::has_key(mobile, HOME_SEARCH))
        .is_none_or(|mobile| mobile.boolean(HOME_SEARCH))
}

/// The most apps a Mobile display's dock holds.
pub const MOST_DOCK_APPS: usize = 5;
const DOCK_APPS: &str = "dock-apps";

/// The desktop file ids of the apps in a Mobile display's dock, in order:
/// its own, or until any are set the first of `pinned`, the apps pinned
/// to the dock elsewhere.
pub fn dock_apps(mobile: &gio::Settings, pinned: impl FnOnce() -> Vec<String>) -> Vec<String> {
    let own = mobile
        .settings_schema()
        .is_some_and(|schema| schema.has_key(DOCK_APPS))
        .then(|| mobile.user_value(DOCK_APPS))
        .flatten()
        .and_then(|value| value.get::<Vec<String>>());
    let mut apps = own.unwrap_or_else(pinned);
    apps.truncate(MOST_DOCK_APPS);
    apps
}

/// Keeps `ids` as the apps in a Mobile display's dock, unless there are
/// more than it holds.
pub fn set_dock_apps(mobile: &gio::Settings, ids: &[String]) {
    if ids.len() > MOST_DOCK_APPS {
        return;
    }
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    if let Err(error) = mobile.set_strv(DOCK_APPS, ids.as_slice()) {
        tracing::warn!("cannot keep {ids:?} in the Mobile dock: {error}");
    }
}

/// The apps in the dock: a Mobile display's own few when `mobile`, its
/// settings, are given, else those pinned in `dock`, `org.meridian.dock`.
pub fn docked(dock: Option<&gio::Settings>, mobile: Option<&gio::Settings>) -> Vec<String> {
    let pinned = || dock.map_or_else(Vec::new, crate::apps::pinned);
    match mobile {
        Some(mobile) => dock_apps(mobile, pinned),
        None => pinned(),
    }
}

/// Puts the app whose desktop file is `id` in the dock, at its end, or
/// takes it out: a Mobile display's when `mobile` is given, else the one
/// `dock` pins for.
pub fn dock_app(
    dock: Option<&gio::Settings>,
    mobile: Option<&gio::Settings>,
    id: &str,
    kept: bool,
) {
    match (mobile, dock) {
        (Some(mobile), _) => {
            let mut ids = docked(dock, Some(mobile));
            ids.retain(|docked| docked != id);
            if kept {
                ids.push(id.to_owned());
            }
            set_dock_apps(mobile, &ids);
        }
        (None, Some(dock)) => crate::apps::pin_to_dock(dock, id, kept),
        (None, None) => {}
    }
}

/// What a Mobile display's bar shows, whatever the panel's layout: the
/// time at the start, the privacy pill and the status icons at the end.
pub fn bar_layout() -> Vec<Placement> {
    vec![
        Placement::new(Lane::Start, "clock"),
        Placement::new(Lane::End, "privacy"),
        Placement::new(Lane::End, "control-center"),
    ]
}
