//! How Meridian's displays are laid out and kept: the layouts kept for each
//! set of displays, how a new setup of them is worked out, a client that
//! sets them up, and the command that drives it.

pub mod arrangement;
pub mod client;
pub mod command;
pub mod eight_bit;
pub mod hdr_peak;
pub mod layouts;
mod protocols;

const BUILT_IN: [&str; 3] = ["eDP", "LVDS", "DSI"];

/// Whether the display on `connector`, as `eDP-1`, is built into the
/// computer.
pub fn is_built_in(connector: &str) -> bool {
    BUILT_IN.iter().any(|kind| connector.starts_with(kind))
}

/// Of the displays on `connectors`, the one that turns with the device and
/// is laid out as the device is: the built-in one, else the only one.
pub fn turning<'a>(connectors: &[&'a str]) -> Option<&'a str> {
    connectors
        .iter()
        .copied()
        .find(|connector| is_built_in(connector))
        .or(match connectors {
            [only] => Some(*only),
            _ => None,
        })
}

/// Whether a display in the Mobile layout, when `mobile` says one is, has
/// no other display beside it among those on `connectors`, but built-in
/// ones: windows there have no buttons and close by other means.
pub fn mobile_alone(mobile: bool, connectors: &[&str]) -> bool {
    mobile && (connectors.len() <= 1 || connectors.iter().all(|connector| is_built_in(connector)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mobile_display_is_alone_beside_built_in_displays_only() {
        assert!(mobile_alone(true, &["DSI-1"]));
        assert!(mobile_alone(true, &["DSI-1", "DSI-2"]));
        assert!(mobile_alone(true, &["HEADLESS-1"]));
        assert!(!mobile_alone(true, &["DSI-1", "HDMI-A-1"]));
        assert!(!mobile_alone(false, &["DSI-1"]));
    }

    #[test]
    fn the_built_in_display_turns_else_the_only_one() {
        assert_eq!(turning(&["HDMI-A-1", "eDP-1"]), Some("eDP-1"));
        assert_eq!(turning(&["HDMI-A-1"]), Some("HDMI-A-1"));
        assert_eq!(turning(&["HDMI-A-1", "DP-1"]), None);
        assert_eq!(turning(&[]), None);
    }

    #[test]
    fn panels_are_built_in_and_displays_plugged_in_are_not() {
        for connector in ["eDP-1", "DSI-1", "LVDS-1"] {
            assert!(is_built_in(connector), "{connector}");
        }
        for connector in ["HDMI-A-1", "DP-2", "HEADLESS-1", "Writeback-1"] {
            assert!(!is_built_in(connector), "{connector}");
        }
    }
}
