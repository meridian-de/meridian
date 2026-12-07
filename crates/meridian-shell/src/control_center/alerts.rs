//! What an app's notifications may do, as the notification settings say
//! by the name the app's settings go by, each app that sent one listed;
//! and the sounds of a notification and of an app's bell.

use std::path::PathBuf;

use meridian_config::groups::{Notifications, NotifyingApp, NotifyingApps, Sound};
use meridian_desktop::DesktopEntry;
use meridian_loop::bus::{Properties, get};

use crate::{config, sounds};

const BELL_SOUND: &str = "bell-window-system";
const MESSAGE_SOUND: &str = "message-new-instant";

/// What an app's notifications may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Allowed {
    pub shown: bool,
    pub banners: bool,
    pub sound: bool,
}

impl Default for Allowed {
    fn default() -> Self {
        Self {
            shown: true,
            banners: true,
            sound: true,
        }
    }
}

/// The name an app's notification settings go by: its desktop entry
/// without ".desktop", or else the name it gives, lowercase, with anything
/// but letters, digits and dashes made dashes.
pub fn settings_name(entry: &str, app: &str) -> String {
    let id = if entry.is_empty() { app } else { entry };
    id.trim_end_matches(".desktop")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect()
}

/// The desktop entry, without ".desktop", of the installed app a
/// notification naming no entry comes from by the name it gives, `app`:
/// an entry whose id, or the last dotted part of it, is that name, as a
/// window's app id is matched, or else one shown under that name. Without
/// it the app's notifications would have settings of their own apart from
/// those of its notifications that name the entry.
pub fn entry_named(app: &str) -> Option<String> {
    if app.is_empty() {
        return None;
    }
    let apps = crate::apps::installed();
    let named = |info: &&DesktopEntry| {
        let id = info.app_id();
        id.eq_ignore_ascii_case(app)
            || id
                .rsplit('.')
                .next()
                .is_some_and(|last| last.eq_ignore_ascii_case(app))
    };
    let shown = |info: &&DesktopEntry| info.shows() && info.name().eq_ignore_ascii_case(app);
    apps.iter()
        .find(named)
        .or_else(|| apps.iter().find(shown))
        .map(|info| info.app_id().to_owned())
}

/// Whether the app whose settings go by `name` lets the lock screen show
/// its notifications.
pub fn on_lock_screen(name: &str) -> bool {
    !config::get::<Notifications>()
        .apps_hidden_when_locked
        .iter()
        .any(|hidden| hidden == name)
}

/// What the app sending a notification allows it, the app listed among
/// those that sent some the first time, so that its settings can be found.
pub fn allowed(entry: &str, app: &str) -> Allowed {
    let name = settings_name(entry, app);
    if name.is_empty() {
        return Allowed::default();
    }
    let listed = (config::get::<NotifyingApps>().apps.iter()).any(|listed| listed.name == name);
    if !listed {
        let id = if entry.is_empty() {
            app.to_owned()
        } else {
            format!("{}.desktop", entry.trim_end_matches(".desktop"))
        };
        // For Settings to show it after it is removed too.
        if let Some(app) = crate::apps::find(&id) {
            meridian_apps::keep(&id, &app);
        }
        let name = name.clone();
        config::change(|notifying: &mut NotifyingApps| {
            notifying.apps.push(NotifyingApp { name, id });
        });
    }
    let settings = config::get::<Notifications>();
    let without = |apps: &[String]| apps.contains(&name);
    Allowed {
        shown: !without(&settings.apps_off),
        banners: !without(&settings.apps_without_banners),
        sound: !without(&settings.apps_without_sound),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SoundChoice {
    File(PathBuf),
    Name(String),
}

fn choose(hints: &Properties, allow_file: bool) -> Option<SoundChoice> {
    if get::<bool>(hints, "suppress-sound").unwrap_or(false) {
        return None;
    }
    if let Some(file) = get::<String>(hints, "sound-file") {
        if allow_file {
            let path = meridian_desktop::Target::of_argument(&file)
                .local_path()
                .unwrap_or_else(|| PathBuf::from(file));
            return Some(SoundChoice::File(path));
        }
        tracing::debug!("dropped notification sound-file from sandboxed sender: {file}");
    }
    let name = match get::<String>(hints, "sound-name") {
        Some(name) if sounds::is_valid_name(&name) => name,
        Some(name) => {
            tracing::debug!("dropped invalid notification sound-name: {name}");
            MESSAGE_SOUND.to_owned()
        }
        None => MESSAGE_SOUND.to_owned(),
    };
    Some(SoundChoice::Name(name))
}

/// Plays the sound a notification asks for, or the one for a message, unless
/// it asks for none; whether it asked for one.
pub fn play(hints: &Properties, allow_file: bool) -> bool {
    match choose(hints, allow_file) {
        Some(SoundChoice::File(path)) => sounds::play_file(&path),
        Some(SoundChoice::Name(name)) => sounds::play(&name),
        None => return false,
    }
    true
}

/// Plays the bell an app rang, unless the bell is off.
pub fn ring_bell() {
    if config::get::<Sound>().audible_bell {
        sounds::play(BELL_SOUND);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_app_s_settings_go_by_its_entry_or_its_name() {
        assert_eq!(
            settings_name("org.example.Chat", "Chat"),
            "org-example-chat"
        );
        assert_eq!(
            settings_name("org.example.Chat.desktop", ""),
            "org-example-chat"
        );
        assert_eq!(settings_name("", "Some Tool"), "some-tool");
    }

    fn hint_value<T: Into<zbus::zvariant::Value<'static>>>(value: T) -> zbus::zvariant::OwnedValue {
        zbus::zvariant::OwnedValue::try_from(value.into()).expect("a hint value")
    }

    #[test]
    fn sound_selection_confines_sandboxed_files_and_validates_names() {
        let mut suppressed = Properties::new();
        suppressed.insert("suppress-sound".to_owned(), hint_value(true));
        suppressed.insert("sound-file".to_owned(), hint_value("/tmp/a.wav"));
        assert_eq!(choose(&suppressed, true), None);
        assert_eq!(choose(&suppressed, false), None);

        let mut file_only = Properties::new();
        file_only.insert("sound-file".to_owned(), hint_value("file:///tmp/a.wav"));
        assert_eq!(
            choose(&file_only, true),
            Some(SoundChoice::File(PathBuf::from("/tmp/a.wav")))
        );
        assert_eq!(
            choose(&file_only, false),
            Some(SoundChoice::Name(MESSAGE_SOUND.to_owned()))
        );

        let mut file_and_name = Properties::new();
        file_and_name.insert("sound-file".to_owned(), hint_value("/etc/hostname"));
        file_and_name.insert("sound-name".to_owned(), hint_value("message-new-email"));
        assert_eq!(
            choose(&file_and_name, false),
            Some(SoundChoice::Name("message-new-email".to_owned()))
        );

        for invalid in ["", ".", "..", "../secret", "/etc/hostname", "a\\b", "a\0b"] {
            let mut hints = Properties::new();
            hints.insert("sound-name".to_owned(), hint_value(invalid));
            assert_eq!(
                choose(&hints, true),
                Some(SoundChoice::Name(MESSAGE_SOUND.to_owned())),
                "invalid sound-name {invalid:?} should fall back"
            );
        }
    }
}
