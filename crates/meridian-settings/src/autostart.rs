//! What starts at login, as the session reads the autostart directories:
//! the user's own entries, which can be added from the installed apps and
//! removed, and the system's, turned off for the user alone by a copy of
//! the entry in the user's directory that is hidden.

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

use gio::prelude::*;
use meridian_i18n::gettext;
use meridian_toolkit::{
    Align, Axis, Insets, Keysym, Paint, Sender, View, Widget, WidgetAccess, WidgetInput,
    WidgetLayout, WidgetLook, boxed_list, column, dialog, gio_icon, icon, label, list_row, overlay,
    preferences_group, preferences_groups, row, scroll, search_entry, switch,
};

use crate::{
    rows::row_button,
    window::{Message as Shown, Page, Ui},
};

const GROUP: &str = "Desktop Entry";
const ADD_WIDTH: f32 = 420.0;
const ADD_HEIGHT: f32 = 480.0;
const APP: f32 = 44.0;

struct Entry {
    name: OsString,
    info: gio_unix::DesktopAppInfo,
    system: bool,
}

#[derive(Clone)]
pub enum Message {
    Hide(OsString, Option<PathBuf>, bool),
    Remove(OsString),
    Adding,
    Search(String),
    Add(gio::AppInfo),
    Close,
}

struct Autostart {
    entries: Vec<Entry>,
    adding: Option<(Vec<gio::AppInfo>, String)>,
}

pub fn page(_: &Sender<Shown>) -> Box<dyn Page> {
    Box::new(Autostart {
        entries: entries(),
        adding: None,
    })
}

fn user_directory() -> PathBuf {
    glib::user_config_dir().join("autostart")
}

fn system_directories() -> Vec<PathBuf> {
    glib::system_config_dirs()
        .into_iter()
        .map(|directory| directory.join("autostart"))
        .collect()
}

fn desktops() -> Vec<String> {
    std::env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .split(':')
        .filter(|desktop| !desktop.is_empty())
        .map(str::to_owned)
        .collect()
}

