//! The Trash at the end of the dock: full or empty as the Trash of the
//! user's home is, files dropped on it go there, and its menu empties it.

use std::{path::PathBuf, rc::Rc};

use gio::prelude::*;
use meridian_i18n::gettext;
use meridian_toolkit::Sender;

use super::Message;
use crate::{
    Shell,
    question::{Answer, Question, Typed},
    sounds,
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
            tracing::warn!("cannot delete {}: {error}", path.display());
        }
    }
}

pub(super) fn watch(sender: &Sender<Message>) -> Option<gio::FileMonitor> {
    let monitor = gio::File::for_path(trash_directory("files"))
        .monitor_directory(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
        .ok()?;
    let sender = sender.clone();
    monitor.connect_changed(move |_, _, _, _| sender.send(Message::TrashChanged));
    Some(monitor)
}

pub(super) fn full() -> bool {
    std::fs::read_dir(trash_directory("files")).is_ok_and(|mut entries| entries.next().is_some())
}

pub(super) fn throw_away(uris: &[String]) {
    for uri in uris {
        let file = gio::File::for_uri(uri);
        glib::spawn_future_local(async move {
            if let Err(error) = file.trash_future(glib::Priority::DEFAULT).await {
                tracing::warn!("cannot put {} in the Trash: {error}", file.uri());
            }
        });
    }
}

pub(super) fn empty_trash(shell: &Rc<Shell>) {
    let question = Question {
        heading: gettext("Empty the Trash?"),
        body: gettext("Everything in it is deleted for good."),
        answer: gettext("_Empty Trash"),
        kind: Answer::Destructive,
        answer_by_default: false,
        typed: Typed::Nothing,
    };
    question.ask(&shell.questions, |_| {
        sounds::play("trash-empty");
        gio::spawn_blocking(|| {
            for part in ["files", "info"] {
                delete_inside(&trash_directory(part));
            }
            let _ = std::fs::remove_file(trash_directory("directorysizes"));
        });
    });
}
