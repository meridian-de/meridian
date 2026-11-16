//! What Search and the app grid find, and in which order: apps by their
//! names and keywords, what the session can be asked to do, and how often
//! and how lately each app was started.

use std::{cmp::Reverse, collections::HashMap, fs, path::PathBuf};

use meridian_i18n::{gettext, gettext_noop};
use serde_json::{Value, json};

/// How many of the apps started last are kept.
const RECENT_COUNT: usize = 12;
/// How many apps have their starts counted.
const USAGE_KEPT: usize = 200;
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

fn launches_path() -> PathBuf {
    glib::user_state_dir()
        .join("meridian")
        .join("launches.json")
}

pub(crate) fn remember_started(app: &gio_unix::DesktopAppInfo) {
    let Some(id) = gio::prelude::AppInfoExt::id(app) else {
        return;
    };
    let mut usage = Usage::read();
    usage.recent.retain(|kept| *kept != id);
    usage.recent.insert(0, id.to_string());
    usage.recent.truncate(RECENT_COUNT);
    let starts = &mut usage.starts;
    *starts.entry(id.to_string()).or_default() += 1;
    if starts.len() > USAGE_KEPT {
        let mut counts: Vec<u32> = starts.values().copied().collect();
        counts.sort_unstable();
        let lowest_kept = counts[counts.len() - USAGE_KEPT];
        starts.retain(|kept, count| *count >= lowest_kept || *kept == id);
    }
    if let Err(error) = usage.write() {
        tracing::warn!("{} was not written: {error}", launches_path().display());
    }
}

#[derive(Default)]
pub(crate) struct Usage {
    starts: HashMap<String, u32>,
    recent: Vec<String>,
}

impl Usage {
    pub(crate) fn read() -> Self {
        let Ok(text) = fs::read_to_string(launches_path()) else {
            return Self::default();
        };
        let Ok(kept) = serde_json::from_str::<Value>(&text) else {
            return Self::default();
        };
        let starts = kept["starts"]
            .as_object()
            .map_or_else(HashMap::new, |starts| {
                starts
                    .iter()
                    .filter_map(|(id, count)| {
                        Some((id.clone(), u32::try_from(count.as_u64()?).ok()?))
                    })
                    .collect()
            });
        let recent = kept["recent"].as_array().map_or_else(Vec::new, |recent| {
            recent
                .iter()
                .filter_map(|id| Some(id.as_str()?.to_owned()))
                .collect()
        });
        Self { starts, recent }
    }

    /// Replaces what is kept at once, so a reader never sees half of it.
    fn write(&self) -> std::io::Result<()> {
        let path = launches_path();
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder)?;
        }
        let written = path.with_extension("json.new");
        let text = json!({ "starts": self.starts, "recent": self.recent }).to_string();
        fs::write(&written, text)?;
        fs::rename(written, path)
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
    use super::{SESSION_ACTIONS, Searchable, Usage, find_apps, suggested};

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
