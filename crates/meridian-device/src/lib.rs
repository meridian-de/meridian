//! The kind of device Meridian runs on, which the settings' defaults
//! follow.

use std::sync::{Mutex, OnceLock, PoisonError};

use gio::prelude::*;
use glib::Variant;
pub use meridian_config::Device;
use meridian_config::{Store, groups::DeviceSettings};

const HOSTNAMED_PATIENCE_MS: i32 = 2000;

/// The device `settings` name, else what this machine's chassis is.
pub fn of(settings: &DeviceSettings) -> Device {
    settings
        .device_type
        .device()
        .unwrap_or_else(of_this_machine)
}

static CURRENT: Mutex<Option<Device>> = Mutex::new(None);

/// The device the session runs on, as its settings file says. It is kept
/// as read, since some processes ask for it on every setting they look
/// up, until `forget` is called as the file is seen to change.
pub fn current() -> Device {
    let mut current = CURRENT.lock().unwrap_or_else(PoisonError::into_inner);
    *current.get_or_insert_with(|| of(&Store::desktop().get()))
}

/// Has `current` read the device's settings again, as their file changed.
pub fn forget() {
    *CURRENT.lock().unwrap_or_else(PoisonError::into_inner) = None;
}

/// What this machine's chassis is, asked of hostnamed once.
pub fn of_this_machine() -> Device {
    static OF_THIS_MACHINE: OnceLock<Device> = OnceLock::new();
    *OF_THIS_MACHINE
        .get_or_init(|| chassis().map_or(Device::Desktop, |chassis| Device::of_chassis(&chassis)))
}

fn chassis() -> Option<String> {
    let bus = gio::bus_get_sync(gio::BusType::System, gio::Cancellable::NONE)
        .inspect_err(|error| tracing::warn!("no system bus to ask the chassis of: {error}"))
        .ok()?;
    let reply = bus
        .call_sync(
            Some("org.freedesktop.hostname1"),
            "/org/freedesktop/hostname1",
            "org.freedesktop.DBus.Properties",
            "Get",
            Some(&("org.freedesktop.hostname1", "Chassis").to_variant()),
            Some(glib::VariantTy::new("(v)").expect("a variant type")),
            gio::DBusCallFlags::NONE,
            HOSTNAMED_PATIENCE_MS,
            gio::Cancellable::NONE,
        )
        .inspect_err(|error| tracing::warn!("hostnamed did not tell the chassis: {error}"))
        .ok()?;
    let (chassis,): (Variant,) = reply.get()?;
    chassis.str().map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_chassis_tells_the_device() {
        let told: Vec<Device> = [
            "handset",
            "tablet",
            "laptop",
            "convertible",
            "desktop",
            "server",
            "vm",
            "",
        ]
        .into_iter()
        .map(Device::of_chassis)
        .collect();
        assert_eq!(
            told,
            [
                Device::Phone,
                Device::Tablet,
                Device::Laptop,
                Device::Laptop,
                Device::Desktop,
                Device::Desktop,
                Device::Desktop,
                Device::Desktop,
            ]
        );
    }

    #[test]
    fn device_type_names_the_device_unless_automatic() {
        use meridian_config::groups::DeviceType;
        let named = |device_type| {
            of(&DeviceSettings {
                device_type,
                ..DeviceSettings::default()
            })
        };
        assert_eq!(named(DeviceType::Automatic), of_this_machine());
        assert_eq!(named(DeviceType::Phone), Device::Phone);
        assert_eq!(named(DeviceType::Desktop), Device::Desktop);
    }
}
