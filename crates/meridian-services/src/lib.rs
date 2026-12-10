//! Shared D-Bus service constants and network link presentation shared by
//! the Meridian shell and settings.

pub mod nm {
    use meridian_locale::tr;

    pub const SERVICE: &str = "org.freedesktop.NetworkManager";
    pub const PATH: &str = "/org/freedesktop/NetworkManager";
    pub const MANAGER: &str = "org.freedesktop.NetworkManager";
    pub const DEVICE: &str = "org.freedesktop.NetworkManager.Device";
    pub const WIRED: &str = "org.freedesktop.NetworkManager.Device.Wired";
    pub const WIRELESS: &str = "org.freedesktop.NetworkManager.Device.Wireless";
    pub const BLUETOOTH: &str = "org.freedesktop.NetworkManager.Device.Bluetooth";
    pub const ACCESS_POINT: &str = "org.freedesktop.NetworkManager.AccessPoint";
    pub const ACTIVE: &str = "org.freedesktop.NetworkManager.Connection.Active";
    pub const SETTINGS_PATH: &str = "/org/freedesktop/NetworkManager/Settings";
    pub const SETTINGS: &str = "org.freedesktop.NetworkManager.Settings";
    pub const CONNECTION: &str = "org.freedesktop.NetworkManager.Settings.Connection";
    pub const IP4_CONFIG: &str = "org.freedesktop.NetworkManager.IP4Config";
    pub const IP6_CONFIG: &str = "org.freedesktop.NetworkManager.IP6Config";

    pub const ETHERNET: u32 = 1;
    pub const WIFI: u32 = 2;
    pub const BLUETOOTH_DEVICE: u32 = 5;
    pub const MODEM: u32 = 8;
    pub const UNAVAILABLE: u32 = 20;
    pub const PREPARING: u32 = 40;
    pub const ACTIVATED: u32 = 100;
    pub const DEACTIVATING: u32 = 110;
    pub const VPN_TYPES: [&str; 2] = ["vpn", "wireguard"];

    pub const AP_PRIVACY: u32 = 0x1;
    pub const AP_SEC_KEY_MGMT_PSK: u32 = 0x100;
    pub const AP_SEC_KEY_MGMT_802_1X: u32 = 0x200;
    pub const AP_SEC_KEY_MGMT_SAE: u32 = 0x400;

    /// Security mode of a `NetworkManager` Wi-Fi access point from its
    /// `Flags`, `WpaFlags`, and `RsnFlags` properties.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum WifiSecurity {
        Open,
        Psk,
        Sae,
    }

    impl WifiSecurity {
        #[must_use]
        pub fn from_ap_flags(flags: u32, wpa: u32, rsn: u32) -> Self {
            if flags & AP_PRIVACY == 0 && wpa == 0 && rsn == 0 {
                return Self::Open;
            }
            if rsn & AP_SEC_KEY_MGMT_SAE != 0 && (rsn | wpa) & AP_SEC_KEY_MGMT_PSK == 0 {
                return Self::Sae;
            }
            Self::Psk
        }

        #[must_use]
        pub fn is_secured(self) -> bool {
            self != Self::Open
        }

        #[must_use]
        pub fn key_mgmt(self) -> Option<&'static str> {
            match self {
                Self::Open => None,
                Self::Psk => Some("wpa-psk"),
                Self::Sae => Some("sae"),
            }
        }
    }

    /// A non-Wi-Fi network link kind as shown in the shell and Settings.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum LinkKind {
        Ethernet,
        /// A cable adapter or a phone sharing its connection over USB.
        UsbEthernet,
        /// A phone sharing its connection over Bluetooth, by its name.
        Bluetooth(String),
        Mobile,
    }

    impl LinkKind {
        pub fn title(&self) -> String {
            match self {
                Self::Ethernet => tr!("wired"),
                Self::UsbEthernet => tr!("usb-ethernet"),
                Self::Bluetooth(name) => name.clone(),
                Self::Mobile => tr!("mobile-broadband"),
            }
        }

        pub fn icon(&self) -> &'static str {
            match self {
                Self::Ethernet | Self::UsbEthernet => "network-wired-symbolic",
                Self::Bluetooth(_) => "bluetooth-active-symbolic",
                Self::Mobile => "network-cellular-connected-symbolic",
            }
        }

        pub fn status(&self, state: u32, connection: Option<&str>) -> String {
            match (state, connection) {
                (ACTIVATED, Some(connection)) => connection.to_owned(),
                (ACTIVATED, None) => tr!("connected"),
                (PREPARING..ACTIVATED, _) => tr!("connecting"),
                (DEACTIVATING, _) => tr!("disconnecting"),
                (..=UNAVAILABLE, _) if *self == Self::Ethernet => tr!("cable-unplugged"),
                (..=UNAVAILABLE, _) => tr!("unavailable"),
                _ => tr!("disconnected"),
            }
        }
    }
}

