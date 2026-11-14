//! The pages of Settings as searches find them: each page's name, which
//! Settings opens it by, its title and icon, more words it is found by,
//! and the rows on it, each by its title and the key of its view on the
//! page. Search finds pages by them; Settings' own search finds the rows
//! too and opens a page at the row found.

use meridian_i18n::{gettext, gettext_noop};

/// A page of Settings.
pub struct Page {
    pub name: &'static str,
    pub title: &'static str,
    pub icon: &'static str,
    keywords: &'static str,
    pub rows: &'static [Row],
}

/// A row or a group of rows on a page: its title, and the key its view is
/// kept by on the page.
pub struct Row {
    pub title: &'static str,
    pub key: &'static str,
}

const fn row(title: &'static str, key: &'static str) -> Row {
    Row { title, key }
}

impl Page {
    /// Whether `text`, in lower case, finds it: in its title, starting a
    /// word of a row's or one of its other words; several words are found
    /// together.
    pub fn matches(&self, text: &str) -> bool {
        gettext(self.title).to_lowercase().contains(text)
            || self.rows.iter().any(|row| row.matches(text))
            || if text.contains(' ') {
                self.keywords.contains(text)
            } else {
                self.keywords.split(' ').any(|word| word.starts_with(text))
            }
    }

    /// The rows `text`, in lower case, finds on it.
    pub fn rows_found<'a>(&'a self, text: &'a str) -> impl Iterator<Item = &'a Row> + 'a {
        self.rows.iter().filter(move |row| row.matches(text))
    }

    /// What it is listed only with.
    pub fn needs(&self) -> Needs {
        match self.name {
            "mobile" => Needs::MobileDisplay,
            "mobile-network" => Needs::Modem,
            _ => Needs::Nothing,
        }
    }
}

/// What a page is listed only with: the Mobile layout's page while a
/// display is in it, the mobile network's while there is a modem.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Needs {
    Nothing,
    MobileDisplay,
    Modem,
}

impl Row {
    /// Whether `text`, in lower case, starts a word of its title.
    pub fn matches(&self, text: &str) -> bool {
        let title = gettext(self.title).to_lowercase();
        title
            .match_indices(text)
            .any(|(at, _)| !title[..at].ends_with(char::is_alphanumeric))
    }
}

/// The page named `name`.
pub fn page(name: &str) -> Option<&'static Page> {
    PAGES.iter().find(|page| page.name == name)
}

