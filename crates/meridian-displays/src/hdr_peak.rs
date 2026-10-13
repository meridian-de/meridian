//! How bright each display in HDR gets at most, set in place of what its
//! EDID says, by identity: the `hdr-peak` key of `org.meridian.displays`.

use gio::prelude::*;
use glib::Variant;

use crate::layouts::{Identity, settings_with};

pub const KEY: &str = "hdr-peak";

type PeakTuple = (String, String, String, String, f64);

/// The peaks `value`, an `a(ssssd)`, holds; none when it is of another
/// type.
pub fn from_variant(value: &Variant) -> Option<Vec<(Identity, f64)>> {
    let peaks = value.get::<Vec<PeakTuple>>()?;
    Some(
        peaks
            .into_iter()
            .map(|(connector, make, model, serial, peak)| {
                let identity = Identity {
                    connector,
                    make,
                    model,
                    serial,
                };
                (identity, peak)
            })
            .collect(),
    )
}

pub fn to_variant(peaks: &[(Identity, f64)]) -> Variant {
    peaks
        .iter()
        .map(|(identity, peak)| -> PeakTuple {
            (
                identity.connector.clone(),
                identity.make.clone(),
                identity.model.clone(),
                identity.serial.clone(),
                *peak,
            )
        })
        .collect::<Vec<_>>()
        .to_variant()
}

/// The peak set for the display, if one is.
pub fn peak_of(peaks: &[(Identity, f64)], identity: &Identity) -> Option<f64> {
    peaks
        .iter()
        .find(|(kept, _)| kept.same_as(identity))
        .map(|&(_, peak)| peak)
}

/// Keeps the display's peak, or none to go back to its EDID's. False when
/// the schema is not installed.
pub fn save(identity: &Identity, peak: Option<f64>) -> bool {
    let Some(settings) = settings_with(KEY) else {
        return false;
    };
    let mut peaks = from_variant(&settings.value(KEY)).unwrap_or_default();
    peaks.retain(|(kept, _)| !kept.same_as(identity));
    if let Some(peak) = peak {
        peaks.push((identity.clone(), peak));
    }
    if settings.set_value(KEY, &to_variant(&peaks)).is_err() {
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
    fn peaks_come_back_from_their_variant() {
        let peaks = vec![(identity("DP-1", "A1"), 600.0)];
        let variant = to_variant(&peaks);
        assert_eq!(variant.type_().as_str(), "a(ssssd)");
        assert_eq!(from_variant(&variant), Some(peaks));
    }

    #[test]
    fn a_peak_follows_its_display_by_serial_number() {
        let peaks = [(identity("DP-1", "A1"), 600.0)];
        assert_eq!(peak_of(&peaks, &identity("DP-2", "A1")), Some(600.0));
        assert_eq!(peak_of(&peaks, &identity("DP-1", "B2")), None);
    }
}
