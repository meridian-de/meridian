//! Airplane Mode: Wi-Fi, Bluetooth and the modems off together, and what
//! was on back on when it ends. It is a setting of its own, switched by
//! its tile and by Settings and acted on here, rather than read off the
//! radios: Wi-Fi or Bluetooth can be switched back on inside it.

use gio::prelude::*;

use crate::bar::Bars;

pub(super) const AIRPLANE_MODE: &str = "airplane-mode";
pub(super) const AIRPLANE_MODE_PLACED: &str = "airplane-mode-placed";
const RESTORES: &str = "airplane-mode-restores";
const WIFI: &str = "wifi";
const BLUETOOTH: &str = "bluetooth";

impl super::Center {
    pub(super) fn airplane_mode(&self) -> bool {
        (self.settings.behaviour.as_ref()).is_some_and(|behaviour| {
            behaviour.has_key(AIRPLANE_MODE) && behaviour.boolean(AIRPLANE_MODE)
        })
    }
}

impl Bars {
    pub(super) fn follow_airplane_mode(&mut self) {
        let center = &mut self.center;
        let on = center.airplane_mode();
        if on == center.airplane {
            return;
        }
        center.airplane = on;
        let Some(behaviour) = center.settings.behaviour.as_ref() else {
            return;
        };
        if on {
            let were_on: Vec<&str> = [
                (WIFI, center.network.wifi_on()),
                (BLUETOOTH, center.bluetooth.powered()),
            ]
            .into_iter()
            .filter_map(|(radio, on)| on.then_some(radio))
            .collect();
            if let Err(error) = behaviour.set_strv(RESTORES, were_on) {
                tracing::warn!("cannot keep the radios that were on: {error}");
            }
            center.network.set_wifi_on(false);
            center.network.set_modems_on(false);
            center.bluetooth.set_powered(false);
        } else {
            let were_on = behaviour.strv(RESTORES);
            let restored = |radio: &str| were_on.iter().any(|kept| kept == radio);
            center.network.set_modems_on(true);
            if restored(WIFI) {
                center.network.set_wifi_on(true);
            }
            if restored(BLUETOOTH) {
                center.bluetooth.set_powered(true);
            }
        }
    }
}
