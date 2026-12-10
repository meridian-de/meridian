//! The Trash at the end of the dock: full or empty as the user's Trash is
//! on every drive, files dropped on it go there, and its menu empties it.
//! Each drive keeps its own part of the Trash at its top, as the Trash
//! specification has it, and the home folder's is in the data folder; all
//! of them are looked at here, with nothing else running.

use meridian_locale::tr;
use std::{
    cell::{Cell, RefCell},
    path::{Path, PathBuf},
    rc::{Rc, Weak},
};

use meridian_files::trash;
use meridian_toolkit::Sender;

use super::Message;
use crate::{
    Shell,
    question::{Answer, Question, Typed},
    sounds,
};

pub(super) struct Following {
    _watching: Rc<Watching>,
    _mounts: Option<meridian_loop::Source>,
}

struct Watching {
    sender: Sender<Message>,
    watched: RefCell<Vec<Followed>>,
    following: RefCell<Option<meridian_loop::Task>>,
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
    let weak = Rc::downgrade(&watching);
    let mounts = trash::MountTable::open()
        .and_then(|table| {
            meridian_loop::flagged(table.into(), move || {
                look_again(&weak);
                true
            })
        })
        .inspect_err(|error| {
            tracing::warn!("drives coming and going are not followed for the Trash: {error}");
        })
        .ok();
    watching.look();
    Following {
        _watching: watching,
        _mounts: mounts,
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
        meridian_loop::spawn(async move {
            let looked = tops.clone();
            let looked_up = meridian_loop::off_thread(move || {
                let trashes = trash::folders(&tops);
                let full = trash::full(&trashes);
                (trashes, full)
            })
            .await;
            let Some(watching) = weak.upgrade() else {
                return;
            };
            watching.looking.set(false);
            let Ok((trashes, full)) = looked_up else {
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
        let following = meridian_loop::Task::start(async move {
            while watch.next().await.is_ok() {
                look_again(&weak);
            }
        });
        self.following.replace(Some(following));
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
    meridian_loop::spawn_off_thread(move || {
        for path in paths {
            if let Err(error) = trash::put(&path) {
                tracing::warn!("{error}");
            }
        }
    });
}

pub(super) fn empty_trash(shell: &Rc<Shell>) {
    let question = Question {
        heading: tr!("empty-the-trash"),
        body: tr!("everything-in-it-is-deleted-for"),
        answer: tr!("empty-trash-2"),
        kind: Answer::Destructive,
        answer_by_default: false,
        typed: Typed::Nothing,
    };
    question.ask(&shell.questions, |_| {
        sounds::play("trash-empty");
        let tops = trash::drive_tops();
        meridian_loop::spawn_off_thread(move || trash::empty(&trash::folders(&tops)));
    });
}
