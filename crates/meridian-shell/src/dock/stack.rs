//! A folder on the dock: its icon with what is newest in it over the
//! corner, and a click shows the newest things in a grid to open or drag
//! out. It is read away from the dock, again soon after it changes.

use std::{cell::RefCell, rc::Rc, time::Duration};

use adw::prelude::*;
use gtk::gdk;
use meridian_glass::{Corners, Tier};
use meridian_i18n::gettext;

use super::{
    Dock, STACK_KEY,
    items::{BADGE_SIZE, Item, Kind},
};
use crate::{apps::open_uri, menu};

const SHOWN_FILES: usize = 24;
const REREAD_MSEC: u64 = 300;
const FILE_ICON_SIZE: i32 = 48;
const GRID_HEIGHT: i32 = 360;
const ATTRIBUTES: &str = "standard::name,standard::display-name,standard::icon,\
    standard::is-hidden,standard::is-backup,time::modified,thumbnail::path";

/// The folder's own icon and name, and what is newest in it, as last read.
#[derive(Default)]
pub struct Read {
    pub icon: Option<gio::Icon>,
    pub name: Option<String>,
    pub newest: Vec<gio::FileInfo>,
}

pub struct Folder {
    pub file: gio::File,
    monitor: RefCell<Option<gio::FileMonitor>>,
    reread: RefCell<Option<glib::SourceId>>,
    reading: RefCell<Option<glib::JoinHandle<()>>>,
    pub read: RefCell<Read>,
}

impl Folder {
    pub fn new(uri: &str) -> Self {
        Self {
            file: gio::File::for_uri(uri),
            monitor: RefCell::default(),
            reread: RefCell::default(),
            reading: RefCell::default(),
            read: RefCell::default(),
        }
    }

