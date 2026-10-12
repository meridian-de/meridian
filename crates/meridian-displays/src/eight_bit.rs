//! The displays held to 8 bits a color channel though they could show 10,
//! by identity: the `eight-bit` key of `org.meridian.displays`. Kept for a
//! display wherever it is plugged in, apart from the layouts.

use gio::prelude::*;
use glib::Variant;

use crate::layouts::{Identity, SCHEMA};

pub const KEY: &str = "eight-bit";

type IdentityTuple = (String, String, String, String);

/// The displays `value`, an `a(ssss)`, holds; none when it is of another
/// type.
pub fn from_variant(value: &Variant) -> Option<Vec<Identity>> {
    let held = value.get::<Vec<IdentityTuple>>()?;
    Some(
        held.into_iter()
            .map(|(connector, make, model, serial)| Identity {
                connector,
                make,
                model,
                serial,
            })
            .collect(),
    )
}

pub fn to_variant(held: &[Identity]) -> Variant {
    held.iter()
        .map(|identity| -> IdentityTuple {
            (
                identity.connector.clone(),
                identity.make.clone(),
                identity.model.clone(),
                identity.serial.clone(),
            )
        })
        .collect::<Vec<_>>()
        .to_variant()
}

/// Whether the display is among those held to 8 bits.
pub fn is_held(held: &[Identity], identity: &Identity) -> bool {
    held.iter().any(|kept| kept.same_as(identity))
}

/// Keeps whether each display shows 10 bits. False when the schema is not
/// installed.
pub fn save(ten_bit: &[(Identity, bool)]) -> bool {
    let Some(schema) =
        gio::SettingsSchemaSource::default().and_then(|source| source.lookup(SCHEMA, true))
    else {
        return false;
    };
    if !schema.has_key(KEY) {
        return false;
    }
    let settings = gio::Settings::new(SCHEMA);
    let mut held = from_variant(&settings.value(KEY)).unwrap_or_default();
    for (identity, on) in ten_bit {
        held.retain(|kept| !kept.same_as(identity));
        if !on {
            held.push(identity.clone());
        }
    }
    if settings.set_value(KEY, &to_variant(&held)).is_err() {
        return false;
    }
    gio::Settings::sync();
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity(connector: &str, serial: &str) -> Identity {
        Identity {
            connector: connector.to_owned(),
            make: "Meridian".to_owned(),
            model: "Wide 27".to_owned(),
            serial: serial.to_owned(),
        }
    }

    #[test]
    fn displays_held_come_back_from_their_variant() {
        let held = vec![identity("DP-1", "A1"), identity("HDMI-A-1", "")];
        let variant = to_variant(&held);
        assert_eq!(variant.type_().as_str(), "a(ssss)");
        assert_eq!(from_variant(&variant), Some(held));
    }

    #[test]
    fn a_display_is_held_on_any_connector_by_its_serial_number() {
        let held = [identity("DP-1", "A1")];
        assert!(is_held(&held, &identity("DP-2", "A1")));
        assert!(!is_held(&held, &identity("DP-1", "B2")));
    }

    #[test]
    fn look_alikes_without_a_serial_number_are_held_by_connector() {
        let held = [identity("DP-1", "")];
        assert!(is_held(&held, &identity("DP-1", "")));
        assert!(!is_held(&held, &identity("DP-2", "")));
    }
}
