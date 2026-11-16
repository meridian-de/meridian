//! How each set of displays was kept: one layout for every set plugged in
//! together, gone back to whenever that set is plugged in again. Kept in
//! the displays settings.

pub use meridian_config::groups::{DisplayIdentity as Identity, KeptDisplay as Kept};
use meridian_config::{Store, groups::Displays};

/// How the displays of one set were kept.
pub type Layout = Vec<Kept>;

fn same_displays(connected: &[Identity], layout: &Layout) -> bool {
    layout.len() == connected.len()
        && connected
            .iter()
            .all(|identity| layout.iter().any(|kept| kept.identity.same_as(identity)))
        && layout.iter().all(|kept| {
            connected
                .iter()
                .any(|identity| kept.identity.same_as(identity))
        })
}

/// The layout kept for exactly these displays.
pub fn layout_for<'a>(layouts: &'a [Layout], connected: &[Identity]) -> Option<&'a Layout> {
    layouts
        .iter()
        .find(|layout| same_displays(connected, layout))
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

/// The layouts kept.
pub fn load() -> Vec<Layout> {
    Store::desktop().get::<Displays>().layouts
}

/// Takes the place of any layout kept for the same displays. False when it
/// could not be kept.
pub fn save(layout: Layout) -> bool {
    let identities: Vec<Identity> = layout.iter().map(|kept| kept.identity.clone()).collect();
    let kept = Store::desktop().update::<Displays>(|displays| {
        displays
            .layouts
            .retain(|kept| !same_displays(&identities, kept));
        displays.layouts.push(layout);
    });
    kept.inspect_err(|error| tracing::warn!("the displays' layout was not kept: {error}"))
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
