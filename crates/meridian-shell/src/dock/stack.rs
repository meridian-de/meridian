//! A folder on the dock: its icon with what is newest in it over the
//! corner, and a click shows the newest things in a grid to open or drag
//! out. It is read away from the dock, again soon after it changes.

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, SystemTime},
};

use meridian_config::groups;
use meridian_desktop::exec::{path_of_uri, uri_of_path};
use meridian_files::user;
use meridian_i18n::gettext;
use meridian_toolkit::{
    Align, Axis, Font, Insets, Timer, View, Widget, WidgetInput, WidgetLayout, WidgetLook,
    WidgetMaterial, column, grid, label, menu_card, overlay, scroll, style::DIM,
};

use super::{Message, Row, STACK_KEY, items::Item, menus::Choice};
use crate::{
    apps::{self, Face},
    config,
};

pub(super) const SHOWN_FILES: usize = 24;
const REREAD: Duration = Duration::from_millis(300);
/// A folder's grid: its columns at most, how tall before it scrolls, and
/// around its title and around what it says while the folder is empty.
const GRID_COLUMNS: usize = 4;
const GRID_HEIGHT: f32 = 360.0;
const TITLE_MARGIN: Insets = Insets {
    top: 0.0,
    right: 4.0,
    bottom: 8.0,
    left: 4.0,
};
const EMPTY_MARGIN: f32 = 12.0;
const FILE_ICON: f32 = 48.0;
const NAME_WIDTH: f32 = 70.0;
const CELL_PADDING: f32 = 6.0;
const CELL_SPACING: f32 = 4.0;
const CELL_RADIUS: f32 = 10.0;
const OPEN_BUTTON: f32 = 34.0;
const OPEN_ABOVE: f32 = 8.0;

#[derive(Default)]
pub(super) struct Read {
    pub newest: Vec<Entry>,
}

pub(super) struct Entry {
    pub path: PathBuf,
    /// Its icon theme's icons, the most fitting first.
    pub icons: Vec<String>,
    /// Its thumbnail, if one is kept.
    pub thumbnail: Option<PathBuf>,
}

impl Entry {
    fn face(&self) -> Face {
        self.thumbnail
            .clone()
            .map_or_else(|| Face::Themed(self.icons.clone()), Face::Picture)
    }
}

pub(super) struct Folder {
    pub path: PathBuf,
    following: Option<glib::JoinHandle<()>>,
    reread: Option<Timer>,
    reading: Option<glib::JoinHandle<()>>,
    pub read: Rc<Read>,
}

impl Folder {
    pub(super) fn shown(&self) -> (Face, String, Option<Face>) {
        let face = Face::Themed(
            user::icon_of(&self.path)
                .into_iter()
                .chain(["folder"])
                .map(str::to_owned)
                .collect(),
        );
        let name = self
            .path
            .file_name()
            .map(|name| name.display().to_string())
            .unwrap_or_default();
        let badge = self
            .read
            .newest
            .first()
            .map(|entry| Face::Themed(entry.icons.clone()));
        (face, name, badge)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        if let Some(following) = self.following.take() {
            following.abort();
        }
        if let Some(reading) = self.reading.take() {
            reading.abort();
        }
    }
}

/// What is in `folder`, newest first, at most `count` of it, with each
/// one's thumbnail if one is kept: hidden things and backups left out.
/// It reads the folder, so it is run off the main loop.
fn newest_in(folder: &Path, count: usize) -> Vec<(PathBuf, bool, Option<PathBuf>)> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let hidden: Vec<OsString> = std::fs::read_to_string(folder.join(".hidden"))
        .map(|listed| listed.lines().map(OsString::from).collect())
        .unwrap_or_default();
    let mut newest: Vec<(SystemTime, PathBuf, bool)> = entries
        .flatten()
        .filter(|entry| {
            let name = entry.file_name();
            let text = name.to_string_lossy();
            !text.starts_with('.') && !text.ends_with('~') && !hidden.contains(&name)
        })
        .filter_map(|entry| {
            let metadata = std::fs::metadata(entry.path()).ok()?;
            let modified = metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            Some((modified, entry.path(), metadata.is_dir()))
        })
        .collect();
    newest.sort_by_key(|entry| std::cmp::Reverse(entry.0));
    newest.truncate(count);
    newest
        .into_iter()
        .map(|(_, path, folder)| {
            let thumbnail = meridian_files::thumbnail::of(&uri_of_path(&path));
            (path, folder, thumbnail)
        })
        .collect()
}

fn icons_of(path: &Path, folder: bool) -> Vec<String> {
    if folder {
        return user::icon_of(path)
            .into_iter()
            .chain(["folder"])
            .map(str::to_owned)
            .collect();
    }
    let types = apps::types();
    let name = path.file_name().map(|name| name.to_string_lossy());
    let kind = types.guess(name.as_deref(), None);
    vec![
        types.icon(&kind),
        types.generic_icon(&kind),
        "text-x-generic".to_owned(),
    ]
}

impl Row {
    pub(super) fn folder_uris() -> Vec<String> {
        let settings = Self::settings();
        let mut uris: Vec<String> = Vec::new();
        for uri in settings.folders {
            if !uris.contains(&uri) {
                uris.push(uri);
            }
        }
        if settings.show_downloads
            && let Some(downloads) = user::folder(user::Folder::Downloads)
        {
            let uri = uri_of_path(&downloads);
            if !uris.contains(&uri) {
                uris.push(uri);
            }
        }
        uris
    }

