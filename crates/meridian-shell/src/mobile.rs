//! The display in the Mobile layout, where the shell lays itself out as on
//! a phone: the one that turns with the device, while the layout says so.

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
