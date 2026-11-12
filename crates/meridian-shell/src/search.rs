//! What Search and the app grid find, and in which order: apps by their
//! names and keywords, the pages of Settings, what the session can be asked
//! to do, and how often and how lately each app was started.

use std::{cmp::Reverse, collections::HashMap};

use gio::prelude::*;
use meridian_i18n::{gettext, gettext_noop};

use crate::motion;

/// How many of the apps started last are kept.
const RECENT_COUNT: usize = 12;
/// How many apps have their starts counted.
const USAGE_KEPT: usize = 200;
pub(crate) struct SettingsPage {
    pub name: &'static str,
    pub title: &'static str,
    pub icon: &'static str,
    keywords: &'static str,
}

pub(crate) const SETTINGS_PAGES: &[SettingsPage] = &[
    SettingsPage {
        name: "displays",
        title: gettext_noop("Displays"),
        icon: "video-display-symbolic",
        keywords: "monitors screens resolution scale refresh rate brightness arrangement night light warm",
    },
    SettingsPage {
        name: "wifi",
        title: gettext_noop("Wi-Fi"),
        icon: "network-wireless-symbolic",
        keywords: "wifi wi-fi wireless internet connection password hidden network",
    },
    SettingsPage {
        name: "network",
        title: gettext_noop("Network"),
        icon: "network-wired-symbolic",
        keywords: "ethernet wired internet connection vpn wireguard openvpn tailscale mobile modem tethering",
    },
    SettingsPage {
        name: "bluetooth",
        title: gettext_noop("Bluetooth"),
        icon: "bluetooth-active-symbolic",
        keywords: "bluetooth devices pair headphones speaker keyboard mouse",
    },
    SettingsPage {
        name: "sound",
        title: gettext_noop("Sound"),
        icon: "audio-speakers-symbolic",
        keywords: "volume audio speakers headphones microphone output input apps alerts bell louder balance profile level test recording",
    },
    SettingsPage {
        name: "power",
        title: gettext_noop("Power"),
        icon: "power-profile-balanced-symbolic",
        keywords: "energy mode performance balanced saver battery percentage screen blank idle",
    },
    SettingsPage {
        name: "keyboard",
        title: gettext_noop("Keyboard"),
        icon: "input-keyboard-symbolic",
        keywords: "layouts input sources language repeat compose",
    },
    SettingsPage {
        name: "shortcuts",
        title: gettext_noop("Keyboard Shortcuts"),
        icon: "preferences-desktop-keyboard-shortcuts-symbolic",
        keywords: "keys bindings hotkeys",
    },
    SettingsPage {
        name: "mouse",
        title: gettext_noop("Mouse & Touchpad"),
        icon: "input-mouse-symbolic",
        keywords: "pointer speed scrolling tap click",
    },
    SettingsPage {
        name: "appearance",
        title: gettext_noop("Appearance"),
        icon: "preferences-desktop-appearance-symbolic",
        keywords: "dark light style accent colour color wallpaper background glass titlebar buttons animations",
    },
    SettingsPage {
        name: "themes",
        title: gettext_noop("Themes"),
        icon: "applications-graphics-symbolic",
        keywords: "icons cursor pointer size gtk",
    },
    SettingsPage {
        name: "fonts",
        title: gettext_noop("Fonts"),
        icon: "preferences-desktop-font-symbolic",
        keywords: "text typeface monospace titlebar hinting antialiasing scaling size",
    },
    SettingsPage {
        name: "panel",
        title: gettext_noop("Panel"),
        icon: "go-top-symbolic",
        keywords: "top bar clock date tray",
    },
    SettingsPage {
        name: "dock",
        title: gettext_noop("Dock"),
        icon: "user-bookmarks-symbolic",
        keywords: "icons auto-hide magnification show apps grid downloads trash folders",
    },
    SettingsPage {
        name: "notifications",
        title: gettext_noop("Notifications"),
        icon: "preferences-system-notifications-symbolic",
        keywords: "do not disturb banners alerts sounds apps lock screen",
    },
    SettingsPage {
        name: "behaviour",
        title: gettext_noop("Behaviour"),
        icon: "preferences-system-symbolic",
        keywords: "windows tiling snap layouts overview hot corner screenshots frame rate",
    },
    SettingsPage {
        name: "multitasking",
        title: gettext_noop("Multitasking"),
        icon: "preferences-desktop-multitasking-symbolic",
        keywords: "workspaces switcher alt tab",
    },
    SettingsPage {
        name: "window-rules",
        title: gettext_noop("Window Rules"),
        icon: "focus-windows-symbolic",
        keywords: "apps windows workspace size position opacity always on top",
    },
    SettingsPage {
        name: "search",
        title: gettext_noop("Search"),
        icon: "system-search-symbolic",
        keywords: "find sums calculator windows settings pages",
    },
    SettingsPage {
        name: "default-apps",
        title: gettext_noop("Default Apps"),
        icon: "application-x-addon-symbolic",
        keywords: "browser web mail calendar music video photos files editor terminal open with",
    },
    SettingsPage {
        name: "autostart",
        title: gettext_noop("Autostart"),
        icon: "system-run-symbolic",
        keywords: "startup login start apps programs",
    },
    SettingsPage {
        name: "date-time",
        title: gettext_noop("Date & Time"),
        icon: "preferences-system-time-symbolic",
        keywords: "clock time zone timezone network ntp calendar day",
    },
    SettingsPage {
        name: "screen-time",
        title: gettext_noop("Screen Time"),
        icon: "screen-time-symbolic",
        keywords: "usage apps hours week",
    },
    SettingsPage {
        name: "privacy",
        title: gettext_noop("Privacy & Security"),
        icon: "preferences-system-privacy-symbolic",
        keywords: "screen lock password keyring secrets ssh keys sharing remote control forget",
    },
];

