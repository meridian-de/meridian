//! The kind of device Meridian runs on, and the defaults that differ by it.
//! A setting the user never set follows its device's default, and changes
//! with it as the device type is changed; one the user set stays as set,
//! and resetting it brings the device's default back.

use std::sync::{Mutex, OnceLock, PoisonError};

use gio::prelude::*;
use glib::Variant;
pub use meridian_config::Device;
use meridian_config::{Store, groups::DeviceSettings};

const INTERFACE_SCHEMA: &str = "org.gnome.desktop.interface";
const SESSION_SCHEMA: &str = "org.gnome.desktop.session";
const SCREENSAVER_SCHEMA: &str = "org.gnome.desktop.screensaver";
const HOSTNAMED_PATIENCE_MS: i32 = 2000;

const DEFAULTS: &[(&str, &str, &[Device], &str)] = &[
    (SESSION_SCHEMA, "idle-delay", &[Device::Phone], "30"),
    (
        SCREENSAVER_SCHEMA,
        "lock-delay",
        &[Device::Phone, Device::Tablet],
        "5",
    ),
    (
        INTERFACE_SCHEMA,
        "clock-show-date",
        &[Device::Phone],
        "false",
    ),
];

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

/// The value of `key`: the one the user set, else its default on the
/// device the session runs on.
pub fn value(settings: &gio::Settings, key: &str) -> Variant {
    value_on(settings, key, current())
}

/// The value of `key`: the one the user set, else its default on `device`.
pub fn value_on(settings: &gio::Settings, key: &str, device: Device) -> Variant {
    settings
        .user_value(key)
        .unwrap_or_else(|| default_on(settings, key, device))
}

/// The default of `key` on `device`: the device's own where it has one,
/// else the schema's.
pub fn default_on(settings: &gio::Settings, key: &str, device: Device) -> Variant {
    own_default(settings, key, device).unwrap_or_else(|| {
        settings
            .default_value(key)
            .unwrap_or_else(|| settings.value(key))
    })
}

/// Whether `key` is as the user set it, rather than following the device.
pub fn is_set(settings: &gio::Settings, key: &str) -> bool {
    settings.user_value(key).is_some()
}

fn own_default(settings: &gio::Settings, key: &str, device: Device) -> Option<Variant> {
    let schema = settings.settings_schema()?;
    if !schema.has_key(key) {
        return None;
    }
    let id = schema.id();
    let &(_, _, _, text) = DEFAULTS.iter().find(|(schema, named, devices, _)| {
        *schema == id.as_str() && *named == key && devices.contains(&device)
    })?;
    let kind = schema.key(key).value_type();
    Variant::parse(Some(&kind), text)
        .inspect_err(|error| {
            tracing::warn!(
                "{id} {key} on a {}: {text} is no {kind}: {error}",
                device.name()
            );
        })
        .ok()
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
    use std::path::Path;

    use super::*;

    fn schemas(directory: &Path) -> gio::SettingsSchemaSource {
        let status = std::process::Command::new("glib-compile-schemas")
            .arg("--targetdir")
            .arg(directory)
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data"))
            .status()
            .expect("glib-compile-schemas runs");
        assert!(status.success());
        gio::SettingsSchemaSource::from_directory(
            directory,
            gio::SettingsSchemaSource::default().as_ref(),
            false,
        )
        .expect("the schemas compiled")
    }

    fn settings(source: &gio::SettingsSchemaSource, id: &str) -> gio::Settings {
        let schema = source.lookup(id, true).expect("the schema compiled");
        gio::Settings::new_full(&schema, Some(&gio::memory_settings_backend_new()), None)
    }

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

    #[test]
    fn a_setting_follows_the_device_until_it_is_set_and_after_it_is_reset() {
        const KEY: &str = "clock-show-date";
        let directory = tempfile::tempdir().unwrap();
        let source = schemas(directory.path());
        let interface = settings(&source, INTERFACE_SCHEMA);
        let dated = |device| value_on(&interface, KEY, device).get::<bool>().unwrap();
        assert_eq!(
            (dated(Device::Phone), dated(Device::Desktop)),
            (false, true)
        );
        interface.set_boolean(KEY, false).unwrap();
        assert!(is_set(&interface, KEY));
        assert_eq!(
            (dated(Device::Phone), dated(Device::Desktop)),
            (false, false)
        );
        interface.reset(KEY);
        assert_eq!(
            (dated(Device::Phone), dated(Device::Desktop)),
            (false, true)
        );
        // Set to the schema's own default, it stays so on a phone.
        interface.set_boolean(KEY, true).unwrap();
        assert!(dated(Device::Phone));
    }

    #[test]
    fn every_device_default_is_a_value_of_its_key() {
        let directory = tempfile::tempdir().unwrap();
        let source = schemas(directory.path());
        for &(schema, key, devices, text) in DEFAULTS {
            let settings = settings(&source, schema);
            for &device in devices {
                assert!(
                    own_default(&settings, key, device).is_some(),
                    "{schema} {key} on a {}: {text}",
                    device.name()
                );
            }
        }
    }
}
