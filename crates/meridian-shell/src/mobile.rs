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

/// What a Mobile display's bar shows, whatever the panel's layout: the
/// time at the start, the privacy pill and the status icons at the end.
pub fn bar_layout() -> Vec<Placement> {
    vec![
        Placement::new(Lane::Start, "clock"),
        Placement::new(Lane::End, "privacy"),
        Placement::new(Lane::End, "control-center"),
    ]
}