pub(crate) struct SessionAction {
    pub name: &'static str,
    pub title: &'static str,
    pub icon: &'static str,
    keywords: &'static [&'static str],
}

pub(crate) const SESSION_ACTIONS: &[SessionAction] = &[
    SessionAction {
        name: "lock",
        title: gettext_noop("Lock Screen"),
        icon: "system-lock-screen-symbolic",
        keywords: &[],
    },
    SessionAction {
        name: "suspend",
        title: gettext_noop("Suspend"),
        icon: "weather-clear-night-symbolic",
        keywords: &["sleep", "standby"],
    },
    SessionAction {
        name: "restart",
        title: gettext_noop("Restart"),
        icon: "system-reboot-symbolic",
        keywords: &["reboot"],
    },
    SessionAction {
        name: "power-off",
        title: gettext_noop("Power Off"),
        icon: "system-shutdown-symbolic",
        keywords: &["shut down", "shutdown", "turn off"],
    },
    SessionAction {
        name: "log-out",
        title: gettext_noop("Log Out"),
        icon: "system-log-out-symbolic",
        keywords: &["logout", "sign out", "exit"],
    },
];

impl SessionAction {
    pub(crate) fn matches(&self, text: &str) -> bool {
        let title = gettext(self.title);
        std::iter::once(title.as_str())
            .chain(self.keywords.iter().copied())
            .flat_map(|name| std::iter::once(name).chain(name.split(' ')))
            .any(|part| part.to_lowercase().starts_with(text))
    }
}

pub(crate) struct Searchable {
    pub(crate) name: String,
    haystack: String,
    categories: String,
}

impl Searchable {
    pub(crate) fn of(app: &gio_unix::DesktopAppInfo) -> Option<(String, Self)> {
        let id = gio::prelude::AppInfoExt::id(app)?.to_string();
        let mut haystack = String::new();
        for part in [
            app.generic_name().map(|text| text.to_string()),
            gio::prelude::AppInfoExt::description(app).map(|text| text.to_string()),
            Some(
                gio::prelude::AppInfoExt::executable(app)
                    .display()
                    .to_string(),
            ),
            Some(id.clone()),
        ]
        .into_iter()
        .flatten()
        .chain(app.keywords().iter().map(ToString::to_string))
        {
            haystack.push_str(&part.to_lowercase());
            haystack.push('\n');
        }
        Some((
            id,
            Self {
                name: gio::prelude::AppInfoExt::name(app).to_lowercase(),
                haystack,
                categories: format!(";{};", app.categories().unwrap_or_default()),
            },
        ))
    }

