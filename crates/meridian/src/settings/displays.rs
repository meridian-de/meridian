//! How each set of displays was kept: one layout for every set plugged in
//! together, gone back to whenever that set is plugged in again.

/// Which display is which, across restarts and replugging.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Identity {
    pub connector: String,
    pub make: String,
    pub model: String,
    pub serial: String,
}

impl Identity {
    /// Displays of one model tell apart by serial number, or else by where
    /// they are plugged in.
    pub fn same_as(&self, other: &Self) -> bool {
        self.make == other.make
            && self.model == other.model
            && self.serial == other.serial
            && (!self.serial.is_empty() || self.connector == other.connector)
    }
}

/// A display as it was kept.
#[derive(Debug, Clone, PartialEq)]
pub struct Kept {
    pub identity: Identity,
    pub enabled: bool,
    /// 0 by 0 for the mode it comes in.
    pub width: i32,
    pub height: i32,
    /// In mHz; 0 for whatever the display does at that size.
    pub refresh: i32,
    pub x: i32,
    pub y: i32,
    /// A `wl_output` transform.
    pub transform: u32,
    pub scale: f64,
    pub primary: bool,
    pub variable_refresh_rate: bool,
    pub hdr: bool,
}

/// How the displays of one set were kept.
pub type Layout = Vec<Kept>;

/// The layout kept for exactly these displays.
pub fn layout_for<'a>(layouts: &'a [Layout], connected: &[Identity]) -> Option<&'a Layout> {
    layouts.iter().find(|layout| {
        layout.len() == connected.len()
            && connected
                .iter()
                .all(|identity| layout.iter().any(|kept| kept.identity.same_as(identity)))
            && layout.iter().all(|kept| {
                connected
                    .iter()
                    .any(|identity| kept.identity.same_as(identity))
            })
    })
}

/// The display in a layout that is this one, preferring the one on the same
/// connector among look-alikes.
pub fn kept_in<'a>(layout: &'a Layout, identity: &Identity) -> Option<&'a Kept> {
    let mut alike = layout.iter().filter(|kept| kept.identity.same_as(identity));
    let first = alike.next()?;
    Some(
        std::iter::once(first)
            .chain(alike)
            .find(|kept| kept.identity.connector == identity.connector)
            .unwrap_or(first),
    )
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

    fn kept(identity: Identity) -> Kept {
        Kept {
            identity,
            enabled: true,
            width: 0,
            height: 0,
            refresh: 0,
            x: 0,
            y: 0,
            transform: 0,
            scale: 1.0,
            primary: false,
            variable_refresh_rate: false,
            hdr: false,
        }
    }

    #[test]
    fn a_serial_number_follows_a_display_to_another_connector() {
        assert!(identity("DP-1", "A1").same_as(&identity("DP-2", "A1")));
        assert!(!identity("DP-1", "A1").same_as(&identity("DP-1", "B2")));
    }

    #[test]
    fn without_serial_numbers_the_connector_tells_displays_apart() {
        assert!(identity("DP-1", "").same_as(&identity("DP-1", "")));
        assert!(!identity("DP-1", "").same_as(&identity("DP-2", "")));
    }

    #[test]
    fn a_layout_is_for_exactly_its_displays() {
        let alone = vec![kept(identity("DP-1", "A1"))];
        let pair = vec![kept(identity("DP-1", "A1")), kept(identity("DP-2", "B2"))];
        let layouts = [alone.clone(), pair.clone()];
        let connected = [identity("DP-1", "A1")];
        assert_eq!(layout_for(&layouts, &connected), Some(&alone));
        let connected = [identity("DP-2", "B2"), identity("HDMI-1", "A1")];
        assert_eq!(layout_for(&layouts, &connected), Some(&pair));
        assert_eq!(layout_for(&layouts, &[identity("DP-3", "C3")]), None);
    }

    #[test]
    fn look_alikes_are_kept_by_their_connector() {
        let mut left = kept(identity("DP-1", ""));
        left.x = 0;
        let mut right = kept(identity("DP-2", ""));
        right.x = 1920;
        let layout = vec![left, right];
        assert_eq!(
            kept_in(&layout, &identity("DP-2", "")).map(|kept| kept.x),
            Some(1920)
        );
    }
}
