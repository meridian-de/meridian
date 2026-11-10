//! The kind of device Meridian runs on, and the defaults that differ by it.
//! A setting the user never set follows its device's default, and changes
//! with it as the device type is changed; one the user set stays as set,
//! and resetting it brings the device's default back.

use std::{cell::OnceCell, sync::OnceLock};

use gio::prelude::*;
use glib::Variant;

pub const BEHAVIOUR_SCHEMA: &str = "org.meridian.behaviour";
/// Which device the session is on: `automatic`, as its chassis tells, or
/// one named.
pub const DEVICE_TYPE: &str = "device-type";
/// How the built-in display is laid out: `automatic`, as its device
/// type, `mobile` or `desktop`.
pub const LAYOUT: &str = "layout";

const PANEL_SCHEMA: &str = "org.meridian.panel";
const DOCK_SCHEMA: &str = "org.meridian.dock";
const CONTROL_CENTER_SCHEMA: &str = "org.meridian.control-center";
const KEYBOARD_SCHEMA: &str = "org.meridian.keyboard";
const INTERFACE_SCHEMA: &str = "org.gnome.desktop.interface";
const SESSION_SCHEMA: &str = "org.gnome.desktop.session";
const SCREENSAVER_SCHEMA: &str = "org.gnome.desktop.screensaver";
const HOSTNAMED_PATIENCE_MS: i32 = 2000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Device {
    Phone,
    Tablet,
    Laptop,
    Desktop,
}

const PHONE_PANEL: &str = "{'': [('start', 'space'), ('start', 'clock'), \
     ('end', 'privacy'), ('end', 'control-center'), ('end', 'space#2')]}";

const PHONE_CONTROLS: &str = "[('network', 'medium'), ('media', 'large'), \
     ('mobile-data', 'medium'), ('bluetooth', 'medium'), ('do-not-disturb', 'small'), \
     ('torch', 'small'), ('display', 'medium'), ('sound', 'medium'), \
     ('airplane-mode', 'small'), ('rotation-lock', 'small'), ('dark-style', 'small'), \
     ('night-light', 'small'), ('mobile-layout', 'medium'), ('power-mode', 'medium'), \
     ('auto-brightness', 'medium'), ('glass', 'medium')]";

const DEFAULTS: &[(&str, &str, &[Device], &str)] = &[
    (
        PANEL_SCHEMA,
        "height",
        &[Device::Phone, Device::Tablet],
        "40",
    ),
    (PANEL_SCHEMA, "layouts", &[Device::Phone], PHONE_PANEL),
    (
        CONTROL_CENTER_SCHEMA,
        "layout",
        &[Device::Phone],
        PHONE_CONTROLS,
    ),
    (DOCK_SCHEMA, "visibility", &[Device::Phone], "'dodge'"),
    (PANEL_SCHEMA, "style", &[Device::Phone], "'app-color'"),
    (DOCK_SCHEMA, "style", &[Device::Phone], "'transparent'"),
    (SESSION_SCHEMA, "idle-delay", &[Device::Phone], "30"),
    (
        SCREENSAVER_SCHEMA,
        "lock-delay",
        &[Device::Phone, Device::Tablet],
        "5",
    ),
    (
        BEHAVIOUR_SCHEMA,
        "double-tap-to-wake",
        &[Device::Phone, Device::Tablet],
        "true",
    ),
    (
        BEHAVIOUR_SCHEMA,
        "bottom-edge-gestures",
        &[Device::Phone],
        "true",
    ),
    (
        DOCK_SCHEMA,
        "applets",
        &[Device::Phone],
        "[('center', 'apps')]",
    ),
    (DOCK_SCHEMA, "show-running-apps", &[Device::Phone], "false"),
    (
        KEYBOARD_SCHEMA,
        "mode-landscape",
        &[Device::Phone],
        "'floating'",
    ),
    (
        INTERFACE_SCHEMA,
        "clock-show-date",
        &[Device::Phone],
        "false",
    ),
];

impl Device {
    /// Held in the hand, with the power button and the screen of a phone.
    pub fn handheld(self) -> bool {
        matches!(self, Self::Phone | Self::Tablet)
    }

    pub const ALL: [Self; 4] = [Self::Phone, Self::Tablet, Self::Laptop, Self::Desktop];

