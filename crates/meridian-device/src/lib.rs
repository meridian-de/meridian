//! The kind of device Meridian runs on, which the settings' defaults
//! follow.

use std::{
    fs,
    sync::{Mutex, OnceLock, PoisonError},
};

pub use meridian_config::Device;
use meridian_config::{Store, groups::DeviceSettings};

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

/// What this machine's chassis is, read once from local system metadata.
pub fn of_this_machine() -> Device {
    static OF_THIS_MACHINE: OnceLock<Device> = OnceLock::new();
    *OF_THIS_MACHINE
        .get_or_init(|| chassis().map_or(Device::Desktop, |chassis| Device::of_chassis(&chassis)))
}

fn chassis() -> Option<String> {
    if let Ok(content) = fs::read_to_string("/etc/machine-info")
        && let Some(chassis) = parse_machine_info_chassis(&content)
    {
        return Some(chassis);
    }
    if let Ok(content) = fs::read_to_string("/sys/class/dmi/id/chassis_type")
        && let Some(chassis) = parse_smbios_chassis(&content)
    {
        return Some(chassis.to_owned());
    }
    if let Ok(content) = fs::read_to_string("/sys/firmware/devicetree/base/chassis-type")
        && let Some(chassis) = parse_devicetree_chassis(&content)
    {
        return Some(chassis.to_owned());
    }
    if let Ok(content) = fs::read_to_string("/sys/firmware/acpi/pm_profile")
        && let Some(chassis) = parse_acpi_pm_profile(&content)
    {
        return Some(chassis.to_owned());
    }
    None
}

fn parse_machine_info_chassis(content: &str) -> Option<String> {
    content.lines().find_map(|line| {
        let value = line.trim().strip_prefix("CHASSIS=")?.trim();
        let unquoted = value
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .or_else(|| value.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
            .unwrap_or(value);
        (!unquoted.is_empty()).then(|| unquoted.to_owned())
    })
}

fn parse_smbios_chassis(content: &str) -> Option<&'static str> {
    let code: u32 = content.trim().parse().ok()?;
    match code {
        0x03 | 0x04 | 0x05 | 0x06 | 0x07 | 0x0d | 0x0f | 0x10 | 0x18 | 0x23 | 0x24 => {
            Some("desktop")
        }
        0x08 | 0x09 | 0x0a | 0x0e => Some("laptop"),
        0x0b => Some("handset"),
        0x11 | 0x17 | 0x1c | 0x1d => Some("server"),
        0x1e => Some("tablet"),
        0x1f | 0x20 => Some("convertible"),
        0x21 | 0x22 => Some("embedded"),
        _ => None,
    }
}

fn parse_devicetree_chassis(content: &str) -> Option<&str> {
    let trimmed = content.trim_end_matches('\0').trim();
    (!trimmed.is_empty()).then_some(trimmed)
}

fn parse_acpi_pm_profile(content: &str) -> Option<&'static str> {
    match content.trim().parse::<u32>().ok()? {
        1 | 3 | 6 => Some("desktop"),
        2 => Some("laptop"),
        4 | 5 | 7 => Some("server"),
        8 => Some("tablet"),
        _ => None,
    }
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
    fn smbios_and_system_chassis_parsers_map_expected_devices() {
        assert_eq!(parse_smbios_chassis("3\n"), Some("desktop"));
        assert_eq!(parse_smbios_chassis("10\n"), Some("laptop"));
        assert_eq!(parse_smbios_chassis("11\n"), Some("handset"));
        assert_eq!(parse_smbios_chassis("30\n"), Some("tablet"));
        assert_eq!(parse_smbios_chassis("31\n"), Some("convertible"));
        assert_eq!(parse_smbios_chassis("2\n"), None);
        assert_eq!(parse_smbios_chassis("not-a-number"), None);

        assert_eq!(
            parse_machine_info_chassis("PRETTY_HOSTNAME=Pad\nCHASSIS=\"tablet\"\n"),
            Some("tablet".to_owned())
        );
        assert_eq!(
            parse_machine_info_chassis("CHASSIS=laptop\n"),
            Some("laptop".to_owned())
        );
        assert_eq!(parse_machine_info_chassis("CHASSIS=\n"), None);

        assert_eq!(parse_devicetree_chassis("tablet\0"), Some("tablet"));
        assert_eq!(parse_devicetree_chassis("\0"), None);

        assert_eq!(parse_acpi_pm_profile("2\n"), Some("laptop"));
        assert_eq!(parse_acpi_pm_profile("8\n"), Some("tablet"));
        assert_eq!(parse_acpi_pm_profile("0\n"), None);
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