pub mod bluez {
    pub const SERVICE: &str = "org.bluez";
    pub const ADAPTER: &str = "org.bluez.Adapter1";
    pub const DEVICE: &str = "org.bluez.Device1";
    pub const BATTERY: &str = "org.bluez.Battery1";
}

pub mod upower {
    pub const SERVICE: &str = "org.freedesktop.UPower";
    pub const PATH: &str = "/org/freedesktop/UPower";
    pub const DEVICE: &str = "org.freedesktop.UPower.Device";
    pub const DISPLAY_DEVICE: &str = "/org/freedesktop/UPower/devices/DisplayDevice";
    pub const PROFILES: &str = "org.freedesktop.UPower.PowerProfiles";
    pub const PROFILES_PATH: &str = "/org/freedesktop/UPower/PowerProfiles";
}

pub mod login1 {
    pub const SERVICE: &str = "org.freedesktop.login1";
    pub const PATH: &str = "/org/freedesktop/login1";
    pub const MANAGER: &str = "org.freedesktop.login1.Manager";
    pub const SESSION: &str = "org.freedesktop.login1.Session";
    pub const SELF_SESSION: &str = "/org/freedesktop/login1/session/auto";
}

#[cfg(test)]
mod tests {
    use super::nm::{AP_PRIVACY, AP_SEC_KEY_MGMT_PSK, AP_SEC_KEY_MGMT_SAE, LinkKind, WifiSecurity};

    #[test]
    fn link_kind_icons_match_each_variant() {
        assert_eq!(LinkKind::Ethernet.icon(), "network-wired-symbolic");
        assert_eq!(LinkKind::UsbEthernet.icon(), "network-wired-symbolic");
        assert_eq!(
            LinkKind::Bluetooth("Phone".to_owned()).icon(),
            "bluetooth-active-symbolic"
        );
        assert_eq!(
            LinkKind::Mobile.icon(),
            "network-cellular-connected-symbolic"
        );
        assert_eq!(LinkKind::Bluetooth("Phone".to_owned()).title(), "Phone");
        assert_eq!(
            LinkKind::Ethernet.status(super::nm::PREPARING, None),
            "Connecting…"
        );
        assert_eq!(
            LinkKind::Ethernet.status(super::nm::DEACTIVATING, None),
            "Disconnecting…"
        );
    }

    #[test]
    fn wifi_security_distinguishes_open_psk_transition_and_sae_only_aps() {
        assert_eq!(WifiSecurity::from_ap_flags(0, 0, 0), WifiSecurity::Open);
        assert!(!WifiSecurity::Open.is_secured());
        assert_eq!(WifiSecurity::Open.key_mgmt(), None);

        assert_eq!(
            WifiSecurity::from_ap_flags(AP_PRIVACY, 0, 0),
            WifiSecurity::Psk
        );
        assert_eq!(
            WifiSecurity::from_ap_flags(AP_PRIVACY, AP_SEC_KEY_MGMT_PSK, 0),
            WifiSecurity::Psk
        );
        assert_eq!(
            WifiSecurity::from_ap_flags(AP_PRIVACY, 0, 0x188),
            WifiSecurity::Psk
        );
        // WPA2/WPA3 transition advertises both PSK and SAE.
        assert_eq!(
            WifiSecurity::from_ap_flags(
                AP_PRIVACY,
                0,
                0x88 | AP_SEC_KEY_MGMT_PSK | AP_SEC_KEY_MGMT_SAE,
            ),
            WifiSecurity::Psk
        );
        assert_eq!(WifiSecurity::Psk.key_mgmt(), Some("wpa-psk"));

        // WPA3-Personal only advertises SAE without PSK.
        let sae = WifiSecurity::from_ap_flags(AP_PRIVACY, 0, 0x88 | AP_SEC_KEY_MGMT_SAE);
        assert_eq!(sae, WifiSecurity::Sae);
        assert!(sae.is_secured());
        assert_eq!(sae.key_mgmt(), Some("sae"));
        assert_eq!(
            WifiSecurity::from_ap_flags(0, 0, AP_SEC_KEY_MGMT_SAE),
            WifiSecurity::Sae
        );
    }
}
