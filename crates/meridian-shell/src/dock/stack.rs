//! A folder on the dock: its icon with what is newest in it over the
//! corner, and a click shows the newest things in a grid to open or drag
//! out. It is read away from the dock, again soon after it changes.

use std::{rc::Rc, time::Duration};

use gio::prelude::*;
use meridian_i18n::gettext;
use meridian_toolkit::{
    Align, Axis, HEADING_FONT, Insets, SMALL_FONT, Timer, View, Widget, WidgetInput, WidgetLayout,
    WidgetLook, WidgetMaterial, column, grid, label, menu_card, overlay, scroll, style::DIM,
};

use super::{Message, Row, STACK_KEY, items::Item, menus::Choice};
use crate::apps::{self, Face};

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
const ATTRIBUTES: &str = "standard::name,standard::display-name,standard::icon,\
    standard::is-hidden,standard::is-backup,time::modified,thumbnail::path";

#[derive(Default)]
pub(super) struct Read {
    pub icon: Option<gio::Icon>,
    pub name: Option<String>,
    pub newest: Vec<gio::FileInfo>,
}

pub(super) struct Folder {
    pub file: gio::File,
    monitor: Option<gio::FileMonitor>,
    reread: Option<Timer>,
    reading: Option<glib::JoinHandle<()>>,
    pub read: Rc<Read>,
}

impl Folder {
    pub(super) fn shown(&self) -> (Face, String, Option<Face>) {
        let read = &self.read;
        let face = read
            .icon
            .clone()
            .map_or_else(|| Face::Named("folder".to_owned()), Face::Icon);
        let name = read.name.clone().unwrap_or_else(|| {
            self.file
                .basename()
                .map(|name| name.display().to_string())
                .unwrap_or_default()
        });
        let badge = read
            .newest
            .first()
            .and_then(gio::FileInfo::icon)
            .map(Face::Icon);
        (face, name, badge)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        if let Some(monitor) = self.monitor.take() {
            monitor.cancel();
        }
        if let Some(reading) = self.reading.take() {
            reading.abort();
        }
    }
}

async fn read(folder: gio::File, count: usize) -> Read {
    let priority = glib::Priority::DEFAULT;
    let own = folder
        .query_info_future(
            "standard::icon,standard::display-name",
            gio::FileQueryInfoFlags::NONE,
            priority,
        )
        .await
        .ok();
    let mut newest = Vec::new();
    if let Ok(children) = folder
        .enumerate_children_future(ATTRIBUTES, gio::FileQueryInfoFlags::NONE, priority)
        .await
    {
        while let Ok(infos) = children.next_files_future(64, priority).await
            && !infos.is_empty()
        {
            newest.extend(
                infos
                    .into_iter()
                    .filter(|info| !info.is_hidden() && !info.is_backup()),
            );
        }
    }
    newest.sort_by_key(|info| {
        std::cmp::Reverse(info.attribute_uint64(gio::FILE_ATTRIBUTE_TIME_MODIFIED))
    });
    newest.truncate(count);
    Read {
        icon: own.as_ref().and_then(gio::FileInfo::icon),
        name: own.map(|info| info.display_name().to_string()),
        newest,
    }
}

impl Row {
    pub(super) fn folder_uris(&self) -> Vec<String> {
        let Some(settings) = &self.settings else {
            return Vec::new();
        };
        let mut uris: Vec<String> = Vec::new();
        for uri in settings.strv("folders") {
            if !uris.iter().any(|kept| kept == uri.as_str()) {
                uris.push(uri.to_string());
            }
        }
        if settings.boolean("show-downloads")
            && let Some(downloads) = glib::user_special_dir(glib::UserDirectory::Downloads)
            && let Ok(uri) = glib::filename_to_uri(&downloads, None)
            && !uris.iter().any(|kept| kept == uri.as_str())
        {
            uris.push(uri.to_string());
        }
        uris
    }

    pub(super) fn watch_folder(&mut self, key: &str) {
        let file = gio::File::for_uri(key.strip_prefix(STACK_KEY).unwrap_or(key));
        let monitor = file
            .monitor_directory(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
            .ok();
        if let Some(monitor) = &monitor {
            let (sender, key) = (self.sender.clone(), key.to_owned());
            monitor.connect_changed(move |_, _, _, _| {
                sender.send(Message::FolderChanged(key.clone()));
            });
        }
        self.folders.insert(
            key.to_owned(),
            Folder {
                file,
                monitor,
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
        let (sender, file, key) = (self.sender.clone(), folder.file.clone(), key.to_owned());
        folder.reading = Some(glib::spawn_future_local(async move {
            let read = read(file, SHOWN_FILES).await;
            sender.send(Message::FolderRead(key, Rc::new(read)));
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
            .font(HEADING_FONT)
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
            let cells = newest.iter().enumerate().map(|(at, info)| {
                let uri = folder.file.child(info.name()).uri().to_string();
                Self::file_cell(&item.key, uri, info).cell(at % columns, at / columns, 1, 1)
            });
            scroll(Axis::Down, grid(cells).homogeneous())
                .max_content_size(GRID_HEIGHT)
                .into()
        };
        let open = overlay![
            label(gettext("Open Folder"))
                .font(HEADING_FONT)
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

    fn file_cell(key: &str, uri: String, info: &gio::FileInfo) -> View<Message> {
        let icon = info
            .attribute_byte_string(gio::FILE_ATTRIBUTE_THUMBNAIL_PATH)
            .map(|thumbnail| {
                gio::FileIcon::new(&gio::File::for_path(thumbnail.as_str())).upcast::<gio::Icon>()
            })
            .or_else(|| info.icon());
        let shown = move || {
            icon.as_ref().map_or_else(
                || meridian_toolkit::icon("text-x-generic", FILE_ICON).into(),
                |icon| apps::icon_view(icon, FILE_ICON),
            )
        };
        let name = label(info.display_name().to_string())
            .font(SMALL_FONT)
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

    pub(super) fn remove_folder(&self, key: &str) {
        let uri = key.strip_prefix(STACK_KEY).unwrap_or(key);
        let Some(settings) = &self.settings else {
            return;
        };
        let downloads = glib::user_special_dir(glib::UserDirectory::Downloads)
            .and_then(|path| glib::filename_to_uri(path, None).ok());
        if downloads.as_deref() == Some(uri) {
            let _ = settings.set_boolean("show-downloads", false);
        }
        let kept: Vec<String> = settings
            .strv("folders")
            .iter()
            .filter(|folder| folder.as_str() != uri)
            .map(ToString::to_string)
            .collect();
        let kept: Vec<&str> = kept.iter().map(String::as_str).collect();
        let _ = settings.set_strv("folders", kept);
    }

    pub(super) fn add_folder(&self, folder: &gio::File) {
        let Some(settings) = &self.settings else {
            return;
        };
        let uri = folder.uri();
        let mut folders: Vec<String> = settings
            .strv("folders")
            .iter()
            .map(ToString::to_string)
            .collect();
        if !folders.iter().any(|kept| *kept == uri) {
            folders.push(uri.to_string());
            let folders: Vec<&str> = folders.iter().map(String::as_str).collect();
            let _ = settings.set_strv("folders", folders);
        }
    }
}
