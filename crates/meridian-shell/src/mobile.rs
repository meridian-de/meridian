//! The display in the Mobile layout, where the shell lays itself out as on
//! a phone, as Meridian tells.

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

/// What a Mobile display's bar shows, whatever the panel's layout: the
/// time at the start, the privacy pill and the status icons at the end.
pub fn bar_layout() -> Vec<Placement> {
    vec![
        Placement::new(Lane::Start, "clock"),
        Placement::new(Lane::End, "privacy"),
        Placement::new(Lane::End, "control-center"),
    ]
}