pub const PAGES: &[Page] = &[
    Page {
        name: "displays",
        title: gettext_noop("Displays"),
        icon: "video-display-symbolic",
        keywords: "monitors screens resolution scale refresh rate brightness arrangement night light warm",
        rows: &[
            row(gettext_noop("Arrangement"), "arrangement"),
            row(gettext_noop("Brightness"), "brightness"),
            row(
                gettext_noop("Displays Plugged In by Cable"),
                "external-brightness",
            ),
            row(
                gettext_noop("Same Brightness Everywhere"),
                "same-brightness",
            ),
            row(gettext_noop("Night Light"), "night-light"),
        ],
    },
    Page {
        name: "wifi",
        title: gettext_noop("Wi-Fi"),
        icon: "network-wireless-symbolic",
        keywords: "wifi wi-fi wireless internet connection password hidden network",
        rows: &[row(gettext_noop("Known Networks"), "known")],
    },
    Page {
        name: "mobile-network",
        title: gettext_noop("Mobile Network"),
        icon: "network-cellular-signal-excellent-symbolic",
        keywords: "cellular mobile data sim pin roaming operator carrier access point apn",
        rows: &[],
    },
    Page {
        name: "network",
        title: gettext_noop("Network"),
        icon: "network-wired-symbolic",
        keywords: "ethernet wired internet connection vpn wireguard openvpn tailscale mobile modem tethering",
        rows: &[
            row(gettext_noop("Airplane Mode"), "airplane-mode"),
            row(gettext_noop("VPN"), "vpn"),
        ],
    },
    Page {
        name: "bluetooth",
        title: gettext_noop("Bluetooth"),
        icon: "bluetooth-symbolic",
        keywords: "bluetooth devices pair headphones speaker keyboard mouse",
        rows: &[row(gettext_noop("Nearby Devices"), "nearby")],
    },
    Page {
        name: "sound",
        title: gettext_noop("Sound"),
        icon: "audio-speakers-symbolic",
        keywords: "volume audio speakers headphones microphone output input apps alerts bell louder balance profile level test recording",
        rows: &[
            row(gettext_noop("Louder Than 100%"), "louder"),
            row(gettext_noop("Alerts"), "alerts"),
            row(gettext_noop("Alert Sounds"), "event-sounds"),
            row(gettext_noop("Sound Theme"), "theme-name"),
            row(gettext_noop("App Bells"), "audible-bell"),
            row(gettext_noop("Vibration"), "vibration"),
            row(gettext_noop("Strength"), "vibration-strength"),
            row(gettext_noop("Long Press"), "vibrate-long-press"),
            row(gettext_noop("Gestures"), "vibrate-edges"),
            row(gettext_noop("Switches and Sliders"), "vibrate-controls"),
            row(gettext_noop("Volume Keys"), "keys"),
            row(gettext_noop("Volume Step"), "volume-step"),
            row(gettext_noop("Volume Slider"), "volume-slider-side"),
        ],
    },
    Page {
        name: "power",
        title: gettext_noop("Power"),
        icon: "power-profile-balanced-symbolic",
        keywords: "energy mode performance balanced saver battery percentage screen blank idle",
        rows: &[
            row(gettext_noop("Power Mode"), "mode"),
            row(gettext_noop("Battery"), "battery"),
            row(
                gettext_noop("Show Battery Percentage"),
                "show-battery-percentage",
            ),
            row(gettext_noop("Low Battery"), "low"),
            row(
                gettext_noop("Power Saver When Low"),
                "low-battery-power-saver",
            ),
            row(gettext_noop("Blank Screen Delay"), "idle-delay"),
            row(gettext_noop("Automatic Suspend"), "suspend"),
            row(gettext_noop("Power Button"), "power-button"),
            row(gettext_noop("Double Tap to Wake"), "double-tap-to-wake"),
        ],
    },
    Page {
        name: "keyboard",
        title: gettext_noop("Keyboard"),
        icon: "input-keyboard-symbolic",
        keywords: "layouts input sources language repeat compose",
        rows: &[
            row(gettext_noop("Input Sources"), "sources"),
            row(gettext_noop("Typing"), "typing"),
            row(gettext_noop("On-Screen Keyboard"), "on-screen"),
            row(gettext_noop("Number Row"), "number-row"),
            row(gettext_noop("Glide Typing"), "glide"),
            row(gettext_noop("Word Suggestions"), "completions"),
            row(gettext_noop("Autocorrect"), "autocorrect"),
            row(gettext_noop("Your Words"), "words"),
        ],
    },
    Page {
        name: "shortcuts",
        title: gettext_noop("Keyboard Shortcuts"),
        icon: "preferences-desktop-keyboard-shortcuts-symbolic",
        keywords: "keys bindings hotkeys",
        rows: &[row(gettext_noop("Custom Shortcuts"), "custom")],
    },
    Page {
        name: "mouse",
        title: gettext_noop("Mouse & Touchpad"),
        icon: "input-mouse-symbolic",
        keywords: "pointer speed scrolling tap click",
        rows: &[
            row(
                gettext_noop("Hide While Typing"),
                "pointer-hides-while-typing",
            ),
            row(gettext_noop("Hide When Still"), "pointer-hides-when-still"),
            row(gettext_noop("Primary Button"), "left-handed"),
            row(gettext_noop("Pointer Speed"), "speed"),
            row(gettext_noop("Natural Scrolling"), "natural-scroll"),
            row(gettext_noop("Touchpad"), "touchpad"),
            row(gettext_noop("Disable While Typing"), "disable-while-typing"),
            row(gettext_noop("Tap to Click"), "tap-to-click"),
            row(gettext_noop("Secondary Click"), "click-method"),
        ],
    },
    Page {
        name: "appearance",
        title: gettext_noop("Appearance"),
        icon: "preferences-desktop-appearance-symbolic",
        keywords: "dark light style accent colour color wallpaper background glass titlebar buttons animations",
        rows: &[
            row(gettext_noop("Style"), "style"),
            row(gettext_noop("Background"), "background"),
            row(gettext_noop("Picture Position"), "picture-options"),
            row(gettext_noop("Glass"), "glass"),
            row(gettext_noop("Tint with Accent"), "glass-tint"),
            row(gettext_noop("Always Dark"), "shell-dark"),
            row(gettext_noop("Animations"), "motion"),
            row(gettext_noop("Minimize Effect"), "minimize-effect"),
        ],
    },
    Page {
        name: "themes",
        title: gettext_noop("Themes"),
        icon: "applications-graphics-symbolic",
        keywords: "icons cursor pointer size gtk",
        rows: &[
            row(gettext_noop("Cursor"), "cursor"),
            row(gettext_noop("Cursor Size"), "cursor-size"),
        ],
    },
    Page {
        name: "fonts",
        title: gettext_noop("Fonts"),
        icon: "preferences-desktop-font-symbolic",
        keywords: "text typeface monospace titlebar hinting antialiasing scaling size",
        rows: &[
            row(gettext_noop("Hinting"), "font-hinting"),
            row(gettext_noop("Antialiasing"), "font-antialiasing"),
            row(gettext_noop("Scaling Factor"), "text-scaling-factor"),
        ],
    },
    Page {
        name: "panel",
        title: gettext_noop("Panel"),
        icon: "go-top-symbolic",
        keywords: "top bar clock date tray",
        rows: &[
            row(gettext_noop("Clock"), "clock"),
            row(gettext_noop("Time Format"), "clock-format"),
            row(gettext_noop("Show the Date"), "clock-show-date"),
            row(gettext_noop("Show Seconds"), "clock-show-seconds"),
            row(
                gettext_noop("Week Numbers in the Calendar"),
                "show-weekdate",
            ),
            row(gettext_noop("Applets"), "applets"),
        ],
    },
    Page {
        name: "control-center",
        title: gettext_noop("Control Center"),
        icon: "view-grid-symbolic",
        keywords: "tiles toggles sliders buttons",
        rows: &[
            row(gettext_noop("Look"), "look"),
            row(gettext_noop("Tiles of Your Own"), "tiles"),
        ],
    },
    Page {
        name: "dock",
        title: gettext_noop("Dock"),
        icon: "user-bookmarks-symbolic",
        keywords: "icons auto-hide magnification show apps grid downloads trash folders",
        rows: &[
            row(gettext_noop("Icon Size"), "icon-size"),
            row(gettext_noop("Auto-Hide"), "visibility"),
            row(gettext_noop("Magnification"), "magnification"),
            row(gettext_noop("Position in Landscape"), "edge-landscape"),
            row(gettext_noop("Position in Portrait"), "edge-portrait"),
            row(gettext_noop("Along the Whole Edge"), "whole-edge"),
            row(gettext_noop("Live Previews"), "live-previews"),
            row(gettext_noop("Folders"), "folders"),
        ],
    },
    Page {
        name: "mobile",
        title: gettext_noop("Mobile"),
        icon: "phone-symbolic",
        keywords: "phone bar home dock",
        rows: &[
            row(gettext_noop("Battery Percentage"), "battery-percentage"),
            row(gettext_noop("Side Room"), "side-room"),
            row(gettext_noop("Home Grid"), "home-grid"),
            row(gettext_noop("Icon Size"), "home-icon-size"),
            row(gettext_noop("Search Field"), "home-search"),
        ],
    },
    Page {
        name: "notifications",
        title: gettext_noop("Notifications"),
        icon: "preferences-system-notifications-symbolic",
        keywords: "do not disturb banners alerts sounds apps lock screen",
        rows: &[row(
            gettext_noop("On the Lock Screen"),
            "show-in-lock-screen",
        )],
    },
    Page {
        name: "behaviour",
        title: gettext_noop("Behaviour"),
        icon: "preferences-system-symbolic",
        keywords: "windows tiling snap layouts overview hot corner screenshots frame rate",
        rows: &[
            row(gettext_noop("Overview"), "overview"),
            row(gettext_noop("Screenshots"), "screenshots"),
            row(gettext_noop("Screen Recordings"), "recordings"),
            row(gettext_noop("Performance"), "performance"),
        ],
    },
    Page {
        name: "multitasking",
        title: gettext_noop("Multitasking"),
        icon: "preferences-desktop-multitasking-symbolic",
        keywords: "workspaces switcher alt tab",
        rows: &[
            row(gettext_noop("Dynamic Workspaces"), "dynamic"),
            row(gettext_noop("Number of Workspaces"), "num-workspaces"),
        ],
    },
    Page {
        name: "window-rules",
        title: gettext_noop("Window Rules"),
        icon: "focus-windows-symbolic",
        keywords: "apps windows workspace size position opacity always on top",
        rows: &[],
    },
    Page {
        name: "search",
        title: gettext_noop("Search"),
        icon: "system-search-symbolic",
        keywords: "find sums calculator windows settings pages",
        rows: &[
            row(gettext_noop("Sums"), "launcher-calculator"),
            row(gettext_noop("Open Windows"), "launcher-windows"),
        ],
    },
    Page {
        name: "default-apps",
        title: gettext_noop("Default Apps"),
        icon: "application-x-addon-symbolic",
        keywords: "browser web mail calendar music video photos files editor terminal open with",
        rows: &[],
    },
    Page {
        name: "autostart",
        title: gettext_noop("Autostart"),
        icon: "system-run-symbolic",
        keywords: "startup login start apps programs",
        rows: &[
            row(gettext_noop("Added by You"), "added"),
            row(gettext_noop("From Installed Apps"), "system"),
        ],
    },
    Page {
        name: "streaming",
        title: gettext_noop("Streaming"),
        icon: "network-transmit-symbolic",
        keywords: "remote pc connect pair stream",
        rows: &[
            row(gettext_noop("Connect to This PC"), "allowing"),
            row(gettext_noop("Ask Here Each Time"), "confirm-connections"),
            row(gettext_noop("Connect to Another PC"), "from-a-pc"),
        ],
    },
    Page {
        name: "date-time",
        title: gettext_noop("Date & Time"),
        icon: "preferences-system-time-symbolic",
        keywords: "clock time zone timezone network ntp calendar day",
        rows: &[row(gettext_noop("World Clocks"), "clocks")],
    },
    Page {
        name: "screen-time",
        title: gettext_noop("Screen Time"),
        icon: "screen-time-symbolic",
        keywords: "usage apps hours week",
        rows: &[row(gettext_noop("Last Seven Days"), "week")],
    },
    Page {
        name: "privacy",
        title: gettext_noop("Privacy & Security"),
        icon: "preferences-system-privacy-symbolic",
        keywords: "screen lock password keyring secrets ssh keys sharing remote control forget",
        rows: &[
            row(gettext_noop("Screen Lock"), "lock"),
            row(gettext_noop("Automatic Screen Lock"), "lock-enabled"),
            row(gettext_noop("Lock Delay"), "lock-delay"),
            row(
                gettext_noop("Lock When Switching Away"),
                "lock-on-switch-away",
            ),
            row(gettext_noop("Clipboard History"), "clipboard-history"),
            row(gettext_noop("Remembered Sharing"), "remembered"),
            row(gettext_noop("Keyrings"), "keyrings"),
            row(gettext_noop("Saved Passwords"), "saved"),
            row(gettext_noop("SSH Keys"), "keys"),
        ],
    },
    Page {
        name: "online-accounts",
        title: gettext_noop("Online Accounts"),
        icon: "network-server-symbolic",
        keywords: "mail email imap smtp contacts calendars carddav caldav sync server",
        rows: &[row(gettext_noop("Accounts"), "accounts")],
    },
    Page {
        name: "users",
        title: gettext_noop("Users"),
        icon: "system-users-symbolic",
        keywords: "accounts login password pin",
        rows: &[
            row(gettext_noop("Your Account"), "account"),
            row(gettext_noop("PIN"), "pin"),
            row(gettext_noop("Other Accounts"), "others"),
        ],
    },
    Page {
        name: "about",
        title: gettext_noop("About"),
        icon: "help-about-symbolic",
        keywords: "system version device computer hostname kernel model hardware processor cpu memory ram graphics gpu storage disk",
        rows: &[
            row(gettext_noop("Device Name"), "name"),
            row(gettext_noop("Software"), "software"),
            row(gettext_noop("Hardware"), "hardware"),
        ],
    },
];

#[cfg(test)]
mod tests {
    use super::{PAGES, page};

    fn pages(text: &str) -> Vec<&'static str> {
        PAGES
            .iter()
            .filter(|page| page.matches(text))
            .map(|page| page.name)
            .collect()
    }

    #[test]
    fn a_page_is_found_by_the_start_of_a_word_not_by_letters_inside_one() {
        assert_eq!(pages("wifi"), ["wifi"]);
        assert!(pages("night light").contains(&"displays"));
        // "color" and "clock" hold it, and neither starts with it.
        assert!(!pages("lo").contains(&"appearance"));
        assert!(!pages("lo").contains(&"panel"));
    }

    #[test]
    fn a_row_is_found_by_its_title_on_its_page() {
        let displays = page("displays").expect("the Displays page");
        let found: Vec<&str> = displays.rows_found("night").map(|row| row.key).collect();
        assert_eq!(found, ["night-light"]);
        assert!(pages("volume step").contains(&"sound"));
    }

    #[test]
    fn every_page_has_a_name_of_its_own() {
        for (at, page) in PAGES.iter().enumerate() {
            assert!(
                PAGES[..at].iter().all(|before| before.name != page.name),
                "{} twice",
                page.name
            );
        }
    }
}