    pub(super) fn watch_folder(&mut self, key: &str) {
        let Some(path) = path_of_uri(key.strip_prefix(STACK_KEY).unwrap_or(key)) else {
            return;
        };
        let following = meridian_files::Watch::new()
            .and_then(|mut watch| watch.folder(&path).map(|()| watch))
            .ok()
            .map(|mut watch| {
                let (sender, key) = (self.sender.clone(), key.to_owned());
                glib::spawn_future_local(async move {
                    while watch.next().await.is_ok() {
                        sender.send(Message::FolderChanged(key.clone()));
                    }
                })
            });
        self.folders.insert(
            key.to_owned(),
            Folder {
                path,
                following,
                reread: None,
                reading: None,
                read: Rc::default(),
            },
        );
        self.read_folder_now(key);
    }

    pub(super) fn folder_changed(&mut self, key: &str) {
        let sender = self.sender.clone();
        if let Some(folder) = self.folders.get_mut(key)
            && folder.reread.is_none()
        {
            folder.reread = Some(sender.after(REREAD, Message::Reread(key.to_owned())));
        }
    }

    pub(super) fn read_folder_now(&mut self, key: &str) {
        let Some(folder) = self.folders.get_mut(key) else {
            return;
        };
        folder.reread = None;
        if let Some(reading) = folder.reading.take() {
            reading.abort();
        }
        let (sender, path, key) = (self.sender.clone(), folder.path.clone(), key.to_owned());
        folder.reading = Some(glib::spawn_future_local(async move {
            let Ok(newest) = gio::spawn_blocking(move || newest_in(&path, SHOWN_FILES)).await
            else {
                return;
            };
            let newest = newest
                .into_iter()
                .map(|(path, folder, thumbnail)| Entry {
                    icons: icons_of(&path, folder),
                    path,
                    thumbnail,
                })
                .collect();
            sender.send(Message::FolderRead(key, Rc::new(Read { newest })));
        }));
    }

    pub(super) fn folder_read(&mut self, key: &str, read: Rc<Read>) {
        let Some(folder) = self.folders.get_mut(key) else {
            return;
        };
        folder.reading = None;
        folder.read = read;
        self.refresh();
    }

    pub(super) fn open_grid(&mut self, key: &str) {
        self.hold_for(key.to_owned());
        self.grid_open = true;
    }

    pub(super) fn folder_grid(&self, item: &Item) -> Option<View<Message>> {
        let folder = self.folders.get(&item.key)?;
        let title = label(item.name.clone())
            .font(Font::HEADING)
            .align(Align::Start, Align::Center)
            .margin(TITLE_MARGIN);
        let newest = &folder.read.newest;
        let files: View<Message> = if newest.is_empty() {
            label(gettext("Nothing here"))
                .opacity(DIM)
                .align(Align::Center, Align::Center)
                .margin(Insets {
                    top: EMPTY_MARGIN,
                    bottom: EMPTY_MARGIN,
                    ..Insets::default()
                })
                .into()
        } else {
            let columns = newest.len().min(GRID_COLUMNS);
            let cells = newest.iter().enumerate().map(|(at, entry)| {
                Self::file_cell(&item.key, entry).cell(at % columns, at / columns, 1, 1)
            });
            scroll(Axis::Down, grid(cells).homogeneous())
                .max_content_size(GRID_HEIGHT)
                .into()
        };
        let open = overlay![
            label(gettext("Open Folder"))
                .font(Font::HEADING)
                .align(Align::Center, Align::Center)
        ]
        .min_size(0.0, OPEN_BUTTON)
        .radius(OPEN_BUTTON / 2.0)
        .control(true)
        .on_press(Message::Chose(item.key.clone(), Choice::Open))
        .margin(Insets {
            top: OPEN_ABOVE,
            ..Insets::default()
        });
        Some(menu_card(column![title, files, open]))
    }

    fn file_cell(key: &str, entry: &Entry) -> View<Message> {
        let uri = uri_of_path(&entry.path);
        let face = entry.face();
        let shown = move || face.view(FILE_ICON);
        let name = label(
            entry
                .path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
        )
        .font(Font::SMALL)
        .ellipsize_in_middle()
        .max_text_width(NAME_WIDTH)
        .align(Align::Center, Align::Center)
        .min_size(NAME_WIDTH, 0.0);
        overlay![
            column![shown().align(Align::Center, Align::Center), name]
                .spacing(CELL_SPACING)
                .margin(Insets::all(CELL_PADDING))
        ]
        .radius(CELL_RADIUS)
        .item_control(true)
        .on_press(Message::Chose(
            key.to_owned(),
            Choice::OpenFile(uri.clone()),
        ))
        .draggable_files(vec![uri.clone()], move |_| shown())
        .on_drag(|drag| Message::FileDragged(drag.phase))
        .key(uri)
    }

    pub(super) fn remove_folder(key: &str) {
        let uri = key.strip_prefix(STACK_KEY).unwrap_or(key);
        let downloads = user::folder(user::Folder::Downloads).map(|path| uri_of_path(&path));
        config::change::<groups::Dock>(|dock| {
            if downloads.as_deref() == Some(uri) {
                dock.show_downloads = false;
            }
            dock.folders.retain(|folder| folder != uri);
        });
    }

    pub(super) fn add_folder(folder: &Path) {
        let uri = uri_of_path(folder);
        config::change::<groups::Dock>(|dock| {
            if !dock.folders.contains(&uri) {
                dock.folders.push(uri);
            }
        });
    }
}
