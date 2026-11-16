//! Airplane Mode: Wi-Fi, Bluetooth and the modems off together, and what
//! was on back on when it ends. It is a toggle of its own, switched by its
//! tile and by Settings and stored independently of the
//! radios: Wi-Fi or Bluetooth can be switched back on inside it.

use meridian_config::groups::{Radio, Toggles};

use crate::{bar::Bars, config};

pub(super) const AIRPLANE_MODE: &str = "airplane-mode";

impl Bars {
    pub(super) fn follow_airplane_mode(&mut self) {
        let center = &mut self.center;
        let toggles = config::get::<Toggles>();
        if toggles.airplane_mode == center.airplane {
            return;
        }
        center.airplane = toggles.airplane_mode;
        if toggles.airplane_mode {
            let were_on: Vec<Radio> = [
                (Radio::Wifi, center.network.wifi_on()),
                (Radio::Bluetooth, center.bluetooth.powered()),
            ]
            .into_iter()
            .filter_map(|(radio, on)| on.then_some(radio))
            .collect();
            config::change::<Toggles>(|toggles| toggles.airplane_mode_restores = were_on);
            center.network.set_wifi_on(false);
            center.network.set_modems_on(false);
            center.bluetooth.set_powered(false);
        } else {
            let restored = |radio| toggles.airplane_mode_restores.contains(&radio);
            center.network.set_modems_on(true);
            if restored(Radio::Wifi) {
                center.network.set_wifi_on(true);
            }
            if restored(Radio::Bluetooth) {
                center.bluetooth.set_powered(true);
            }
        }
    }
}
