//! The display in the Mobile layout, where the shell lays itself out as on
//! a phone, as Meridian tells.

use meridian_applets::{Lane, Placement};
use meridian_config::groups;
use meridian_toolkit::Output;

use crate::config;

/// Of `outputs`, the one in the Mobile layout, if any.
pub fn display(outputs: &[Output]) -> Option<&Output> {
    outputs.iter().find(|output| output.mobile)
}

/// How tall the bar over a Mobile display is, within the settings' range.
pub fn bar_height() -> f32 {
    let heights = groups::Mobile::BAR_HEIGHTS;
    let height =
        (config::get::<groups::Mobile>().bar_height).clamp(*heights.start(), *heights.end());
    #[expect(clippy::cast_precision_loss, reason = "the height of a bar")]
    {
        height as f32
    }
}

/// How far up from a Mobile display's bottom edge a finger is the edge's,
/// which home's dock and search field keep clear of.
pub const EDGE_BAND: f32 = 20.0;

/// Whether home on a Mobile display has its search field.
pub fn home_search() -> bool {
    config::get::<groups::Mobile>().home_search
}

/// The most apps a Mobile display's dock holds.
pub const MOST_DOCK_APPS: usize = groups::Mobile::MOST_DOCK_APPS;

/// The desktop file ids of the apps in a Mobile display's dock, in order:
/// its own, or until any are set the first of `pinned`, the apps pinned
/// to the dock elsewhere.
pub fn dock_apps(pinned: impl FnOnce() -> Vec<String>) -> Vec<String> {
    let mut apps = config::get::<groups::MobileHome>()
        .dock_apps
        .unwrap_or_else(pinned);
    apps.truncate(MOST_DOCK_APPS);
    apps
}

/// Keeps `ids` as the apps in a Mobile display's dock, unless there are
/// more than it holds.
pub fn set_dock_apps(ids: &[String]) {
    if ids.len() > MOST_DOCK_APPS {
        return;
    }
    config::change::<groups::MobileHome>(|home| home.dock_apps = Some(ids.to_vec()));
}

/// The apps in the dock: a Mobile display's own few when `mobile`, else
/// those pinned.
pub fn docked(mobile: bool) -> Vec<String> {
    if mobile {
        dock_apps(crate::apps::pinned)
    } else {
        crate::apps::pinned()
    }
}

/// Puts the app whose desktop file is `id` in the dock, at its end, or
/// takes it out: a Mobile display's when `mobile`, else the pinned apps.
pub fn dock_app(mobile: bool, id: &str, kept: bool) {
    if mobile {
        let mut ids = docked(true);
        ids.retain(|docked| docked != id);
        if kept {
            ids.push(id.to_owned());
        }
        set_dock_apps(&ids);
    } else {
        crate::apps::pin_to_dock(id, kept);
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
