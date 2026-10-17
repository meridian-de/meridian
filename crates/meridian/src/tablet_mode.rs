//! Tablet mode: held on or off by the setting, or following the device: a
//! convertible's hinge switch, or a tablet or detachable while no keyboard
//! with letters is attached. Laptops and desktops never turn to it on their
//! own, as things like a security key announce themselves as keyboards.

use std::{collections::HashSet, fs};

use crate::{
    control::Fake,
    settings::TabletSetting,
    state::State,
    window::{Window, WindowId},
};

/// What kind of computer this is, as far as tablet mode cares.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Chassis {
    Tablet,
    Convertible,
    Detachable,
    #[default]
    Other,
}

impl Chassis {
    pub fn parse(name: &str) -> Option<Self> {
        Some(match name.trim().trim_end_matches('\0') {
            "tablet" | "handset" => Self::Tablet,
            "convertible" => Self::Convertible,
            "detachable" => Self::Detachable,
            "other" | "laptop" | "desktop" => Self::Other,
            _ => return None,
        })
    }

    fn of_system() -> Self {
        let machine_info = fs::read_to_string("/etc/machine-info")
            .ok()
            .and_then(|text| {
                text.lines()
                    .find_map(|line| line.strip_prefix("CHASSIS="))
                    .and_then(|value| Self::parse(value.trim_matches('"')))
            });
        let device_tree = || {
            fs::read_to_string("/sys/firmware/devicetree/base/chassis-type")
                .ok()
                .and_then(|name| Self::parse(&name))
        };
        // SMBIOS chassis types.
        let firmware = || match fs::read_to_string("/sys/class/dmi/id/chassis_type")
            .ok()?
            .trim()
            .parse::<u32>()
            .ok()?
        {
            30 => Some(Self::Tablet),
            31 => Some(Self::Convertible),
            32 => Some(Self::Detachable),
            _ => Some(Self::Other),
        };
        machine_info
            .or_else(device_tree)
            .or_else(firmware)
            .unwrap_or_default()
    }
}

#[derive(Debug)]
pub(crate) struct TabletMode {
    chassis: Chassis,
    switches: HashSet<String>,
    switched: HashSet<String>,
    keyboards: HashSet<String>,
    device: bool,
    maximized: HashSet<WindowId>,
}

impl TabletMode {
    pub(crate) fn new() -> Self {
        Self {
            chassis: Chassis::of_system(),
            switches: HashSet::new(),
            switched: HashSet::new(),
            keyboards: HashSet::new(),
            device: false,
            maximized: HashSet::new(),
        }
    }
}

fn wanted(
    setting: TabletSetting,
    chassis: Chassis,
    switch: Option<bool>,
    keyboards: usize,
    touchscreens: usize,
) -> bool {
    match setting {
        TabletSetting::On => true,
        TabletSetting::Off => false,
        TabletSetting::Auto => match (switch, chassis) {
            (Some(switched), _) => switched,
            (None, Chassis::Tablet | Chassis::Detachable | Chassis::Convertible) => {
                touchscreens > 0 && keyboards == 0
            }
            (None, Chassis::Other) => false,
        },
    }
}

impl State {
    pub(crate) fn tablet_mode(&self) -> bool {
        self.shell.tablet
    }

    pub(crate) fn tablet_device(&self) -> bool {
        self.tablet_mode.device
    }

    pub(crate) fn tablet_switch_present(&mut self, device: &str, present: bool) {
        let tablet = &mut self.tablet_mode;
        if present {
            tablet.switches.insert(device.to_owned());
        } else {
            tablet.switches.remove(device);
            tablet.switched.remove(device);
        }
        self.reconsider_tablet_mode();
    }

    pub(crate) fn tablet_switch_toggled(&mut self, device: &str, on: bool) {
        let tablet = &mut self.tablet_mode;
        tablet.switches.insert(device.to_owned());
        if on {
            tablet.switched.insert(device.to_owned());
        } else {
            tablet.switched.remove(device);
        }
        self.reconsider_tablet_mode();
    }

    pub(crate) fn letter_keyboard(&mut self, device: &str, attached: bool) {
        let keyboards = &mut self.tablet_mode.keyboards;
        if attached {
            keyboards.insert(device.to_owned());
        } else {
            keyboards.remove(device);
        }
        self.reconsider_tablet_mode();
    }

