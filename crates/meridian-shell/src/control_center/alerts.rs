//! What an app's notifications may do, as its own notification settings
//! say, org.gnome.desktop.notifications.application under the app's name
//! in `application-children`; and the sounds of a notification and of an
//! app's bell.

use std::path::PathBuf;

use gio::prelude::*;

use crate::sounds;

const APP_SCHEMA: &str = "org.gnome.desktop.notifications.application";
const APP_PATH: &str = "/org/gnome/desktop/notifications/application";
const CHILDREN: &str = "application-children";
const WINDOWS: &str = "org.gnome.desktop.wm.preferences";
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
    let apps = gio::AppInfo::all();
    let named = |info: &&gio::AppInfo| {
        info.id().is_some_and(|id| {
            let id = id.trim_end_matches(".desktop");
            id.eq_ignore_ascii_case(app)
                || id
                    .rsplit('.')
                    .next()
                    .is_some_and(|last| last.eq_ignore_ascii_case(app))
        })
    };
    let shown = |info: &&gio::AppInfo| info.should_show() && info.name().eq_ignore_ascii_case(app);
    apps.iter()
        .find(named)
        .or_else(|| apps.iter().find(shown))
        .and_then(AppInfoExt::id)
        .map(|id| id.trim_end_matches(".desktop").to_owned())
}

fn app_settings(name: &str) -> Option<gio::Settings> {
    let schema = gio::SettingsSchemaSource::default()?.lookup(APP_SCHEMA, true)?;
    (!name.is_empty()).then(|| {
        gio::Settings::new_full(
            &schema,
            None::<&gio::SettingsBackend>,
            Some(&format!("{APP_PATH}/{name}/")),
        )
    })
}

/// Whether the app whose settings go by `name` lets the lock screen show
/// its notifications.
pub fn on_lock_screen(name: &str) -> bool {
    app_settings(name).is_none_or(|settings| settings.boolean("show-in-lock-screen"))
}

/// What the app sending a notification allows it, the app listed among
/// those that sent some the first time, so that its settings can be found.
pub fn allowed(notifications: Option<&gio::Settings>, entry: &str, app: &str) -> Allowed {
    let name = settings_name(entry, app);
    let (Some(notifications), Some(settings)) = (notifications, app_settings(&name)) else {
        return Allowed::default();
    };
    let mut children: Vec<String> = notifications
        .strv(CHILDREN)
        .iter()
        .map(ToString::to_string)
        .collect();
    if !children.contains(&name) {
        let id = if entry.is_empty() {
            app.to_owned()
        } else {
            format!("{}.desktop", entry.trim_end_matches(".desktop"))
        };
        let _ = settings.set_string("application-id", &id);
        // For Settings to show it after it is removed too.
        if let Some(app) = gio_unix::DesktopAppInfo::new(&id) {
            meridian_apps::keep(&id, &app);
        }
        children.push(name);
        let _ = notifications.set_strv(CHILDREN, children);
    }
    Allowed {
        shown: settings.boolean("enable"),
        banners: settings.boolean("show-banners"),
        sound: settings.boolean("enable-sound-alerts"),
    }
}

/// Plays the sound a notification asks for, or the one for a message, unless
/// it asks for none; whether it asked for one.
pub fn play(hints: &glib::VariantDict) -> bool {
    let text = |name: &str| hints.lookup::<String>(name).ok().flatten();
    if hints
        .lookup::<bool>("suppress-sound")
        .ok()
        .flatten()
        .unwrap_or(false)
    {
        return false;
    }
    match text("sound-file") {
        Some(file) => sounds::play_file(
            &gio::File::for_commandline_arg(&file)
                .path()
                .unwrap_or_else(|| PathBuf::from(file)),
        ),
        None => sounds::play(&text("sound-name").unwrap_or_else(|| MESSAGE_SOUND.to_owned())),
    }
    true
}

/// Plays the bell an app rang, unless the bell is off.
pub fn ring_bell() {
    if crate::motion::settings_if_installed(WINDOWS)
        .is_none_or(|settings| settings.boolean("audible-bell"))
    {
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
}