fn shown_in(info: &gio_unix::DesktopAppInfo, desktops: &[String]) -> bool {
    let list = |key: &str| -> Vec<String> {
        info.string(key)
            .map(|value| {
                value
                    .split(';')
                    .filter(|name| !name.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    };
    let (only, not) = (list("OnlyShowIn"), list("NotShowIn"));
    for desktop in desktops {
        if only.contains(desktop) {
            return true;
        }
        if not.contains(desktop) {
            return false;
        }
    }
    only.is_empty()
}

fn listed(directory: &Path) -> Vec<OsString> {
    std::fs::read_dir(directory)
        .map(|listing| {
            listing
                .filter_map(|entry| entry.ok().map(|entry| entry.file_name()))
                .filter(|name| {
                    Path::new(name)
                        .extension()
                        .is_some_and(|ext| ext == "desktop")
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Every entry the session would start here, or starts no more because
/// the user hid it; not those that show on no menu, the system's helpers.
fn entries() -> Vec<Entry> {
    let user = user_directory();
    let systems = system_directories();
    let mut names: Vec<OsString> = std::iter::once(&user)
        .chain(&systems)
        .flat_map(|directory| listed(directory))
        .collect();
    names.sort();
    names.dedup();
    let desktops = desktops();
    let mut entries: Vec<Entry> = names
        .into_iter()
        .filter_map(|name| {
            let system = systems
                .iter()
                .any(|directory| directory.join(&name).exists());
            let path = std::iter::once(&user)
                .chain(&systems)
                .map(|directory| directory.join(&name))
                .find(|path| path.exists())?;
            let info = gio_unix::DesktopAppInfo::from_filename(path)?;
            (!info.is_nodisplay() && shown_in(&info, &desktops)).then_some(Entry {
                name,
                info,
                system,
            })
        })
        .collect();
    entries.sort_by_cached_key(|entry| entry.info.display_name().to_lowercase());
    entries
}

impl Page for Autostart {
    fn update(&mut self, _: &Ui, message: &Shown) {
        let message = match message {
            Shown::Autostart(message) => message,
            Shown::Escape => &Message::Close,
            _ => return,
        };
        match message {
            Message::Hide(name, source, hidden) => set_hidden(name, source.as_deref(), *hidden),
            Message::Remove(name) => {
                let path = user_directory().join(name);
                if let Err(error) = std::fs::remove_file(&path) {
                    tracing::warn!("cannot remove {}: {error}", path.display());
                }
            }
            Message::Adding => {
                let mut apps: Vec<gio::AppInfo> = gio::AppInfo::all()
                    .into_iter()
                    .filter(gio::prelude::AppInfoExt::should_show)
                    .collect();
                apps.sort_by_cached_key(|app| app.display_name().to_lowercase());
                self.adding = Some((apps, String::new()));
            }
            Message::Search(text) => {
                if let Some((_, search)) = &mut self.adding {
                    search.clone_from(text);
                }
            }
            Message::Add(app) => {
                start_at_login(app);
                self.adding = None;
            }
            Message::Close => self.adding = None,
        }
        self.entries = entries();
    }

    fn view(&self, _: &Ui) -> View<Shown> {
        let (added, system): (Vec<&Entry>, Vec<&Entry>) =
            self.entries.iter().partition(|entry| !entry.system);
        let add = overlay![
            row![
                icon("list-add-symbolic", 16.0).align(Align::Center, Align::Center),
                label(gettext("Add")).align(Align::Center, Align::Center),
            ]
            .spacing(6.0)
            .margin(Insets {
                left: 10.0,
                right: 10.0,
                ..Insets::default()
            })
        ]
        .min_size(0.0, 34.0)
        .radius(8.0)
        .hover_background(Paint::Foreground(0.07))
        .pressed_background(Paint::Foreground(0.16))
        .tooltip(gettext("Add an App"))
        .on_press(Shown::Autostart(Message::Adding))
        .align(Align::Center, Align::Center)
        .key("add");
        let description = if added.is_empty() {
            gettext("Nothing of yours starts at login")
        } else {
            gettext("Apps started each time you log in")
        };
        let rows = |entries: Vec<&Entry>| {
            (!entries.is_empty())
                .then(|| boxed_list(false, None, entries.into_iter().map(entry_row)))
        };
        let mut groups = vec![
            preferences_group(gettext("Added by You"), description, Some(add), rows(added))
                .key("added"),
        ];
        if !system.is_empty() {
            groups.push(
                preferences_group(
                    gettext("From Installed Apps"),
                    gettext(
                        "What apps and the system start at login, turned off here for you alone",
                    ),
                    None,
                    rows(system),
                )
                .key("system"),
            );
        }
        preferences_groups(groups)
    }

    fn dialog(&self, _: &Ui) -> Option<View<Shown>> {
        let (apps, search) = self.adding.as_ref()?;
        let searched = search.trim().to_lowercase();
        let found: Vec<&gio::AppInfo> = apps
            .iter()
            .filter(|app| {
                searched.is_empty() || app.display_name().to_lowercase().contains(&searched)
            })
            .collect();
        let first = found.first().map(|&app| app.clone());
        let list = column(found.into_iter().map(|app| {
            let icon = app.icon().map_or_else(
                || icon("application-x-executable", 32.0).into(),
                |named| gio_icon(&named, 32.0),
            );
            overlay![
                row![
                    icon.align(Align::Center, Align::Center),
                    label(app.display_name().to_string())
                        .ellipsize()
                        .align(Align::Start, Align::Center)
                        .expand_width(),
                ]
                .spacing(12.0)
                .margin(Insets {
                    left: 12.0,
                    right: 12.0,
                    ..Insets::default()
                })
            ]
            .min_size(0.0, APP)
            .radius(8.0)
            .hover_background(Paint::Foreground(0.05))
            .pressed_background(Paint::Foreground(0.1))
            .on_press(Shown::Autostart(Message::Add(app.clone())))
            .key(
                app.id()
                    .map_or_else(|| app.display_name().to_string(), |id| id.to_string()),
            )
        }))
        .arrow_navigation();
        let content = column![
            search_entry(search, gettext("Search apps"), |text| {
                Shown::Autostart(Message::Search(text))
            })
            .key("search"),
            scroll(Axis::Down, list).expand().key("list"),
        ]
        .spacing(6.0)
        .margin(Insets::all(6.0))
        .min_size(0.0, ADD_HEIGHT)
        .on_key(move |keystroke| {
            let entered =
                keystroke.pressed && matches!(keystroke.keysym, Keysym::Return | Keysym::KP_Enter);
            entered
                .then(|| first.clone())
                .flatten()
                .map(|app| Shown::Autostart(Message::Add(app)))
        });
        Some(dialog(
            gettext("Add an App"),
            ADD_WIDTH,
            Shown::Autostart(Message::Close),
            content,
        ))
    }
}

fn entry_row(entry: &Entry) -> View<Shown> {
    let info = &entry.info;
    let icon = info.icon().map_or_else(
        || icon("application-x-executable", 32.0).into(),
        |named| gio_icon(&named, 32.0),
    );
    let mut suffixes = Vec::new();
    if !entry.system {
        suffixes.push(row_button(
            "user-trash-symbolic",
            &gettext("Remove"),
            Shown::Autostart(Message::Remove(entry.name.clone())),
        ));
    }
    let shown = !info.is_hidden();
    let hide = Shown::Autostart(Message::Hide(entry.name.clone(), info.filename(), shown));
    suffixes.push(switch(shown).align(Align::Center, Align::Center));
    list_row(info.display_name().to_string())
        .subtitle(
            info.description()
                .map(|comment| comment.to_string())
                .unwrap_or_default(),
        )
        .prefix(icon)
        .suffixes(suffixes)
        .on_press(hide)
        .key(entry.name.to_string_lossy().into_owned())
        .into()
}

fn set_hidden(name: &OsString, source: Option<&Path>, hidden: bool) {
    let path = user_directory().join(name);
    let keyfile = glib::KeyFile::new();
    let flags = glib::KeyFileFlags::KEEP_COMMENTS | glib::KeyFileFlags::KEEP_TRANSLATIONS;
    let loaded = keyfile
        .load_from_file(&path, flags)
        .or_else(|_| match source {
            Some(source) => keyfile.load_from_file(source, flags),
            None => Err(glib::Error::new(glib::FileError::Noent, "no entry to copy")),
        });
    if let Err(error) = loaded {
        tracing::warn!("cannot read {}: {error}", path.display());
        return;
    }
    keyfile.set_boolean(GROUP, "Hidden", hidden);
    save(&keyfile, &path);
}

fn start_at_login(app: &gio::AppInfo) {
    let (Some(id), Some(source)) = (
        app.id(),
        app.downcast_ref::<gio_unix::DesktopAppInfo>()
            .and_then(gio_unix::DesktopAppInfo::filename),
    ) else {
        return;
    };
    let keyfile = glib::KeyFile::new();
    if let Err(error) = keyfile.load_from_file(
        &source,
        glib::KeyFileFlags::KEEP_COMMENTS | glib::KeyFileFlags::KEEP_TRANSLATIONS,
    ) {
        tracing::warn!("cannot read {}: {error}", source.display());
        return;
    }
    let _ = keyfile.remove_key(GROUP, "Hidden");
    save(&keyfile, &user_directory().join(id.as_str()));
}

fn save(keyfile: &glib::KeyFile, path: &Path) {
    let saved = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .map_err(|error| error.to_string())
        .and_then(|()| {
            keyfile
                .save_to_file(path)
                .map_err(|error| error.to_string())
        });
    if let Err(error) = saved {
        tracing::warn!("cannot write {}: {error}", path.display());
    }
}
