//! The Trash at the end of the dock: full or empty as the Trash of the
//! user's home is, files dropped on it go there, and its menu empties it.

use std::{path::PathBuf, rc::Rc};

use adw::prelude::*;
use gtk::gdk;

use super::{Dock, items::Item};

fn trash_directory(part: &str) -> PathBuf {
    glib::user_data_dir().join("Trash").join(part)
}

fn delete_inside(directory: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let removed = if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            std::fs::remove_dir_all(&path)
        } else {
            std::fs::remove_file(&path)
        };
        if let Err(error) = removed {
            glib::g_warning!(
                crate::LOG_DOMAIN,
                "cannot delete {}: {error}",
                path.display()
            );
        }
    }
}

impl Dock {
    pub(super) fn watch_trash(self: &Rc<Self>, trash: &Rc<Item>) {
        let monitor = gio::File::for_path(trash_directory("files"))
            .monitor_directory(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
            .ok();
        if let Some(monitor) = &monitor {
            let dock = Rc::downgrade(self);
            monitor.connect_changed(move |_, _, _, _| {
                if let Some(dock) = dock.upgrade() {
                    dock.show_trash();
                }
            });
        }
        self.trash_monitor.replace(monitor);

        // Files dropped on it go to the Trash; an app dropped on it leaves
        // the dock.
        let drop = gtk::DropTarget::new(
            glib::Type::INVALID,
            gdk::DragAction::MOVE | gdk::DragAction::COPY,
        );
        drop.set_types(&[String::static_type(), gdk::FileList::static_type()]);
        let dock = Rc::downgrade(self);
        drop.connect_drop(move |_, value, _, _| {
            let Some(dock) = dock.upgrade() else {
                return false;
            };
            dock.dropped_here.set(true);
            if let Ok(key) = value.get::<String>() {
                dock.unpin(&key);
                return true;
            }
            if let Ok(files) = value.get::<gdk::FileList>() {
                for file in files.files() {
                    glib::spawn_future_local(async move {
                        if let Err(error) = file.trash_future(glib::Priority::DEFAULT).await {
                            glib::g_warning!(
                                crate::LOG_DOMAIN,
                                "cannot put {} in the Trash: {error}",
                                file.uri()
                            );
                        }
                    });
                }
            }
            true
        });
        trash.button.add_controller(drop);
        self.show_trash();
    }

    pub(super) fn show_trash(&self) {
        let Some(trash) = self.trash.borrow().clone() else {
            return;
        };
        let full = std::fs::read_dir(trash_directory("files"))
            .is_ok_and(|mut entries| entries.next().is_some());
        trash.image.set_icon_name(Some(if full {
            "user-trash-full"
        } else {
            "user-trash"
        }));
        trash.image.set_pixel_size(self.image_size());
    }
}

pub(super) fn empty_trash() {
    let dialog = adw::AlertDialog::new(
        Some("Empty the Trash?"),
        Some("Everything in it is deleted for good."),
    );
    dialog.add_responses(&[("cancel", "_Cancel"), ("empty", "_Empty Trash")]);
    dialog.set_response_appearance("empty", adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog.connect_response(Some("empty"), |_, _| {
        gio::spawn_blocking(|| {
            for part in ["files", "info"] {
                delete_inside(&trash_directory(part));
            }
            let _ = std::fs::remove_file(trash_directory("directorysizes"));
        });
    });
    // Not over the dock, which is too small to hold it: a window of its
    // own.
    dialog.present(None::<&gtk::Widget>);
}