    pub fn forget(&self) {
        if let Some(monitor) = self.monitor.take() {
            monitor.cancel();
        }
        if let Some(source) = self.reread.take() {
            source.remove();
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

impl Dock {
    pub(super) fn follow_folder(self: &Rc<Self>, item: &Rc<Item>, folder: &Folder) {
        let monitor = folder
            .file
            .monitor_directory(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
            .ok();
        if let Some(monitor) = &monitor {
            let (dock, weak_item) = (Rc::downgrade(self), Rc::downgrade(item));
            monitor.connect_changed(move |_, _, _, _| {
                let (Some(dock), Some(item)) = (dock.upgrade(), weak_item.upgrade()) else {
                    return;
                };
                let Some(folder) = &item.folder else {
                    return;
                };
                if folder.reread.borrow().is_some() {
                    return;
                }
                let (dock, weak_item) = (Rc::downgrade(&dock), Rc::downgrade(&item));
                let source =
                    glib::timeout_add_local_once(Duration::from_millis(REREAD_MSEC), move || {
                        if let (Some(dock), Some(item)) = (dock.upgrade(), weak_item.upgrade()) {
                            if let Some(folder) = &item.folder {
                                folder.reread.replace(None);
                            }
                            dock.read_stack(&item);
                        }
                    });
                folder.reread.replace(Some(source));
            });
        }
        folder.monitor.replace(monitor);
        self.read_stack(item);
    }

    fn read_stack(self: &Rc<Self>, item: &Rc<Item>) {
        let Some(folder) = &item.folder else {
            return;
        };
        if let Some(reading) = folder.reading.take() {
            reading.abort();
        }
        let (dock, weak_item) = (Rc::downgrade(self), Rc::downgrade(item));
        let file = folder.file.clone();
        let reading = glib::spawn_future_local(async move {
            let read = read(file, SHOWN_FILES).await;
            let (Some(dock), Some(item)) = (dock.upgrade(), weak_item.upgrade()) else {
                return;
            };
            if let Some(folder) = &item.folder {
                folder.read.replace(read);
                folder.reading.replace(None);
            }
            dock.show_stack(&item);
        });
        folder.reading.replace(Some(reading));
    }

    pub(super) fn reuse_stacks(
        self: &Rc<Self>,
        arrived: &mut Vec<Rc<Item>>,
    ) -> (Vec<Rc<Item>>, Vec<Rc<Item>>) {
        let mut shown = self.stacks.take();
        let mut stacks = Vec::new();
        for uri in self.stack_uris() {
            let item = self.reuse(
                &mut shown,
                format!("{STACK_KEY}{uri}"),
                Kind::Stack,
                arrived,
            );
            self.show_stack(&item);
            stacks.push(item);
        }
        (stacks, shown)
    }

    pub(super) fn show_stack(&self, item: &Item) {
        let Some(folder) = &item.folder else {
            return;
        };
        let read = folder.read.borrow();
        match &read.icon {
            Some(icon) => item.image.set_from_gicon(icon),
            None => item.image.set_icon_name(Some("folder")),
        }
        let size = self.image_size();
        item.image.set_pixel_size(size);
        let name = read.name.clone().unwrap_or_else(|| {
            folder
                .file
                .basename()
                .map(|name| name.display().to_string())
                .unwrap_or_default()
        });
        item.set_name(&name);
        if let Some(badge) = &item.badge {
            let icon = read.newest.first().and_then(gio::FileInfo::icon);
            badge.set_visible(icon.is_some());
            if let Some(icon) = icon {
                badge.set_from_gicon(&icon);
                badge.set_pixel_size((f64::from(size) * BADGE_SIZE).round() as i32);
            }
        }
    }

    pub(super) fn open_stack(self: &Rc<Self>, item: &Rc<Item>) {
        let Some(folder) = &item.folder else {
            return;
        };
        let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let title = gtk::Label::builder()
            .label(item.label_text())
            .css_classes(["dock-stack-title"])
            .xalign(0.0)
            .build();
        column.append(&title);
        let read = folder.read.borrow();
        let mut cells = Vec::new();
        if read.newest.is_empty() {
            column.append(
                &gtk::Label::builder()
                    .label(gettext("Nothing here"))
                    .css_classes(["dim-label"])
                    .margin_top(12)
                    .margin_bottom(12)
                    .build(),
            );
        } else {
            let grid = gtk::FlowBox::builder()
                .selection_mode(gtk::SelectionMode::None)
                .homogeneous(true)
                .min_children_per_line(read.newest.len().min(4) as u32)
                .max_children_per_line(4)
                .build();
            for info in &read.newest {
                let cell = file_cell(&folder.file.child(info.name()), info);
                grid.append(&cell);
                cells.push(cell);
            }
            column.append(
                &gtk::ScrolledWindow::builder()
                    .hscrollbar_policy(gtk::PolicyType::Never)
                    .propagate_natural_height(true)
                    .max_content_height(GRID_HEIGHT)
                    .child(&grid)
                    .build(),
            );
        }
        drop(read);
        let open = gtk::Button::builder()
            .label(gettext("Open Folder"))
            .css_classes(["flat", "dock-stack-open"])
            .build();
        let uri = folder.file.uri();
        open.connect_clicked(move |open| {
            open_uri(open, &uri);
            close_popover(open);
        });
        column.append(&open);
        let popover = gtk::Popover::builder()
            .child(&column)
            .css_classes(["dock-stack"])
            .build();
        self.show_popover(item, &popover);
        let glass = &self.shell.glass;
        glass.make(&open, Corners::Pill, Tier::Inset);
        for cell in &cells {
            glass.make_while(cell, Corners::Radius(10), meridian_glass::lit);
        }
        menu::glass_tooltips(glass, column.upcast_ref());
    }

    pub(super) fn open_or_remove_stack(&self, key: &str, open: bool) {
        let uri = key.strip_prefix(STACK_KEY).unwrap_or(key);
        if open {
            open_uri(&self.window, uri);
            return;
        }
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
}

fn file_cell(file: &gio::File, info: &gio::FileInfo) -> gtk::Button {
    let image = gtk::Image::builder().pixel_size(FILE_ICON_SIZE).build();
    if let Some(thumbnail) = info.attribute_byte_string(gio::FILE_ATTRIBUTE_THUMBNAIL_PATH) {
        image.set_from_gicon(&gio::FileIcon::new(&gio::File::for_path(
            thumbnail.as_str(),
        )));
    } else if let Some(icon) = info.icon() {
        image.set_from_gicon(&icon);
    }
    let name = info.display_name();
    let label = gtk::Label::builder()
        .label(name.as_str())
        .ellipsize(gtk::pango::EllipsizeMode::Middle)
        .width_chars(10)
        .max_width_chars(10)
        .css_classes(["caption"])
        .build();
    let content = gtk::Box::new(gtk::Orientation::Vertical, 4);
    content.append(&image);
    content.append(&label);
    let cell = gtk::Button::builder()
        .child(&content)
        .tooltip_text(name.as_str())
        .css_classes(["dock-stack-file"])
        .build();
    let uri = file.uri();
    cell.connect_clicked(move |cell| {
        open_uri(cell, &uri);
        close_popover(cell);
    });
    let drag = gtk::DragSource::builder()
        .actions(gdk::DragAction::COPY | gdk::DragAction::MOVE)
        .build();
    let file = file.clone();
    drag.connect_prepare(move |_, _, _| {
        Some(gdk::ContentProvider::for_value(
            &gdk::FileList::from_array(std::slice::from_ref(&file)).to_value(),
        ))
    });
    // Out of the way of where it goes, the dock itself too.
    drag.connect_drag_begin(|drag, _| {
        if let Some(cell) = drag.widget() {
            close_popover(&cell);
        }
    });
    cell.add_controller(drag);
    cell
}

fn close_popover(widget: &impl IsA<gtk::Widget>) {
    if let Some(popover) = widget
        .ancestor(gtk::Popover::static_type())
        .and_downcast::<gtk::Popover>()
    {
        popover.popdown();
    }
}
