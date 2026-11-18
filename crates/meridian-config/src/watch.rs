use std::{
    collections::BTreeSet,
    ffi::OsStr,
    fs, io,
    mem::MaybeUninit,
    os::{
        fd::{AsFd, BorrowedFd, OwnedFd},
        unix::ffi::OsStrExt,
    },
    path::{Path, PathBuf},
};

use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};

/// Tells which groups' files changed, a person's or the administrator's.
/// Its file descriptor turns readable when one has: a loop polls it and
/// calls [`Watcher::changed`].
pub struct Watcher {
    fd: OwnedFd,
    folders: Vec<Folder>,
    system: Vec<i32>,
}

struct Folder {
    path: PathBuf,
    watch: i32,
}

/// The groups written since a watcher was last asked.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Written {
    names: BTreeSet<String>,
    every: bool,
}

impl Written {
    /// Whether group `name` may have been written.
    pub fn includes(&self, name: &str) -> bool {
        self.every || self.names.contains(name)
    }

    pub fn is_empty(&self) -> bool {
        !self.every && self.names.is_empty()
    }

    /// Whether every group may have been written, not only those named.
    pub fn is_every(&self) -> bool {
        self.every
    }

    /// The groups known to have been written.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.names.iter().map(String::as_str)
    }
}

const CHANGES: WatchFlags = WatchFlags::CLOSE_WRITE
    .union(WatchFlags::MOVED_TO)
    .union(WatchFlags::MOVED_FROM)
    .union(WatchFlags::DELETE);

const FOLDER_CHANGES: WatchFlags = CHANGES
    .union(WatchFlags::DELETE_SELF)
    .union(WatchFlags::MOVE_SELF)
    .union(WatchFlags::ONLYDIR);

impl Watcher {
    pub(crate) fn new(folders: &[&Path], system: Option<&Path>) -> io::Result<Self> {
        let fd = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK)?;
        let mut watcher = Self {
            fd,
            folders: Vec::new(),
            system: Vec::new(),
        };
        for folder in folders {
            let watch = inotify::add_watch(&watcher.fd, *folder, FOLDER_CHANGES)?;
            watcher.folders.push(Folder {
                path: folder.to_path_buf(),
                watch,
            });
        }
        for folder in system
            .into_iter()
            .flat_map(|system| [system.to_owned(), system.join("locked")])
        {
            if folder.is_dir() {
                watcher
                    .system
                    .push(inotify::add_watch(&watcher.fd, &folder, CHANGES)?);
            }
        }
        Ok(watcher)
    }

    /// The groups whose files changed since it was last asked.
    pub fn changed(&mut self) -> Written {
        let mut buffer = [MaybeUninit::<u8>::uninit(); 4096];
        let mut written = Written::default();
        let mut taken_away = Vec::new();
        let mut reader = inotify::Reader::new(&self.fd, &mut buffer);
        while let Ok(event) = reader.next() {
            let flags = event.events();
            if flags.contains(ReadFlags::QUEUE_OVERFLOW) {
                written.every = true;
                continue;
            }
            let watch = event.wd();
            let name = event
                .file_name()
                .map(|name| OsStr::from_bytes(name.to_bytes()));
            if let Some(folder) = self.folders.iter().position(|kept| kept.watch == watch) {
                if flags.intersects(ReadFlags::DELETE_SELF | ReadFlags::MOVE_SELF) {
                    taken_away.push(folder);
                } else if let Some(group) = name.and_then(group_of) {
                    written.names.insert(group.to_owned());
                }
            } else if self.system.contains(&watch) {
                written
                    .names
                    .extend(name.and_then(group_of).map(str::to_owned));
            }
        }
        for folder in taken_away {
            written.every = true;
            self.watch_again(folder);
        }
        written
    }

    fn watch_again(&mut self, index: usize) {
        let folder = &self.folders[index];
        // A folder moved away is still watched where it went.
        let _ = inotify::remove_watch(&self.fd, folder.watch);
        let path = folder.path.clone();
        let watched = fs::create_dir_all(&path)
            .and_then(|()| Ok(inotify::add_watch(&self.fd, &path, FOLDER_CHANGES)?));
        match watched {
            Ok(watch) => self.folders[index].watch = watch,
            Err(error) => tracing::warn!("{} is no longer followed: {error}", path.display()),
        }
    }
}

fn group_of(name: &OsStr) -> Option<&str> {
    name.to_str()
        .filter(|name| !name.starts_with('.'))
        .and_then(|name| name.strip_suffix(".toml"))
}

impl AsFd for Watcher {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
}
