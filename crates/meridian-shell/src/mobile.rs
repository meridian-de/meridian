//! The display in the Mobile layout, where the shell lays itself out as on
//! a phone: the one that turns with the device, while the layout says so.

use meridian_applets::{Lane, Placement};
use meridian_toolkit::Output;

/// Of `outputs`, the one in the Mobile layout, if any.
pub fn display(outputs: &[Output]) -> Option<&Output> {
    if !meridian_device::mobile_layout(crate::room::behaviour().as_ref()) {
        return None;
    }
    let names: Vec<&str> = outputs.iter().map(|output| output.name.as_str()).collect();
    let turning = meridian_displays::turning(&names)?;
    outputs.iter().find(|output| output.name == turning)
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