    pub(crate) fn in_category(&self, category: &str) -> bool {
        self.categories.contains(&format!(";{category};"))
    }

    pub(crate) fn rank(&self, text: &str) -> Option<u8> {
        if self.name.starts_with(text) {
            Some(0)
        } else if self
            .name
            .split(|character: char| !character.is_alphanumeric())
            .any(|word| word.starts_with(text))
        {
            Some(1)
        } else if self.name.contains(text) {
            Some(2)
        } else if self.haystack.contains(text) {
            Some(3)
        } else {
            None
        }
    }
}

impl SettingsPage {
    pub(crate) fn matches(&self, text: &str) -> bool {
        gettext(self.title).to_lowercase().contains(text)
            || if text.contains(' ') {
                self.keywords.contains(text)
            } else {
                self.keywords.split(' ').any(|word| word.starts_with(text))
            }
    }
}

pub(crate) fn finds(settings: Option<&gio::Settings>, key: &str) -> bool {
    settings.is_none_or(|settings| !motion::has_key(settings, key) || settings.boolean(key))
}

pub(crate) fn recent(settings: &gio::Settings) -> Vec<String> {
    settings
        .strv("launcher-recent")
        .iter()
        .map(ToString::to_string)
        .collect()
}

fn counted(settings: &gio::Settings) -> HashMap<String, u32> {
    if !motion::has_key(settings, "launcher-usage") {
        return HashMap::new();
    }
    settings
        .value("launcher-usage")
        .get::<HashMap<String, u32>>()
        .unwrap_or_default()
}

pub(crate) fn remember_started(settings: &gio::Settings, app: &gio_unix::DesktopAppInfo) {
    let Some(id) = gio::prelude::AppInfoExt::id(app) else {
        return;
    };
    let mut last = recent(settings);
    last.retain(|kept| *kept != id);
    last.insert(0, id.to_string());
    last.truncate(RECENT_COUNT);
    let last: Vec<&str> = last.iter().map(String::as_str).collect();
    let _ = settings.set_strv("launcher-recent", last);
    if motion::has_key(settings, "launcher-usage") {
        let mut starts = counted(settings);
        *starts.entry(id.to_string()).or_default() += 1;
        if starts.len() > USAGE_KEPT {
            let mut counts: Vec<u32> = starts.values().copied().collect();
            counts.sort_unstable();
            let lowest_kept = counts[counts.len() - USAGE_KEPT];
            starts.retain(|kept, count| *count >= lowest_kept || *kept == id);
        }
        let _ = settings.set_value("launcher-usage", &starts.to_variant());
    }
}

#[derive(Default)]
pub(crate) struct Usage {
    starts: HashMap<String, u32>,
    recent: Vec<String>,
}

impl Usage {
    pub(crate) fn read(settings: Option<&gio::Settings>) -> Self {
        settings.map_or_else(Self::default, |settings| Self {
            starts: counted(settings),
            recent: recent(settings),
        })
    }

    #[cfg(test)]
    pub(crate) fn of(starts: &[(&str, u32)], recent: &[&str]) -> Self {
        Self {
            starts: starts
                .iter()
                .map(|&(id, count)| (id.to_owned(), count))
                .collect(),
            recent: recent.iter().map(|&id| id.to_owned()).collect(),
        }
    }

    fn started(&self, id: &str) -> bool {
        self.starts.contains_key(id) || self.recent.iter().any(|kept| kept == id)
    }

    fn order(&self, id: &str) -> (Reverse<u32>, usize) {
        (
            Reverse(self.starts.get(id).copied().unwrap_or_default()),
            self.recent
                .iter()
                .position(|kept| kept == id)
                .unwrap_or(self.recent.len()),
        )
    }
}

