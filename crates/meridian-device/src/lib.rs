//! The kind of device Meridian runs on, which the settings' defaults
//! follow.

use std::{
    sync::{Mutex, OnceLock, PoisonError},
    time::Duration,
};

pub use meridian_config::Device;
use meridian_config::{Store, groups::DeviceSettings};

/// How long the first question waits for hostnamed, which the bus may
/// still have to start.
const HOSTNAMED_PATIENCE: Duration = Duration::from_secs(2);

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
    let bus = zbus::blocking::connection::Builder::system()
        .and_then(|builder| builder.method_timeout(HOSTNAMED_PATIENCE).build())
        .inspect_err(|error| tracing::warn!("no system bus to ask the chassis of: {error}"))
        .ok()?;
    zbus::blocking::Proxy::new(
        &bus,
        "org.freedesktop.hostname1",
        "/org/freedesktop/hostname1",
        "org.freedesktop.hostname1",
    )
    .and_then(|hostname| hostname.get_property::<String>("Chassis"))
    .inspect_err(|error| tracing::warn!("hostnamed did not tell the chassis: {error}"))
    .ok()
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
                Device::Tablet,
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
        assert_eq!(named(DeviceType::Tablet), Device::Tablet);
        assert_eq!(named(DeviceType::Desktop), Device::Desktop);
    }
}
