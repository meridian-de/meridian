//! What starts at login, as the session reads the autostart directories:
//! the user's own entries, which can be added from the installed apps and
//! removed, and the system's, turned off for the user alone by a copy of
//! the entry in the user's directory that is hidden.

use meridian_locale::tr;
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    rc::Rc,
};

use meridian_desktop::{DesktopEntry, KeyFile, defaults::config_folders, entry::current_desktops};
use meridian_toolkit::{
    Align, Axis, Insets, Keysym, Paint, Sender, View, Widget, WidgetAccess, WidgetInput,
    WidgetLayout, WidgetLook, card_list, column, desktop_icon, dialog, icon, label, list_row,
    overlay, row, scroll, search_entry, section, sections, switch,
};

use crate::{
    rows::row_button,
    window::{Message as Shown, Page, Ui},
};

const GROUP: &str = "Desktop Entry";
const ADD_WIDTH: f32 = 420.0;
const ADD_HEIGHT: f32 = 480.0;
const APP: f32 = 44.0;

/// An entry the session starts here, as the first directory holding it
/// has it.
#[derive(Clone)]
pub struct Entry {
    name: OsString,
    info: DesktopEntry,
    system: bool,
}

#[derive(Clone)]
pub enum Message {
    Entries(u64, Rc<[Entry]>),
    Apps(Rc<[DesktopEntry]>),
    Hide(OsString, Option<PathBuf>, bool),
    Remove(OsString),
    Adding,
    Search(String),
    Add(DesktopEntry),
    Close,
}

struct Autostart {
    sender: Sender<Shown>,
    generation: u64,
    entries: Vec<Entry>,
    adding: Option<(Vec<DesktopEntry>, String)>,
}

pub fn page(sender: &Sender<Shown>) -> Box<dyn Page> {
    let generation = 1;
    let reply = sender.clone();
    meridian_loop::spawn(async move {
        if let Ok(listed) = meridian_loop::off_thread(entries).await {
            reply.send(Shown::Autostart(Message::Entries(
                generation,
                listed.into(),
            )));
        }
    });
    Box::new(Autostart {
        sender: sender.clone(),
        generation,
        entries: Vec::new(),
        adding: None,
    })
}

fn user_directory() -> PathBuf {
    config_folders()
        .into_iter()
        .next()
        .unwrap_or_default()
        .join("autostart")
}

fn system_directories() -> Vec<PathBuf> {
    config_folders()
        .into_iter()
        .skip(1)
        .map(|directory| directory.join("autostart"))
        .collect()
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
    let desktops = current_desktops();
    let mut entries: Vec<Entry> =
        names
            .into_iter()
            .filter_map(|name| {
                let system = systems
                    .iter()
                    .any(|directory| directory.join(&name).exists());
                let path = std::iter::once(&user)
                    .chain(&systems)
                    .map(|directory| directory.join(&name))
                    .find(|path| path.exists())?;
                let info = DesktopEntry::load(name.to_string_lossy(), &path)?;
                (info.startable() && !info.no_display() && info.shown_in(&desktops))
                    .then_some(Entry { name, info, system })
            })
            .collect();
    entries.sort_by_cached_key(|entry| entry.info.name().to_lowercase());
    entries
}

impl Autostart {
    fn update_entries(&mut self, write: impl FnOnce() + Send + 'static) {
        self.generation += 1;
        let generation = self.generation;
        let reply = self.sender.clone();
        meridian_loop::spawn(async move {
            if let Ok(listed) = meridian_loop::off_thread(move || {
                write();
                entries()
            })
            .await
            {
                reply.send(Shown::Autostart(Message::Entries(
                    generation,
                    listed.into(),
                )));
            }
        });
    }
}

impl Page for Autostart {
    fn update(&mut self, _: &Ui, message: &Shown) {
        let message = match message {
            Shown::Autostart(message) => message,
            Shown::Escape => &Message::Close,
            _ => return,
        };
        match message {
            Message::Entries(generation, listed) => {
                if *generation == self.generation {
                    self.entries = listed.to_vec();
                }
            }
            Message::Apps(apps) => {
                if let Some((listed, _)) = &mut self.adding {
                    *listed = apps.to_vec();
                }
            }
            Message::Hide(name, source, hidden) => {
                let (name, source, hidden) = (name.clone(), source.clone(), *hidden);
                self.update_entries(move || set_hidden(&name, source.as_deref(), hidden));
            }
            Message::Remove(name) => {
                let name = name.clone();
                self.update_entries(move || {
                    let path = user_directory().join(&name);
                    if let Err(error) = std::fs::remove_file(&path) {
                        tracing::warn!("cannot remove {}: {error}", path.display());
                    }
                });
            }
            Message::Adding => {
                self.adding = Some((Vec::new(), String::new()));
                let reply = self.sender.clone();
                meridian_loop::spawn(async move {
                    if let Ok(apps) = meridian_loop::off_thread(|| {
                        let mut apps: Vec<DesktopEntry> = meridian_desktop::apps::all()
                            .into_iter()
                            .filter(DesktopEntry::shows)
                            .collect();
                        apps.sort_by_cached_key(|app| app.name().to_lowercase());
                        apps
                    })
                    .await
                    {
                        reply.send(Shown::Autostart(Message::Apps(apps.into())));
                    }
                });
            }
            Message::Search(text) => {
                if let Some((_, search)) = &mut self.adding {
                    search.clone_from(text);
                }
            }
            Message::Add(app) => {
                let app = app.clone();
                self.adding = None;
                self.update_entries(move || start_at_login(&app));
            }
            Message::Close => self.adding = None,
        }
    }

