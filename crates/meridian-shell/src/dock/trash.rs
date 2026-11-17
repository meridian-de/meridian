//! The Trash at the end of the dock: full or empty as the user's Trash is
//! on every drive, files dropped on it go there, and its menu empties it.
//! Each drive keeps its own part of the Trash at its top, as the Trash
//! specification has it, and the home folder's is in the data folder; all
//! of them are looked at here, with nothing else running.

use std::{
    cell::{Cell, RefCell},
    os::fd::{AsFd, AsRawFd},
    path::{Path, PathBuf},
    rc::{Rc, Weak},
};

use meridian_files::trash;
use meridian_i18n::gettext;
use meridian_toolkit::Sender;

use super::Message;
use crate::{
    Shell,
    question::{Answer, Question, Typed},
    sounds,
};

pub(super) struct Following {
    watching: Rc<Watching>,
    mounts: Option<glib::SourceId>,
}

struct Watching {
    sender: Sender<Message>,
    watched: RefCell<Vec<Followed>>,
    following: RefCell<Option<glib::JoinHandle<()>>>,
    /// Whether the drives are being looked at, and whether anything moved
    /// on them meanwhile, so that they are looked at once more after.
    looking: Cell<bool>,
    again: Cell<bool>,
    told: Cell<Option<bool>>,
}

pub(super) fn watch(sender: &Sender<Message>) -> Following {
    let watching = Rc::new(Watching {
        sender: sender.clone(),
        watched: RefCell::default(),
        following: RefCell::default(),
        looking: Cell::new(false),
        again: Cell::new(false),
        told: Cell::new(None),
    });
    let mounts = match trash::MountTable::open() {
        Ok(table) => {
            let weak = Rc::downgrade(&watching);
            let fd = table.as_fd().as_raw_fd();
            Some(glib_unix::unix_fd_add_local(
                fd,
                glib::IOCondition::PRI | glib::IOCondition::ERR,
                move |_, _| {
                    // Kept open while it is polled.
                    let _ = &table;
                    look_again(&weak);
                    glib::ControlFlow::Continue
                },
            ))
        }
        Err(error) => {
            tracing::warn!("drives coming and going are not followed for the Trash: {error}");
            None
        }
    };
    watching.look();
    Following { watching, mounts }
}

impl Drop for Following {
    fn drop(&mut self) {
        if let Some(mounts) = self.mounts.take() {
            mounts.remove();
        }
        if let Some(following) = self.watching.following.take() {
            following.abort();
        }
    }
}

fn look_again(weak: &Weak<Watching>) {
    if let Some(watching) = weak.upgrade() {
        watching.look();
    }
}

impl Watching {
    fn look(self: &Rc<Self>) {
        if self.looking.replace(true) {
            self.again.set(true);
            return;
        }
        let tops = trash::drive_tops();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let looked = tops.clone();
            let found = gio::spawn_blocking(move || {
                let trashes = trash::folders(&tops);
                let full = trash::full(&trashes);
                (trashes, full)
            })
            .await;
            let Some(watching) = weak.upgrade() else {
                return;
            };
            watching.looking.set(false);
            let Ok((trashes, full)) = found else {
                return;
            };
            let home = trash::home().join("files");
            let mut folders: Vec<PathBuf> = std::iter::once(home)
                .chain(trashes.iter().map(|trash| trash.join("files")))
                .collect();
            folders.dedup();
            if watching.follow(&folders, &looked) {
                // What went into a part of the Trash found just now, before
                // it was followed, is seen by looking once more.
                watching.again.set(true);
            }
            if watching.told.replace(Some(full)) != Some(full) {
                watching.sender.send(Message::TrashFull(full));
            }
            if watching.again.replace(false) {
                watching.look();
            }
        });
    }

    fn follow(self: &Rc<Self>, folders: &[PathBuf], tops: &[PathBuf]) -> bool {
        // A drive's top can be as busy as any folder; only its Trash
        // matters here.
        let uid = rustix::process::getuid().as_raw();
        let followed: Vec<Followed> = folders
            .iter()
            .map(|folder| reach(folder))
            .chain(tops.iter().flat_map(|top| {
                [
                    Followed::Entry(top.join(".Trash")),
                    Followed::Entry(top.join(format!(".Trash-{uid}"))),
                ]
            }))
            .collect();
        if *self.watched.borrow() == followed {
            return false;
        }
        let mut watch = match meridian_files::Watch::new() {
            Ok(watch) => watch,
            Err(error) => {
                tracing::warn!("the Trash is not followed: {error}");
                return false;
            }
        };
        for followed in &followed {
            let _ = match followed {
                Followed::Folder(folder) => watch.folder(folder),
                Followed::Entry(entry) => watch.file(entry),
            };
        }
        let weak = Rc::downgrade(self);
        let following = glib::spawn_future_local(async move {
            while watch.next().await.is_ok() {
                look_again(&weak);
            }
        });
        if let Some(earlier) = self.following.replace(Some(following)) {
            earlier.abort();
        }
        self.watched.replace(followed);
        true
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Followed {
    Folder(PathBuf),
    Entry(PathBuf),
}

fn reach(folder: &Path) -> Followed {
    if folder.is_dir() {
        return Followed::Folder(folder.to_owned());
    }
    let mut entry = folder;
    while let Some(above) = entry.parent() {
        if above.is_dir() {
            break;
        }
        entry = above;
    }
    Followed::Entry(entry.to_owned())
}

pub(super) fn throw_away(uris: &[String]) {
    let paths: Vec<PathBuf> = uris
        .iter()
        .filter_map(|uri| meridian_desktop::exec::path_of_uri(uri))
        .collect();
    gio::spawn_blocking(move || {
        for path in paths {
            if let Err(error) = trash::put(&path) {
                tracing::warn!("{error}");
            }
        }
    });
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
        let tops = trash::drive_tops();
        gio::spawn_blocking(move || trash::empty(&trash::folders(&tops)));
    });
}