pub(crate) fn find_apps<'a>(
    apps: impl IntoIterator<Item = (&'a str, &'a Searchable)>,
    text: &str,
    usage: &Usage,
) -> Vec<&'a str> {
    let mut found: Vec<_> = apps
        .into_iter()
        .filter_map(|(id, app)| Some((app.rank(text)?, usage.order(id), &app.name, id)))
        .collect();
    found.sort();
    found.into_iter().map(|(_, _, _, id)| id).collect()
}

pub(crate) fn suggested<'a>(
    ids: impl IntoIterator<Item = &'a str>,
    usage: &Usage,
    most: usize,
) -> Vec<&'a str> {
    let mut started: Vec<&str> = ids.into_iter().filter(|id| usage.started(id)).collect();
    started.sort_by_key(|id| usage.order(id));
    started.truncate(most);
    started
}

#[cfg(test)]
mod tests {
    use super::{SESSION_ACTIONS, SETTINGS_PAGES, Searchable, Usage, find_apps, suggested};

    fn app(name: &str, keywords: &str) -> Searchable {
        Searchable {
            name: name.to_lowercase(),
            haystack: keywords.to_lowercase(),
            categories: String::new(),
        }
    }

    fn found<'a>(apps: &'a [(&'a str, Searchable)], text: &str, usage: &Usage) -> Vec<&'a str> {
        find_apps(apps.iter().map(|(id, app)| (*id, app)), text, usage)
    }

    #[test]
    fn a_name_starting_so_comes_before_a_word_of_it_before_the_rest() {
        let apps = [
            ("keywords", app("Zed", "terminal emulator")),
            ("holds", app("Gnometerminus", "")),
            ("word", app("Black Terminal", "")),
            ("starts", app("Terminal", "")),
        ];
        assert_eq!(
            found(&apps, "term", &Usage::default()),
            ["starts", "word", "holds", "keywords"]
        );
        assert!(found(&apps, "nothing", &Usage::default()).is_empty());
    }

    #[test]
    fn apps_found_alike_go_by_starts_then_by_how_lately_then_by_name() {
        let apps = [
            ("plain", app("Files", "")),
            ("often", app("Firefox", "")),
            ("lately", app("Fish", "")),
            ("also", app("Filezilla", "")),
        ];
        let usage = Usage::of(
            &[("often", 9), ("lately", 1), ("also", 1)],
            &["lately", "also"],
        );
        assert_eq!(
            found(&apps, "fi", &usage),
            ["often", "lately", "also", "plain"]
        );
        assert_eq!(
            found(&apps, "fi", &Usage::default()),
            ["plain", "also", "often", "lately"],
            "by name with nothing started"
        );
    }

    #[test]
    fn the_apps_suggested_are_the_ones_started_most_then_last() {
        let ids = ["never", "once", "often", "lately"];
        let usage = Usage::of(
            &[("often", 9), ("once", 1), ("lately", 1)],
            &["lately", "once"],
        );
        assert_eq!(suggested(ids, &usage, 2), ["often", "lately"]);
        assert_eq!(suggested(ids, &usage, 9), ["often", "lately", "once"]);
        assert!(suggested(ids, &Usage::default(), 4).is_empty());
    }

    #[test]
    fn a_better_match_beats_more_starts() {
        let apps = [
            ("often", app("Code Editor", "")),
            ("starts", app("Editor", "")),
        ];
        let usage = Usage::of(&[("often", 50)], &["often"]);
        assert_eq!(found(&apps, "edit", &usage), ["starts", "often"]);
    }

    fn pages(text: &str) -> Vec<&'static str> {
        SETTINGS_PAGES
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

    fn actions(text: &str) -> Vec<&'static str> {
        SESSION_ACTIONS
            .iter()
            .filter(|action| action.matches(text))
            .map(|action| action.name)
            .collect()
    }

    #[test]
    fn what_the_session_can_do_is_found_by_its_names() {
        assert_eq!(actions("lo"), ["lock", "log-out"]);
        assert_eq!(actions("sleep"), ["suspend"]);
        assert_eq!(actions("shut d"), ["power-off"]);
        assert_eq!(actions("off"), ["power-off"]);
        assert!(actions("ower").is_empty());
    }
}
