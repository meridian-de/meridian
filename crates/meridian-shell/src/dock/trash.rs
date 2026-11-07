//! The Trash at the end of the dock: full or empty as the user's Trash is
//! on every drive, files dropped on it go there, and its menu empties it.
//! Each drive keeps its own part of the Trash at its top, as the Trash
//! specification has it, and the home folder's is in the data folder; all
//! of them are looked at here, with nothing else running.

use std::{
    cell::{Cell, RefCell},
    ffi::OsString,
    os::unix::{
        ffi::OsStringExt,
        fs::{MetadataExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    rc::{Rc, Weak},
};

use gio::prelude::*;
use meridian_i18n::gettext;
use meridian_toolkit::Sender;

use super::Message;
use crate::{
    Shell,
    question::{Answer, Question, Typed},
    sounds,
};

fn drive_tops() -> Vec<PathBuf> {
    std::fs::read_to_string("/proc/self/mounts")
        .map(|mounts| mounts.lines().filter_map(drive_top).collect())
        .unwrap_or_default()
}

fn drive_top(line: &str) -> Option<PathBuf> {
    let mut fields = line.split(' ');
    let (device, top, kind, options) = (
        fields.next()?,
        unescape(fields.next()?),
        fields.next()?,
        fields.next()?,
    );
    let usable = !options.split(',').any(|option| option == "ro")
        && !gio_unix::functions::is_system_fs_type(kind)
        && !gio_unix::functions::is_system_device_path(device)
        && !gio_unix::functions::is_mount_path_system_internal(&top);
    usable.then_some(top)
}

fn unescape(field: &str) -> PathBuf {
    let mut path = Vec::with_capacity(field.len());
    let mut rest = field.as_bytes();
    while let Some((&first, after)) = rest.split_first() {
        let octal = after.get(..3).filter(|digits| {
            first == b'\\' && digits.iter().all(|digit| (b'0'..=b'7').contains(digit))
        });
        if let Some(digits) = octal {
            path.push(digits.iter().fold(0_u8, |byte, digit| {
                byte.wrapping_mul(8).wrapping_add(digit - b'0')
            }));
            rest = &after[3..];
        } else {
            path.push(first);
            rest = after;
        }
    }
    PathBuf::from(OsString::from_vec(path))
}

fn drive_trashes(top: &Path, uid: u32) -> Vec<PathBuf> {
    let shared = top.join(".Trash");
    let usable = shared
        .symlink_metadata()
        .is_ok_and(|shared| shared.is_dir() && shared.permissions().mode() & 0o1000 != 0);
    let mut trashes = Vec::new();
    if usable {
        trashes.push(shared.join(uid.to_string()));
    }
    trashes.push(top.join(format!(".Trash-{uid}")));
    trashes
}

/// The parts of the Trash there are, the home folder's first, among those
/// on the drives at `tops`; this reads the drives, so it is run off the
/// main loop.
fn trashes(tops: &[PathBuf]) -> Vec<PathBuf> {
    let uid = rustix::process::getuid().as_raw();
    std::iter::once(glib::user_data_dir().join("Trash"))
        .chain(tops.iter().flat_map(|top| drive_trashes(top, uid)))
        .filter(|trash| {
            trash
                .symlink_metadata()
                .is_ok_and(|trash| trash.is_dir() && trash.uid() == uid)
        })
        .collect()
}

fn full(trashes: &[PathBuf]) -> bool {
    trashes.iter().any(|trash| {
        std::fs::read_dir(trash.join("files")).is_ok_and(|mut entries| entries.next().is_some())
    })
}

fn delete_inside(directory: &Path) {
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

pub(super) struct Watch {
    watching: Rc<Watching>,
    mounted: Option<glib::SignalHandlerId>,
}

struct Watching {
    sender: Sender<Message>,
    mounts: gio_unix::MountMonitor,
    watched: RefCell<(Vec<PathBuf>, Vec<PathBuf>)>,
    monitors: RefCell<Vec<gio::FileMonitor>>,
    /// Whether the drives are being looked at, and whether anything moved
    /// on them meanwhile, so that they are looked at once more after.
    looking: Cell<bool>,
    again: Cell<bool>,
    told: Cell<Option<bool>>,
}

pub(super) fn watch(sender: &Sender<Message>) -> Watch {
    let watching = Rc::new(Watching {
        sender: sender.clone(),
        mounts: gio_unix::MountMonitor::get(),
        watched: RefCell::default(),
        monitors: RefCell::default(),
        looking: Cell::new(false),
        again: Cell::new(false),
        told: Cell::new(None),
    });
    let weak = Rc::downgrade(&watching);
    let mounted = watching
        .mounts
        .connect_mounts_changed(move |_| look_again(&weak));
    watching.look();
    Watch {
        watching,
        mounted: Some(mounted),
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        if let Some(mounted) = self.mounted.take() {
            self.watching.mounts.disconnect(mounted);
        }
        for monitor in self.watching.monitors.take() {
            monitor.cancel();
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
        let tops = drive_tops();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let looked = tops.clone();
            let found = gio::spawn_blocking(move || {
                let trashes = trashes(&tops);
                let full = full(&trashes);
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
            let home = glib::user_data_dir().join("Trash/files");
            let mut folders: Vec<PathBuf> = std::iter::once(home)
                .chain(trashes.iter().map(|trash| trash.join("files")))
                .collect();
            folders.dedup();
            let folders = (folders, looked);
            if *watching.watched.borrow() != folders {
                watching.follow(&folders);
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

    fn follow(self: &Rc<Self>, folders: &(Vec<PathBuf>, Vec<PathBuf>)) {
        let uid = rustix::process::getuid().as_raw();
        let names = [".Trash".to_owned(), format!(".Trash-{uid}")];
        let monitor = |folder: &PathBuf| {
            gio::File::for_path(folder)
                .monitor_directory(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
                .ok()
        };
        let mut monitors = Vec::new();
        for trash in &folders.0 {
            let Some(monitor) = monitor(trash) else {
                continue;
            };
            let weak = Rc::downgrade(self);
            monitor.connect_changed(move |_, _, _, _| look_again(&weak));
            monitors.push(monitor);
        }
        for top in &folders.1 {
            let Some(monitor) = monitor(top) else {
                continue;
            };
            let (weak, names) = (Rc::downgrade(self), names.clone());
            // A drive's top can be as busy as any folder; only its Trash
            // matters here.
            monitor.connect_changed(move |_, file, _, _| {
                if file.basename().is_some_and(|name| {
                    names.iter().any(|trash| name.as_os_str() == trash.as_str())
                }) {
                    look_again(&weak);
                }
            });
            monitors.push(monitor);
        }
        for monitor in self.monitors.replace(monitors) {
            monitor.cancel();
        }
        self.watched.replace(folders.clone());
    }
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
        let tops = drive_tops();
        gio::spawn_blocking(move || {
            for trash in trashes(&tops) {
                for part in ["files", "info"] {
                    delete_inside(&trash.join(part));
                }
                let _ = std::fs::remove_file(trash.join("directorysizes"));
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{DirBuilderExt, symlink};

    use super::*;

    #[test]
    fn a_drive_s_top_is_read_from_the_mount_table_and_the_system_s_own_left_out() {
        assert_eq!(
            drive_top("/dev/sdb1 /run/media/someone/My\\040Drive vfat rw,nosuid 0 0"),
            Some(PathBuf::from("/run/media/someone/My Drive"))
        );
        assert_eq!(drive_top("/dev/sdb1 /media/USB vfat ro,nosuid 0 0"), None);
        assert_eq!(drive_top("proc /proc proc rw,nosuid 0 0"), None);
        assert_eq!(drive_top("tmpfs /tmp tmpfs rw 0 0"), None);
        assert_eq!(unescape("/a\\011b\\134c\\0"), PathBuf::from("/a\tb\\c\\0"));
    }

    #[test]
    fn a_drive_s_trash_is_the_user_s_own_or_in_a_shared_one_that_is_sticky() {
        let uid = rustix::process::getuid().as_raw();
        let top = tempfile::tempdir().expect("a drive");
        let on_drive = || {
            trashes(&[top.path().to_owned()])
                .into_iter()
                .filter(|trash| trash.starts_with(top.path()))
                .collect::<Vec<_>>()
        };
        let own = top.path().join(format!(".Trash-{uid}"));
        std::fs::create_dir_all(own.join("files")).expect("the user's own part");
        assert_eq!(on_drive(), std::slice::from_ref(&own));

        let shared = top.path().join(".Trash");
        std::fs::DirBuilder::new()
            .mode(0o777)
            .create(&shared)
            .expect("a shared Trash");
        std::fs::create_dir(shared.join(uid.to_string())).expect("the user's part in it");
        assert_eq!(on_drive(), std::slice::from_ref(&own));
        std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o1777))
            .expect("the shared Trash sticky");
        assert_eq!(on_drive(), [shared.join(uid.to_string()), own.clone()]);

        let elsewhere = tempfile::tempdir().expect("another drive");
        std::fs::remove_dir_all(&own).expect("the own part gone");
        symlink(elsewhere.path(), &own).expect("a link in its place");
        assert_eq!(on_drive(), [shared.join(uid.to_string())]);
    }

    #[test]
    fn the_trash_is_full_while_any_part_of_it_holds_something() {
        let top = tempfile::tempdir().expect("a drive");
        let (first, second) = (top.path().join("first"), top.path().join("second"));
        for trash in [&first, &second] {
            std::fs::create_dir_all(trash.join("files")).expect("a part of the Trash");
        }
        let parts = [first, second.clone()];
        assert!(!full(&parts));
        std::fs::write(second.join("files/junk"), "junk").expect("something in it");
        assert!(full(&parts));
    }
}
