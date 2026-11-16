//! The displays held to 8 bits a color channel though they could show 10,
//! by identity, in the displays settings. Kept for a display wherever it
//! is plugged in, apart from the layouts.

use meridian_config::{Store, groups::Displays};

use crate::layouts::Identity;

/// Whether the display is among those held to 8 bits.
pub fn is_held(held: &[Identity], identity: &Identity) -> bool {
    held.iter().any(|kept| kept.same_as(identity))
}

/// Keeps whether each display shows 10 bits. False when it could not be
/// kept.
pub fn save(ten_bit: &[(Identity, bool)]) -> bool {
    let kept = Store::desktop().update::<Displays>(|displays| {
        for (identity, on) in ten_bit {
            displays.eight_bit.retain(|kept| !kept.same_as(identity));
            if !on {
                displays.eight_bit.push(identity.clone());
            }
        }
    });
    kept.inspect_err(|error| tracing::warn!("the displays' bits were not kept: {error}"))
        .is_ok()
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
