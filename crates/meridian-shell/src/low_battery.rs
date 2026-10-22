//! The battery running low while it runs the computer: a notification,
//! with its sound, at the low level `org.meridian.behaviour` sets and again
//! at the critical one; and Power Saver from the low level on, the mode
//! before it given back once the battery charges, unless another was
//! picked meanwhile.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use gio::prelude::*;
use meridian_i18n::{gettext, gettext_f};

use crate::{control_center::bus, motion, room};

const UPOWER: &str = "org.freedesktop.UPower";
const BATTERY_PATH: &str = "/org/freedesktop/UPower/devices/DisplayDevice";
const DEVICE: &str = "org.freedesktop.UPower.Device";
const PROFILES: &str = "org.freedesktop.UPower.PowerProfiles";
const PROFILES_PATH: &str = "/org/freedesktop/UPower/PowerProfiles";
const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
const NOTIFICATIONS_PATH: &str = "/org/freedesktop/Notifications";
const SAVER: &str = "power-saver";
const DISCHARGING: [u32; 3] = [2, 3, 6];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Stage {
    Fine,
    Low,
    Critical,
}

fn stage(percentage: f64, discharging: bool, low: u32, critical: u32) -> Stage {
    if !discharging {
        Stage::Fine
    } else if percentage <= f64::from(critical) {
        Stage::Critical
    } else if percentage <= f64::from(low) {
        Stage::Low
    } else {
        Stage::Fine
    }
}

/// Follows the battery while kept.
pub struct LowBattery {
    battery: RefCell<Option<gio::DBusProxy>>,
    profiles: RefCell<Option<gio::DBusProxy>>,
    behaviour: Option<gio::Settings>,
    stage: Cell<Stage>,
    shown: Rc<Cell<u32>>,
    before: RefCell<Option<String>>,
    starting: RefCell<Vec<glib::JoinHandle<()>>>,
}

impl LowBattery {
    pub fn follow() -> Rc<Self> {
        let low = Rc::new(Self {
            battery: RefCell::default(),
            profiles: RefCell::default(),
            behaviour: room::behaviour(),
            stage: Cell::new(Stage::Fine),
            shown: Rc::default(),
            before: RefCell::default(),
            starting: RefCell::default(),
        });
        let wanted = [
            (BATTERY_PATH, DEVICE, true),
            (PROFILES_PATH, PROFILES, false),
        ];
        let tasks = wanted
            .into_iter()
            .map(|(path, interface, battery)| {
                let weak = Rc::downgrade(&low);
                let name = if battery { UPOWER } else { PROFILES };
                glib::spawn_future_local(async move {
                    let proxy =
                        bus::proxy(gio::BusType::System, name, path, interface, false).await;
                    let (Some(proxy), Some(low)) = (proxy, weak.upgrade()) else {
                        return;
                    };
                    let held = if battery { &low.battery } else { &low.profiles };
                    held.replace(Some(proxy.clone()));
                    let weak = Rc::downgrade(&low);
                    bus::follow(&proxy, move || {
                        if let Some(low) = weak.upgrade() {
                            low.heard();
                        }
                    });
                    low.heard();
                })
            })
            .collect();
        low.starting.replace(tasks);
        low
    }

    fn level(&self, key: &str, fallback: u32) -> u32 {
        self.behaviour
            .as_ref()
            .filter(|behaviour| motion::has_key(behaviour, key))
            .map_or(fallback, |behaviour| behaviour.uint(key))
    }

    fn heard(&self) {
        let battery = self.battery.borrow().clone();
        let battery = battery.as_ref();
        if !bus::owned(battery) || !bus::flag(battery, "IsPresent") {
            return;
        }
        let percentage = bus::level(battery, "Percentage");
        let discharging =
            DISCHARGING.contains(&bus::cached::<u32>(battery, "State").unwrap_or_default());
        let now = stage(
            percentage,
            discharging,
            self.level("low-battery-level", 20),
            self.level("critical-battery-level", 5),
        );
        let before = self.stage.replace(now);
        if now > before {
            self.warn(now, percentage);
            if before == Stage::Fine {
                self.save_power();
            }
        } else if now == Stage::Fine && before != Stage::Fine {
            self.take_warning_away();
        }
        if !discharging {
            self.give_mode_back();
        }
    }

