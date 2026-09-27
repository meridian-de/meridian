//! What an app's notifications may do, as its own notification settings
//! say, org.gnome.desktop.notifications.application under the app's name
//! in `application-children`; and the sounds of a notification and of an
//! app's bell, from the sound theme, played by PipeWire's pw-play.

use std::path::PathBuf;

use adw::prelude::*;

const APP_SCHEMA: &str = "org.gnome.desktop.notifications.application";
const APP_PATH: &str = "/org/gnome/desktop/notifications/application";
const CHILDREN: &str = "application-children";
const SOUND: &str = "org.gnome.desktop.sound";
const WINDOWS: &str = "org.gnome.desktop.wm.preferences";
const BELL_SOUNDS: [&str; 2] = ["bell-window-system", "bell"];
const MESSAGE_SOUND: &str = "message-new-instant";
const FALLBACK_THEME: &str = "freedesktop";
const PLAYER: &str = "pw-play";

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
/// it asks for none or event sounds are off.
pub fn play(hints: &glib::VariantDict) {
    let flag = |name: &str| hints.lookup::<bool>(name).ok().flatten().unwrap_or(false);
    let text = |name: &str| hints.lookup::<String>(name).ok().flatten();
    let sound = crate::motion::settings_if_installed(SOUND);
    if flag("suppress-sound")
        || sound
            .as_ref()
            .is_some_and(|sound| !sound.boolean("event-sounds"))
    {
        return;
    }
    let file = text("sound-file")
        .map(|file| {
            gio::File::for_commandline_arg(&file)
                .path()
                .unwrap_or_else(|| PathBuf::from(file))
        })
        .or_else(|| {
            let theme = sound
                .as_ref()
                .map(|sound| sound.string("theme-name").to_string())
                .unwrap_or_default();
            themed(
                &theme,
                &text("sound-name").unwrap_or_else(|| MESSAGE_SOUND.to_owned()),
            )
        });
    if let Some(file) = file {
        play_file(&file);
    }
}

/// Plays the bell an app rang, unless the bell or event sounds are off.
pub fn ring_bell() {
    let sound = crate::motion::settings_if_installed(SOUND);
    let off = |settings: Option<&gio::Settings>, key: &str| {
        settings.is_some_and(|settings| !settings.boolean(key))
    };
    if off(sound.as_ref(), "event-sounds")
        || off(
            crate::motion::settings_if_installed(WINDOWS).as_ref(),
            "audible-bell",
        )
    {
        return;
    }
    let theme = sound
        .as_ref()
        .map(|sound| sound.string("theme-name").to_string())
        .unwrap_or_default();
    if let Some(file) = BELL_SOUNDS.iter().find_map(|name| themed(&theme, name)) {
        play_file(&file);
    }
}

fn play_file(file: &std::path::Path) {
    if let Err(error) = gio::Subprocess::newv(
        &[PLAYER.as_ref(), file.as_os_str()],
        gio::SubprocessFlags::STDOUT_SILENCE | gio::SubprocessFlags::STDERR_SILENCE,
    ) {
        glib::g_debug!(crate::LOG_DOMAIN, "no sound played: {error}");
    }
}

fn themed(theme: &str, name: &str) -> Option<PathBuf> {
    let folders: Vec<PathBuf> = std::iter::once(glib::user_data_dir())
        .chain(glib::system_data_dirs())
        .map(|folder| folder.join("sounds"))
        .collect();
    [theme, FALLBACK_THEME]
        .into_iter()
        .filter(|theme| !theme.is_empty())
        .flat_map(|theme| {
            folders.iter().flat_map(move |folder| {
                ["oga", "ogg", "wav"].into_iter().map(move |extension| {
                    folder
                        .join(theme)
                        .join("stereo")
                        .join(format!("{name}.{extension}"))
                })
            })
        })
        .find(|file| file.is_file())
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
