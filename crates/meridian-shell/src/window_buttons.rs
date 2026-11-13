//! No window buttons while a Mobile display has no other display beside
//! it, where windows close from the app switcher. Toolkits outside a
//! sandbox read the buttons from `org.gnome.desktop.wm.preferences`
//! themselves, so the layout there is none for as long, the one chosen
//! kept aside in `org.meridian.mobile` and put back after.

use std::{cell::Cell, rc::Rc};

use gio::prelude::*;
use meridian_toolkit::Output;

use crate::{Shell, motion};

const WM_PREFERENCES: &str = "org.gnome.desktop.wm.preferences";
const BUTTON_LAYOUT: &str = "button-layout";
const KEPT: &str = "kept-button-layout";
const NO_BUTTONS: &str = ":";

pub struct WindowButtons {
    wm: gio::Settings,
    mobile: gio::Settings,
    alone: Cell<Option<bool>>,
}

impl WindowButtons {
    pub fn follow(shell: &Shell) -> Option<Rc<Self>> {
        let wm = motion::settings_if_installed(WM_PREFERENCES)
            .filter(|wm| motion::has_key(wm, BUTTON_LAYOUT))?;
        let mobile = crate::mobile::settings().filter(|mobile| motion::has_key(mobile, KEPT))?;
        let buttons = Rc::new(Self {
            wm,
            mobile,
            alone: Cell::new(None),
        });
        let weak = Rc::downgrade(&buttons);
        buttons
            .wm
            .connect_changed(Some(BUTTON_LAYOUT), move |_, _| {
                if let Some(buttons) = weak.upgrade() {
                    buttons.hold();
                }
            });
        let weak = Rc::downgrade(&buttons);
        shell.display.on_outputs(move |outputs| {
            if let Some(buttons) = weak.upgrade() {
                buttons.displays(outputs);
            }
        });
        buttons.displays(&shell.display.outputs());
        Some(buttons)
    }

    fn displays(&self, outputs: &[Output]) {
        if outputs.is_empty() {
            return;
        }
        let names: Vec<&str> = outputs.iter().map(|output| output.name.as_str()).collect();
        let mobile = crate::mobile::display(outputs).is_some();
        self.alone
            .set(Some(meridian_displays::mobile_alone(mobile, &names)));
        self.hold();
    }

    /// While a Mobile display is alone, takes the layout set, whenever it
    /// is set, as the one to keep and leaves none; otherwise puts back the
    /// one kept.
    fn hold(&self) {
        let Some(alone) = self.alone.get() else {
            return;
        };
        let layout = self.wm.string(BUTTON_LAYOUT);
        let kept = self.mobile.string(KEPT);
        // The layout last: setting it tells of the change at once, and
        // this is asked again, which then finds nothing left to do.
        if alone {
            if layout != NO_BUTTONS {
                let _ = self.mobile.set_string(KEPT, &layout);
                let _ = self.wm.set_string(BUTTON_LAYOUT, NO_BUTTONS);
            }
        } else if !kept.is_empty() {
            let _ = self.mobile.set_string(KEPT, "");
            let _ = self.wm.set_string(BUTTON_LAYOUT, &kept);
        }
    }
}