    pub fn name(self) -> &'static str {
        match self {
            Self::Phone => "phone",
            Self::Tablet => "tablet",
            Self::Laptop => "laptop",
            Self::Desktop => "desktop",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|device| device.name() == name)
    }

    /// What a machine is whose chassis hostnamed tells as `chassis`: a
    /// convertible counts as a laptop, and a server, a virtual machine or
    /// anything not told as a desktop.
    pub fn of_chassis(chassis: &str) -> Self {
        match chassis {
            "handset" => Self::Phone,
            "tablet" => Self::Tablet,
            "laptop" | "convertible" => Self::Laptop,
            _ => Self::Desktop,
        }
    }

    /// The device `behaviour`'s Device Type names, else what this machine's
    /// chassis is.
    pub fn of(behaviour: Option<&gio::Settings>) -> Self {
        behaviour
            .filter(|behaviour| has_key(behaviour, DEVICE_TYPE))
            .and_then(|behaviour| Self::from_name(&behaviour.string(DEVICE_TYPE)))
            .unwrap_or_else(Self::of_this_machine)
    }

    /// The device the session runs on, as its own settings say.
    pub fn current() -> Self {
        thread_local! {
            static BEHAVIOUR: OnceCell<Option<gio::Settings>> = const { OnceCell::new() };
        }
        BEHAVIOUR.with(|behaviour| Self::of(behaviour.get_or_init(behaviour_settings).as_ref()))
    }

    /// What this machine's chassis is, asked of hostnamed once.
    pub fn of_this_machine() -> Self {
        static OF_THIS_MACHINE: OnceLock<Device> = OnceLock::new();
        *OF_THIS_MACHINE
            .get_or_init(|| chassis().map_or(Self::Desktop, |chassis| Self::of_chassis(&chassis)))
    }
}

/// Whether the built-in display, or the only one, is in the Mobile layout,
/// as `behaviour` says: by its Layout, or by the device on Automatic.
pub fn mobile_layout(behaviour: Option<&gio::Settings>) -> bool {
    let layout = behaviour
        .filter(|behaviour| has_key(behaviour, LAYOUT))
        .map(|behaviour| behaviour.string(LAYOUT));
    match layout.as_deref() {
        Some("mobile") => true,
        Some("desktop") => false,
        _ => Device::of(behaviour) == Device::Phone,
    }
}

/// `org.meridian.behaviour`, if it is installed.
pub fn behaviour_settings() -> Option<gio::Settings> {
    gio::SettingsSchemaSource::default()?.lookup(BEHAVIOUR_SCHEMA, true)?;
    Some(gio::Settings::new(BEHAVIOUR_SCHEMA))
}

/// The value of `key`: the one the user set, else its default on the
/// device the session runs on.
pub fn value(settings: &gio::Settings, key: &str) -> Variant {
    value_on(settings, key, Device::current())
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

fn has_key(settings: &gio::Settings, key: &str) -> bool {
    settings
        .settings_schema()
        .is_some_and(|schema| schema.has_key(key))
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
        let directory = tempfile::tempdir().unwrap();
        let source = schemas(directory.path());
        let behaviour = settings(&source, BEHAVIOUR_SCHEMA);
        assert_eq!(Device::of(Some(&behaviour)), Device::of_this_machine());
        behaviour.set_string(DEVICE_TYPE, "phone").unwrap();
        assert_eq!(Device::of(Some(&behaviour)), Device::Phone);
        behaviour.set_string(DEVICE_TYPE, "desktop").unwrap();
        assert_eq!(Device::of(Some(&behaviour)), Device::Desktop);
    }

    #[test]
    fn the_layout_follows_the_device_unless_one_is_chosen() {
        let directory = tempfile::tempdir().unwrap();
        let source = schemas(directory.path());
        let behaviour = settings(&source, BEHAVIOUR_SCHEMA);
        behaviour.set_string(DEVICE_TYPE, "phone").unwrap();
        assert!(mobile_layout(Some(&behaviour)));
        behaviour.set_string(LAYOUT, "desktop").unwrap();
        assert!(!mobile_layout(Some(&behaviour)));
        behaviour.set_string(DEVICE_TYPE, "tablet").unwrap();
        behaviour.set_string(LAYOUT, "mobile").unwrap();
        assert!(mobile_layout(Some(&behaviour)));
        behaviour.reset(LAYOUT);
        assert!(!mobile_layout(Some(&behaviour)));
    }

    #[test]
    fn a_setting_follows_the_device_until_it_is_set_and_after_it_is_reset() {
        let directory = tempfile::tempdir().unwrap();
        let source = schemas(directory.path());
        let panel = settings(&source, PANEL_SCHEMA);
        let height = |device| value_on(&panel, "height", device).get::<i32>().unwrap();
        assert_eq!((height(Device::Phone), height(Device::Desktop)), (40, 32));
        panel.set_int("height", 36).unwrap();
        assert!(is_set(&panel, "height"));
        assert_eq!((height(Device::Phone), height(Device::Desktop)), (36, 36));
        panel.reset("height");
        assert_eq!((height(Device::Phone), height(Device::Desktop)), (40, 32));
        // Set to the schema's own default, it stays so on a phone.
        panel.set_int("height", 32).unwrap();
        assert_eq!(height(Device::Phone), 32);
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
