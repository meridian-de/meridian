//! The pages of Settings as searches find them: each page's name, which
//! Settings opens it by, its title and icon, more words it is found by,
//! and the rows on it, each by its title and the key of its view on the
//! page. Search finds pages by them; Settings' own search finds the rows
//! too and opens a page at the row found.

use meridian_i18n::{tr, tr_noop};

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
        tr!(self.title).to_lowercase().contains(text)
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
        let title = tr!(self.title).to_lowercase();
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
        title: tr_noop!("displays"),
        icon: "video-display-symbolic",
        keywords: "monitors screens resolution scale refresh rate brightness arrangement night light warm",
        rows: &[
            row(tr_noop!("arrangement"), "arrangement"),
            row(tr_noop!("brightness"), "brightness"),
            row(
                tr_noop!("displays-plugged-in-by-cable"),
                "external-brightness",
            ),
            row(tr_noop!("same-brightness-everywhere"), "same-brightness"),
            row(tr_noop!("night-light"), "night-light"),
        ],
    },
    Page {
        name: "wifi",
        title: tr_noop!("wi-fi"),
        icon: "network-wireless-symbolic",
        keywords: "wifi wi-fi wireless internet connection password hidden network",
        rows: &[row(tr_noop!("known-networks"), "known")],
    },
    Page {
        name: "mobile-network",
        title: tr_noop!("mobile-network"),
        icon: "network-cellular-signal-excellent-symbolic",
        keywords: "cellular mobile data sim pin roaming operator carrier access point apn",
        rows: &[],
    },
    Page {
        name: "network",
        title: tr_noop!("network"),
        icon: "network-wired-symbolic",
        keywords: "ethernet wired internet connection vpn wireguard openvpn tailscale mobile modem tethering",
        rows: &[
            row(tr_noop!("airplane-mode"), "airplane-mode"),
            row(tr_noop!("vpn"), "vpn"),
        ],
    },
    Page {
        name: "bluetooth",
        title: tr_noop!("bluetooth"),
        icon: "bluetooth-symbolic",
        keywords: "bluetooth devices pair headphones speaker keyboard mouse",
        rows: &[row(tr_noop!("nearby-devices"), "nearby")],
    },
    Page {
        name: "sound",
        title: tr_noop!("sound"),
        icon: "audio-speakers-symbolic",
        keywords: "volume audio speakers headphones microphone output input apps alerts bell louder balance profile level test recording",
        rows: &[
            row(tr_noop!("louder-than-100"), "louder"),
            row(tr_noop!("alerts"), "alerts"),
            row(tr_noop!("alert-sounds"), "event-sounds"),
            row(tr_noop!("sound-theme"), "theme-name"),
            row(tr_noop!("app-bells"), "audible-bell"),
            row(tr_noop!("vibration"), "vibration"),
            row(tr_noop!("strength"), "vibration-strength"),
            row(tr_noop!("long-press"), "vibrate-long-press"),
            row(tr_noop!("gestures"), "vibrate-edges"),
            row(tr_noop!("switches-and-sliders"), "vibrate-controls"),
            row(tr_noop!("volume-keys"), "keys"),
            row(tr_noop!("volume-step"), "volume-step"),
            row(tr_noop!("volume-slider"), "volume-slider-side"),
        ],
    },
    Page {
        name: "power",
        title: tr_noop!("power"),
        icon: "power-profile-balanced-symbolic",
        keywords: "energy mode performance balanced saver battery percentage screen blank idle",
        rows: &[
            row(tr_noop!("power-mode"), "mode"),
            row(tr_noop!("battery"), "battery"),
            row(
                tr_noop!("show-battery-percentage"),
                "show-battery-percentage",
            ),
            row(tr_noop!("low-battery"), "low"),
            row(tr_noop!("power-saver-when-low"), "low-battery-power-saver"),
            row(tr_noop!("blank-screen-delay"), "idle-delay"),
            row(tr_noop!("automatic-suspend"), "suspend"),
            row(tr_noop!("power-button"), "power-button"),
            row(tr_noop!("double-tap-to-wake"), "double-tap-to-wake"),
        ],
    },
    Page {
        name: "keyboard",
        title: tr_noop!("keyboard"),
        icon: "input-keyboard-symbolic",
        keywords: "layouts input sources language repeat compose",
        rows: &[
            row(tr_noop!("input-sources"), "sources"),
            row(tr_noop!("typing"), "typing"),
            row(tr_noop!("on-screen-keyboard"), "on-screen"),
            row(tr_noop!("number-row"), "number-row"),
            row(tr_noop!("glide-typing"), "glide"),
            row(tr_noop!("word-suggestions"), "completions"),
            row(tr_noop!("autocorrect"), "autocorrect"),
            row(tr_noop!("your-words"), "words"),
        ],
    },
    Page {
        name: "shortcuts",
        title: tr_noop!("keyboard-shortcuts"),
        icon: "preferences-desktop-keyboard-shortcuts-symbolic",
        keywords: "keys bindings hotkeys",
        rows: &[row(tr_noop!("custom-shortcuts"), "custom")],
    },
    Page {
        name: "mouse",
        title: tr_noop!("mouse-touchpad"),
        icon: "input-mouse-symbolic",
        keywords: "pointer speed scrolling tap click",
        rows: &[
            row(tr_noop!("hide-while-typing"), "pointer-hides-while-typing"),
            row(tr_noop!("hide-when-still"), "pointer-hides-when-still"),
            row(tr_noop!("primary-button"), "left-handed"),
            row(tr_noop!("pointer-speed"), "speed"),
            row(tr_noop!("natural-scrolling"), "natural-scroll"),
            row(tr_noop!("touchpad"), "touchpad"),
            row(tr_noop!("disable-while-typing"), "disable-while-typing"),
            row(tr_noop!("tap-to-click"), "tap-to-click"),
            row(tr_noop!("secondary-click"), "click-method"),
        ],
    },
    Page {
        name: "appearance",
        title: tr_noop!("appearance"),
        icon: "preferences-desktop-appearance-symbolic",
        keywords: "dark light style accent colour color wallpaper background glass titlebar buttons animations corners rounded radius shadows flat",
        rows: &[
            row(tr_noop!("style"), "style"),
            row(tr_noop!("tint-surfaces"), "surface-tint"),
            row(tr_noop!("surface-shadows"), "surface-shadows"),
            row(tr_noop!("corner-size"), "corner-size"),
            row(tr_noop!("simple-corners"), "simple-corners"),
            row(tr_noop!("background"), "background"),
            row(tr_noop!("picture-position"), "picture-options"),
            row(tr_noop!("glass"), "glass"),
            row(tr_noop!("tint-with-accent"), "glass-tint"),
            row(tr_noop!("always-dark"), "shell-dark"),
            row(tr_noop!("animations"), "motion"),
            row(tr_noop!("minimize-effect"), "minimize-effect"),
        ],
    },
    Page {
        name: "themes",
        title: tr_noop!("themes"),
        icon: "applications-graphics-symbolic",
        keywords: "icons cursor pointer size gtk",
        rows: &[
            row(tr_noop!("cursor"), "cursor"),
            row(tr_noop!("cursor-size"), "cursor-size"),
        ],
    },
    Page {
        name: "fonts",
        title: tr_noop!("fonts"),
        icon: "preferences-desktop-font-symbolic",
        keywords: "text typeface monospace titlebar hinting antialiasing scaling size",
        rows: &[
            row(tr_noop!("hinting"), "font-hinting"),
            row(tr_noop!("antialiasing"), "font-antialiasing"),
            row(tr_noop!("scaling-factor"), "text-scaling-factor"),
        ],
    },
    Page {
        name: "panel",
        title: tr_noop!("panel"),
        icon: "go-top-symbolic",
        keywords: "top bar clock date tray",
        rows: &[
            row(tr_noop!("clock"), "clock"),
            row(tr_noop!("time-format"), "clock-format"),
            row(tr_noop!("show-the-date"), "clock-show-date"),
            row(tr_noop!("show-seconds"), "clock-show-seconds"),
            row(tr_noop!("week-numbers-in-the-calendar"), "show-weekdate"),
            row(tr_noop!("applets"), "applets"),
        ],
    },
    Page {
        name: "control-center",
        title: tr_noop!("control-center"),
        icon: "view-grid-symbolic",
        keywords: "tiles toggles sliders buttons",
        rows: &[
            row(tr_noop!("look"), "look"),
            row(tr_noop!("tiles-of-your-own"), "tiles"),
        ],
    },
    Page {
        name: "dock",
        title: tr_noop!("dock"),
        icon: "user-bookmarks-symbolic",
        keywords: "icons auto-hide magnification show apps grid downloads trash folders",
        rows: &[
            row(tr_noop!("icon-size"), "icon-size"),
            row(tr_noop!("auto-hide"), "visibility"),
            row(tr_noop!("magnification"), "magnification"),
            row(tr_noop!("position-in-landscape"), "edge-landscape"),
            row(tr_noop!("position-in-portrait"), "edge-portrait"),
            row(tr_noop!("along-the-whole-edge"), "whole-edge"),
            row(tr_noop!("live-previews"), "live-previews"),
            row(tr_noop!("folders"), "folders"),
        ],
    },
    Page {
        name: "mobile",
        title: tr_noop!("mobile"),
        icon: "phone-symbolic",
        keywords: "phone bar home dock",
        rows: &[
            row(tr_noop!("battery-percentage"), "battery-percentage"),
            row(tr_noop!("side-room"), "side-room"),
            row(tr_noop!("home-grid"), "home-grid"),
            row(tr_noop!("icon-size"), "home-icon-size"),
            row(tr_noop!("search-field"), "home-search"),
        ],
    },
    Page {
        name: "notifications",
        title: tr_noop!("notifications"),
        icon: "preferences-system-notifications-symbolic",
        keywords: "do not disturb banners alerts sounds apps lock screen",
        rows: &[row(tr_noop!("on-the-lock-screen"), "show-in-lock-screen")],
    },
    Page {
        name: "behaviour",
        title: tr_noop!("behaviour"),
        icon: "preferences-system-symbolic",
        keywords: "windows tiling snap layouts overview hot corner screenshots frame rate",
        rows: &[
            row(tr_noop!("overview"), "overview"),
            row(tr_noop!("screenshots"), "screenshots"),
            row(tr_noop!("screen-recordings"), "recordings"),
            row(tr_noop!("performance"), "performance"),
        ],
    },
    Page {
        name: "multitasking",
        title: tr_noop!("multitasking"),
        icon: "preferences-desktop-multitasking-symbolic",
        keywords: "workspaces switcher alt tab",
        rows: &[
            row(tr_noop!("dynamic-workspaces"), "dynamic"),
            row(tr_noop!("number-of-workspaces"), "count"),
        ],
    },
    Page {
        name: "window-rules",
        title: tr_noop!("window-rules"),
        icon: "focus-windows-symbolic",
        keywords: "apps windows workspace size position opacity always on top",
        rows: &[],
    },
    Page {
        name: "search",
        title: tr_noop!("search"),
        icon: "system-search-symbolic",
        keywords: "find sums calculator windows settings pages",
        rows: &[
            row(tr_noop!("sums"), "sums"),
            row(tr_noop!("open-windows"), "open-windows"),
        ],
    },
    Page {
        name: "default-apps",
        title: tr_noop!("default-apps"),
        icon: "application-x-addon-symbolic",
        keywords: "browser web mail calendar music video photos files editor terminal open with",
        rows: &[],
    },
    Page {
        name: "autostart",
        title: tr_noop!("autostart"),
        icon: "system-run-symbolic",
        keywords: "startup login start apps programs",
        rows: &[
            row(tr_noop!("added-by-you"), "added"),
            row(tr_noop!("from-installed-apps"), "system"),
        ],
    },
    Page {
        name: "streaming",
        title: tr_noop!("streaming"),
        icon: "network-transmit-symbolic",
        keywords: "remote pc connect pair stream",
        rows: &[
            row(tr_noop!("connect-to-this-pc"), "allowing"),
            row(tr_noop!("ask-here-each-time"), "confirm-connections"),
            row(tr_noop!("connect-to-another-pc"), "from-a-pc"),
        ],
    },
    Page {
        name: "date-time",
        title: tr_noop!("date-time"),
        icon: "preferences-system-time-symbolic",
        keywords: "clock time zone timezone network ntp calendar day",
        rows: &[row(tr_noop!("world-clocks"), "clocks")],
    },
    Page {
        name: "screen-time",
        title: tr_noop!("screen-time"),
        icon: "screen-time-symbolic",
        keywords: "usage apps hours week",
        rows: &[row(tr_noop!("last-seven-days"), "week")],
    },
    Page {
        name: "privacy",
        title: tr_noop!("privacy-security"),
        icon: "preferences-system-privacy-symbolic",
        keywords: "screen lock password keyring secrets ssh keys sharing remote control forget",
        rows: &[
            row(tr_noop!("screen-lock"), "lock"),
            row(tr_noop!("automatic-screen-lock"), "lock-enabled"),
            row(tr_noop!("lock-delay"), "lock-delay"),
            row(tr_noop!("lock-when-switching-away"), "lock-on-switch-away"),
            row(tr_noop!("clipboard-history"), "clipboard-history"),
            row(tr_noop!("remembered-sharing"), "remembered"),
            row(tr_noop!("keyrings"), "keyrings"),
            row(tr_noop!("saved-passwords"), "saved"),
            row(tr_noop!("ssh-keys"), "keys"),
        ],
    },
    Page {
        name: "online-accounts",
        title: tr_noop!("online-accounts"),
        icon: "network-server-symbolic",
        keywords: "mail email imap smtp contacts calendars carddav caldav sync server",
        rows: &[row(tr_noop!("accounts"), "accounts")],
    },
    Page {
        name: "users",
        title: tr_noop!("users"),
        icon: "system-users-symbolic",
        keywords: "accounts login password pin",
        rows: &[
            row(tr_noop!("your-account"), "account"),
            row(tr_noop!("pin"), "pin"),
            row(tr_noop!("other-accounts"), "others"),
        ],
    },
    Page {
        name: "about",
        title: tr_noop!("about"),
        icon: "help-about-symbolic",
        keywords: "system version device computer hostname kernel model hardware processor cpu memory ram graphics gpu storage disk",
        rows: &[
            row(tr_noop!("device-name"), "name"),
            row(tr_noop!("software"), "software"),
            row(tr_noop!("hardware"), "hardware"),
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