    fn save_power(&self) {
        let Some(profiles) = self.profiles.borrow().clone() else {
            return;
        };
        let wanted = self.behaviour.as_ref().is_none_or(|behaviour| {
            !motion::has_key(behaviour, "low-battery-power-saver")
                || behaviour.boolean("low-battery-power-saver")
        });
        let active: Option<String> = bus::cached(Some(&profiles), "ActiveProfile");
        if !wanted || !bus::owned(Some(&profiles)) || active.as_deref() == Some(SAVER) {
            return;
        }
        self.before.replace(active);
        bus::set_property(&profiles, "ActiveProfile", SAVER.to_variant());
    }

    fn give_mode_back(&self) {
        let Some(before) = self.before.take() else {
            return;
        };
        let profiles = self.profiles.borrow().clone();
        if let Some(profiles) = profiles.filter(|profiles| {
            bus::cached::<String>(Some(profiles), "ActiveProfile").as_deref() == Some(SAVER)
        }) {
            bus::set_property(&profiles, "ActiveProfile", before.to_variant());
        }
    }

    fn warn(&self, stage: Stage, percentage: f64) {
        let left = format!("{} %", percentage.round());
        let (summary, body, icon, sound, urgency) = if stage == Stage::Critical {
            (
                gettext("Battery Nearly Empty"),
                gettext_f(
                    "{left} left. Plug the computer in, or it will soon turn off.",
                    &[("left", &left)],
                ),
                "battery-caution-symbolic",
                "battery-caution",
                2u8,
            )
        } else {
            (
                gettext("Battery Low"),
                gettext_f("{left} left.", &[("left", &left)]),
                "battery-low-symbolic",
                "battery-low",
                1u8,
            )
        };
        let hints: HashMap<&str, glib::Variant> = HashMap::from([
            ("urgency", urgency.to_variant()),
            ("sound-name", sound.to_variant()),
        ]);
        let replaces = self.shown.get();
        let arguments = (
            gettext("Power"),
            replaces,
            icon,
            summary,
            body,
            Vec::<String>::new(),
            hints,
            -1i32,
        )
            .to_variant();
        let shown = Rc::clone(&self.shown);
        glib::spawn_future_local(async move {
            let told = async {
                gio::bus_get_future(gio::BusType::Session)
                    .await?
                    .call_future(
                        Some(NOTIFICATIONS),
                        NOTIFICATIONS_PATH,
                        NOTIFICATIONS,
                        "Notify",
                        Some(&arguments),
                        glib::VariantTy::new("(u)").ok(),
                        gio::DBusCallFlags::NONE,
                        -1,
                    )
                    .await
            };
            match told.await {
                Ok(reply) => {
                    if let Some((id,)) = reply.get::<(u32,)>() {
                        shown.set(id);
                    }
                }
                Err(error) => tracing::warn!("the low battery was not told of: {error}"),
            }
        });
    }

    fn take_warning_away(&self) {
        let id = self.shown.replace(0);
        if id == 0 {
            return;
        }
        glib::spawn_future_local(async move {
            if let Ok(bus) = gio::bus_get_future(gio::BusType::Session).await {
                let _ = bus
                    .call_future(
                        Some(NOTIFICATIONS),
                        NOTIFICATIONS_PATH,
                        NOTIFICATIONS,
                        "CloseNotification",
                        Some(&(id,).to_variant()),
                        None,
                        gio::DBusCallFlags::NONE,
                        -1,
                    )
                    .await;
            }
        });
    }
}

impl Drop for LowBattery {
    fn drop(&mut self) {
        for task in self.starting.take() {
            task.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_battery_is_low_and_critical_only_while_it_runs_the_computer() {
        assert_eq!(stage(50.0, true, 20, 5), Stage::Fine);
        assert_eq!(stage(20.0, true, 20, 5), Stage::Low);
        assert_eq!(stage(5.0, true, 20, 5), Stage::Critical);
        assert_eq!(stage(3.0, false, 20, 5), Stage::Fine);
    }
}
