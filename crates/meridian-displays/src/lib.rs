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

#[cfg(test)]
mod tests {
    use super::*;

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
