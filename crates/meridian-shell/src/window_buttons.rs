//! No window buttons while a Mobile display has no other display beside
//! it, where windows close from the app switcher. The shell tells it in the
//! window buttons' state, which the compositor and apps read beside the
//! layout set.

use meridian_config::groups;
use meridian_toolkit::Output;

use crate::{Shell, config};

/// Keeps the window buttons' state as the displays change.
pub fn follow(shell: &Shell) {
    shell.display.on_outputs(hide);
    hide(&shell.display.outputs());
}

fn hide(outputs: &[Output]) {
    if outputs.is_empty() {
        return;
    }
    let names: Vec<&str> = outputs.iter().map(|output| output.name.as_str()).collect();
    let mobile = crate::mobile::display(outputs).is_some();
    let hidden = meridian_displays::mobile_alone(mobile, &names);
    if config::get::<groups::WindowButtons>().hidden != hidden {
        config::change::<groups::WindowButtons>(move |buttons| buttons.hidden = hidden);
    }
}
