//! The battery's level from `UPower`, for the corner of the lock and login
//! screens, on machines that have one: colored as the desktop's is, by
//! whether it charges, Power Saver and the levels it is low and critical
//! at.

use std::{cell::RefCell, rc::Rc};

use gio::prelude::*;
use meridian_toolkit::{Charge, Tint};

use crate::settings_if_installed;

/// `UPower`'s states of a battery: charging, then full, and kept from
/// charging while plugged in, as by a limit to its charge.
const CHARGING: u32 = 1;
const FULLY_CHARGED: u32 = 4;
const PENDING_CHARGE: u32 = 5;

#[derive(Debug, Clone, PartialEq)]
pub struct Level {
    pub percentage: f64,
    pub charge: Charge,
}

pub(crate) struct Battery {
    proxies: Rc<RefCell<[Option<gio::DBusProxy>; 2]>>,
    finding: glib::JoinHandle<()>,
}

impl Battery {
    pub(crate) fn follow(changed: impl Fn(Option<Level>) + 'static) -> Self {
        let proxies = Rc::new(RefCell::new([None, None]));
        let found = Rc::downgrade(&proxies);
        let finding = glib::spawn_future_local(async move {
            let proxy = |name, path, interface| {
                gio::DBusProxy::for_bus_future(
                    gio::BusType::System,
                    gio::DBusProxyFlags::DO_NOT_AUTO_START,
                    None,
                    name,
                    path,
                    interface,
                )
            };
            let Ok(device) = proxy(
                "org.freedesktop.UPower",
                "/org/freedesktop/UPower/devices/DisplayDevice",
                "org.freedesktop.UPower.Device",
            )
            .await
            else {
                return;
            };
            let profiles = proxy(
                "org.freedesktop.UPower.PowerProfiles",
                "/org/freedesktop/UPower/PowerProfiles",
                "org.freedesktop.UPower.PowerProfiles",
            )
            .await
            .ok();
            let Some(proxies) = found.upgrade() else {
                return;
            };
            let behaviour = settings_if_installed("org.meridian.behaviour");
            let changed = Rc::new(changed);
            let tell = {
                let (device, profiles) = (device.clone(), profiles.clone());
                move || changed(level(&device, profiles.as_ref(), behaviour.as_ref()))
            };
            tell();
            for followed in std::iter::once(&device).chain(profiles.as_ref()) {
                let tell = tell.clone();
                followed.connect_local("g-properties-changed", false, move |_| {
                    tell();
                    None
                });
            }
            proxies.replace([Some(device), profiles]);
        });
        Self { proxies, finding }
    }
}

impl Drop for Battery {
    fn drop(&mut self) {
        self.finding.abort();
        self.proxies.take();
    }
}

fn level(
    device: &gio::DBusProxy,
    profiles: Option<&gio::DBusProxy>,
    behaviour: Option<&gio::Settings>,
) -> Option<Level> {
    let cached = |name| device.cached_property(name);
    if !cached("IsPresent")?.get::<bool>()? {
        return None;
    }
    let percentage: f64 = cached("Percentage")?.get()?;
    let state: u32 = cached("State")
        .and_then(|state| state.get())
        .unwrap_or_default();
    let saving = profiles
        .and_then(|profiles| profiles.cached_property("ActiveProfile"))
        .and_then(|active| active.get::<String>())
        .is_some_and(|active| active == "power-saver");
    let at = |key: &str, fallback: u32| {
        behaviour
            .filter(|behaviour| {
                behaviour
                    .settings_schema()
                    .is_some_and(|schema| schema.has_key(key))
            })
            .map_or(fallback, |behaviour| behaviour.uint(key))
    };
    Some(Level {
        percentage,
        charge: Charge {
            level: (percentage / 100.0) as f32,
            charging: state == CHARGING,
            tint: Tint::of(
                percentage,
                matches!(state, CHARGING | FULLY_CHARGED | PENDING_CHARGE),
                saving,
                f64::from(at("low-battery-level", 20)),
                f64::from(at("critical-battery-level", 5)),
            ),
            written: false,
        },
    })
}
