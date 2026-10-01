//! The Trash at the end of the dock: full or empty as the Trash of the
//! user's home is, files dropped on it go there, and its menu empties it.

use std::{path::PathBuf, rc::Rc};

use adw::prelude::*;
use gtk::{gdk, graphene};

use super::{Dock, items::Item};
use crate::{
    Shell,
    question::{Answer, Question},
};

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

        // Files dropped on it go to the Trash; an app dropped on its far
        // half leaves the dock, on the half by the apps goes after them.
        let drop = gtk::DropTarget::new(
            glib::Type::INVALID,
            gdk::DragAction::MOVE | gdk::DragAction::COPY,
        );
        drop.set_types(&[String::static_type(), gdk::FileList::static_type()]);
        let dock = Rc::downgrade(self);
        drop.connect_drop(move |target, value, x, _| {
            let Some(dock) = dock.upgrade() else {
                return false;
            };
            dock.dropped_here.set(true);
            if let Ok(key) = value.get::<String>() {
                let across = target
                    .widget()
                    .and_then(|button| {
                        button.compute_point(&dock.row, &graphene::Point::new(x as f32, 0.0))
                    })
                    .map_or(x, |point| f64::from(point.x()));
                if dock.over_trash(across) {
                    dock.unpin(&key);
                } else {
                    dock.drop_app(&key, across);
                }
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

pub(super) fn empty_trash(shell: &Rc<Shell>) {
    let question = Question {
        heading: "Empty the Trash?".to_owned(),
        body: "Everything in it is deleted for good.".to_owned(),
        answer: "_Empty Trash".to_owned(),
        kind: Answer::Destructive,
        answer_by_default: false,
        extra: None,
    };
    question.ask(shell, || {
        gio::spawn_blocking(|| {
            for part in ["files", "info"] {
                delete_inside(&trash_directory(part));
            }
            let _ = std::fs::remove_file(trash_directory("directorysizes"));
        });
    });
}
