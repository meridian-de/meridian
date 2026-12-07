use std::{
    collections::{BTreeSet, HashMap},
    ffi::{OsStr, OsString},
    fs, io,
    mem::MaybeUninit,
    os::{
        fd::{AsFd, BorrowedFd, OwnedFd},
        unix::ffi::OsStrExt,
    },
    path::{Path, PathBuf},
};

use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};

use crate::resolved;

/// Tells which groups' files changed, a person's or the administrator's.
/// Its file descriptor turns readable when one has: a loop polls it and
/// calls [`Watcher::changed`].
pub struct Watcher {
    fd: OwnedFd,
    folders: Vec<Folder>,
    system: Vec<i32>,
    linked: HashMap<i32, Vec<(OsString, String)>>,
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
    .union(WatchFlags::CREATE)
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
            linked: HashMap::new(),
        };
        for folder in folders {
            let watch = inotify::add_watch(&watcher.fd, *folder, FOLDER_CHANGES)?;
            watcher.folders.push(Folder {
                path: folder.to_path_buf(),
                watch,
            });
            watcher.follow_links_in(folder);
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
        let mut linked = Vec::new();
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
                    linked.push((folder, name.map(OsStr::to_owned)));
                    written.names.insert(group.to_owned());
                }
            } else if self.system.contains(&watch) {
                written
                    .names
                    .extend(name.and_then(group_of).map(str::to_owned));
            }
            if !flags.intersects(ReadFlags::DELETE_SELF | ReadFlags::MOVE_SELF)
                && let (Some(targets), Some(name)) = (self.linked.get(&watch), name)
            {
                written.names.extend(
                    (targets.iter())
                        .filter(|(target, _)| target == name)
                        .map(|(_, group)| group.clone()),
                );
            }
        }
        for folder in taken_away {
            written.every = true;
            self.watch_again(folder);
        }
        for (folder, name) in linked {
            if let Some(name) = name {
                let file = self.folders[folder].path.join(name);
                self.follow_link(&file);
            }
        }
        written
    }

    fn watch_again(&mut self, index: usize) {
        let old_watch = self.folders[index].watch;
        // A folder moved away is still watched where it went.
        let _ = inotify::remove_watch(&self.fd, old_watch);
        self.linked.remove(&old_watch);
        let path = self.folders[index].path.clone();
        let watched = fs::create_dir_all(&path)
            .and_then(|()| Ok(inotify::add_watch(&self.fd, &path, FOLDER_CHANGES)?));
        match watched {
            Ok(watch) => {
                self.folders[index].watch = watch;
                self.follow_links_in(&path);
            }
            Err(error) => tracing::warn!("{} is no longer followed: {error}", path.display()),
        }
    }

    fn follow_links_in(&mut self, folder: &Path) {
        let Ok(entries) = fs::read_dir(folder) else {
            return;
        };
        for entry in entries.flatten() {
            if group_of(&entry.file_name()).is_some() {
                self.follow_link(&entry.path());
            }
        }
    }

    /// Watches the folder of what the settings file `file` links to, if it
    /// is a link, so that the target written in place of the file is seen.
    fn follow_link(&mut self, file: &Path) {
        let Some(group) = file.file_name().and_then(group_of) else {
            return;
        };
        for targets in self.linked.values_mut() {
            targets.retain(|(_, kept)| kept != group);
        }
        self.linked.retain(|_, targets| !targets.is_empty());
        let is_link = fs::symlink_metadata(file).is_ok_and(|kept| kept.file_type().is_symlink());
        if !is_link {
            return;
        }
        let target = resolved(file);
        let (Some(folder), Some(name)) = (target.parent(), target.file_name()) else {
            return;
        };
        let watch = match inotify::add_watch(&self.fd, folder, CHANGES | WatchFlags::MASK_ADD) {
            Ok(watch) => watch,
            Err(error) => {
                tracing::warn!("{} is not followed: {error}", target.display());
                return;
            }
        };
        let targets = self.linked.entry(watch).or_default();
        let followed = (name.to_owned(), group.to_owned());
        if !targets.contains(&followed) {
            targets.push(followed);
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