    fn view(&self, _: &Ui) -> View<Shown> {
        let (added, system): (Vec<&Entry>, Vec<&Entry>) =
            self.entries.iter().partition(|entry| !entry.system);
        let add = overlay![
            row![
                icon("list-add-symbolic", 16.0).align(Align::Center, Align::Center),
                label(tr!("add")).align(Align::Center, Align::Center),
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
        .tooltip(tr!("add-an-app"))
        .on_press(Shown::Autostart(Message::Adding))
        .align(Align::Center, Align::Center)
        .key("add");
        let description = if added.is_empty() {
            tr!("nothing-of-yours-starts-at-login")
        } else {
            tr!("apps-started-each-time-you-log")
        };
        let rows = |entries: Vec<&Entry>| {
            (!entries.is_empty()).then(|| card_list(entries.into_iter().map(entry_row)))
        };
        let mut groups = vec![
            section(tr!("added-by-you"))
                .description(description)
                .suffix(add)
                .contents(rows(added))
                .key("added"),
        ];
        if !system.is_empty() {
            groups.push(
                section(tr!("from-installed-apps"))
                    .description(tr!("what-apps-and-the-system-start"))
                    .contents(rows(system))
                    .key("system"),
            );
        }
        sections(groups).into()
    }

    fn dialog(&self, _: &Ui) -> Option<View<Shown>> {
        let (apps, search) = self.adding.as_ref()?;
        let searched = search.trim().to_lowercase();
        let found: Vec<&DesktopEntry> = apps
            .iter()
            .filter(|app| searched.is_empty() || app.name().to_lowercase().contains(&searched))
            .collect();
        let first = found.first().map(|&app| app.clone());
        let list = column(found.into_iter().map(|app| {
            overlay![
                row![
                    app_icon(app).align(Align::Center, Align::Center),
                    label(app.name())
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
            .key(app.id().to_owned())
        }))
        .arrow_navigation();
        let content = column![
            search_entry(search, tr!("search-apps"), |text| {
                Shown::Autostart(Message::Search(text))
            })
            .autofocus()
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
        Some(
            dialog(tr!("add-an-app"), Shown::Autostart(Message::Close), content)
                .width(ADD_WIDTH)
                .into(),
        )
    }
}

fn entry_row(entry: &Entry) -> View<Shown> {
    let info = &entry.info;
    let mut suffixes = Vec::new();
    if !entry.system {
        suffixes.push(row_button(
            "user-trash-symbolic",
            &tr!("remove"),
            Shown::Autostart(Message::Remove(entry.name.clone())),
        ));
    }
    let shown = !info.hidden();
    let hide = Shown::Autostart(Message::Hide(
        entry.name.clone(),
        Some(info.path().to_owned()),
        shown,
    ));
    suffixes.push(switch(shown).align(Align::Center, Align::Center));
    list_row(info.name())
        .subtitle(info.comment().unwrap_or_default())
        .prefix(app_icon(info))
        .suffixes(suffixes)
        .on_press(hide)
        .key(entry.name.to_string_lossy().into_owned())
        .into()
}

fn app_icon(app: &DesktopEntry) -> View<Shown> {
    app.icon().map_or_else(
        || icon("application-x-executable", 32.0).into(),
        |named| desktop_icon(&named, 32.0),
    )
}

fn set_hidden(name: &OsString, source: Option<&Path>, hidden: bool) {
    let path = user_directory().join(name);
    let loaded = KeyFile::load(&path).or_else(|error| match source {
        Some(source) => KeyFile::load(source),
        None => Err(error),
    });
    let mut keyfile = match loaded {
        Ok(keyfile) => keyfile,
        Err(error) => {
            tracing::warn!("cannot read {}: {error}", path.display());
            return;
        }
    };
    keyfile.set_boolean(GROUP, "Hidden", hidden);
    save(&keyfile, &path);
}

fn start_at_login(app: &DesktopEntry) {
    let mut keyfile = match KeyFile::load(app.path()) {
        Ok(keyfile) => keyfile,
        Err(error) => {
            tracing::warn!("cannot read {}: {error}", app.path().display());
            return;
        }
    };
    keyfile.remove(GROUP, "Hidden");
    save(&keyfile, &user_directory().join(app.id()));
}

pub(crate) fn is_enabled(name: &str) -> bool {
    let user = user_directory();
    let systems = system_directories();
    let Some(path) = std::iter::once(&user)
        .chain(&systems)
        .map(|directory| directory.join(name))
        .find(|path| path.exists())
    else {
        return false;
    };
    DesktopEntry::load(name, &path).is_some_and(|info| info.startable() && !info.hidden())
}

pub(crate) fn set_entry_enabled(name: &str, enabled: bool, fallback: &str) {
    let user = user_directory();
    let systems = system_directories();
    let user_path = user.join(name);
    let source = std::iter::once(&user)
        .chain(&systems)
        .map(|directory| directory.join(name))
        .find(|path| path.exists());
    let os_name = OsString::from(name);
    if let Some(source) = source {
        set_hidden(&os_name, Some(&source), !enabled);
        return;
    }
    if !enabled {
        return;
    }
    let mut keyfile = meridian_desktop::apps::application_folders()
        .into_iter()
        .map(|folder| folder.join(name))
        .find(|path| path.exists())
        .and_then(|path| KeyFile::load(&path).ok())
        .unwrap_or_else(|| KeyFile::parse(fallback));
    keyfile.remove(GROUP, "Hidden");
    keyfile.remove(GROUP, "NoDisplay");
    save(&keyfile, &user_path);
}

fn save(keyfile: &KeyFile, path: &Path) {
    let saved = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| keyfile.save(path));
    if let Err(error) = saved {
        tracing::warn!("cannot write {}: {error}", path.display());
    }
}