    pub(crate) fn fake(&mut self, fake: Fake) {
        const FAKE: &str = "fake";
        match fake {
            Fake::TabletSwitch(on) => self.tablet_switch_toggled(FAKE, on),
            Fake::Chassis(chassis) => {
                self.tablet_mode.chassis = chassis;
                self.reconsider_tablet_mode();
            }
            Fake::Keyboard(attached) => self.letter_keyboard(FAKE, attached),
            Fake::Touchscreen(true) => self.add_touchscreen(),
            Fake::Touchscreen(false) => self.remove_touchscreen(),
            Fake::Away(away) => {
                if let crate::backend::Backend::Headless(headless) = &mut self.backend {
                    headless.set_away(away);
                }
                self.queue_frame();
            }
        }
    }

    pub(crate) fn reconsider_tablet_mode(&mut self) {
        let tablet = &self.tablet_mode;
        let switch = (!tablet.switches.is_empty()).then_some(!tablet.switched.is_empty());
        let decide = |setting| {
            wanted(
                setting,
                tablet.chassis,
                switch,
                tablet.keyboards.len(),
                self.touchscreens,
            )
        };
        let on = decide(self.shell.desktop.behaviour.tablet_mode);
        let device = decide(TabletSetting::Auto);
        if std::mem::replace(&mut self.tablet_mode.device, device) != device {
            self.queue_frame();
        }
        if std::mem::replace(&mut self.shell.tablet, on) != on {
            tracing::info!("tablet mode {}", if on { "on" } else { "off" });
            if on {
                self.fill_for_tablet();
            } else {
                self.unfill_after_tablet();
                self.end_show_desktop();
            }
            self.reconsider_rotation();
            // Subscribers are told after a frame.
            self.queue_frame();
        }
    }
}

fn fills_in_tablet_mode(window: &Window) -> bool {
    window.parent().is_none()
        && !window.modal()
        && !window.picture_in_picture
        && !window.fixed_size()
}

impl State {
    pub(crate) fn held_maximized(&self, id: WindowId) -> bool {
        self.tablet_mode() && self.shell.window(id).is_some_and(fills_in_tablet_mode)
    }

    pub(crate) fn maximize_for_tablet(&mut self, id: WindowId) {
        let maximized = self
            .shell
            .window(id)
            .is_none_or(|window| window.maximized() || window.fullscreen());
        if maximized || !self.held_maximized(id) {
            return;
        }
        self.set_maximized(id, true);
        self.maximized_for_tablet(id);
    }

    pub(crate) fn maximized_for_tablet(&mut self, id: WindowId) {
        self.tablet_mode.maximized.insert(id);
    }

    fn fill_for_tablet(&mut self) {
        let ids: Vec<WindowId> = self.shell.windows.iter().map(|window| window.id).collect();
        for id in ids {
            self.maximize_for_tablet(id);
        }
    }

    fn unfill_after_tablet(&mut self) {
        for id in std::mem::take(&mut self.tablet_mode.maximized) {
            if self.shell.window(id).is_some_and(Window::maximized) {
                self.set_maximized(id, false);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_setting_holds_it_whatever_the_device() {
        assert!(wanted(TabletSetting::On, Chassis::Other, None, 1, 0));
        assert!(!wanted(
            TabletSetting::Off,
            Chassis::Tablet,
            Some(true),
            0,
            1
        ));
    }

    #[test]
    fn a_convertible_follows_its_hinge() {
        let auto = |switched| wanted(TabletSetting::Auto, Chassis::Convertible, switched, 1, 1);
        assert!(auto(Some(true)));
        assert!(!auto(Some(false)));
    }

    #[test]
    fn a_tablet_is_one_while_no_keyboard_is_attached() {
        let auto = |chassis, keyboards| wanted(TabletSetting::Auto, chassis, None, keyboards, 1);
        assert!(auto(Chassis::Tablet, 0));
        assert!(auto(Chassis::Detachable, 0));
        assert!(!auto(Chassis::Detachable, 1));
        assert!(!wanted(TabletSetting::Auto, Chassis::Tablet, None, 0, 0));
    }

    #[test]
    fn a_laptop_or_desktop_never_turns_to_it_alone() {
        assert!(!wanted(TabletSetting::Auto, Chassis::Other, None, 0, 1));
    }

    #[test]
    fn chassis_names_read_as_systemd_writes_them() {
        assert_eq!(Chassis::parse("tablet\0"), Some(Chassis::Tablet));
        assert_eq!(Chassis::parse("convertible\n"), Some(Chassis::Convertible));
        assert_eq!(Chassis::parse("laptop"), Some(Chassis::Other));
        assert_eq!(Chassis::parse("spaceship"), None);
    }
}
