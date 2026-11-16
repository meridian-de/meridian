use std::{
    collections::BTreeSet,
    io,
    mem::MaybeUninit,
    os::fd::{AsFd, BorrowedFd, OwnedFd},
    path::Path,
};

use rustix::fs::inotify::{self, CreateFlags, WatchFlags};

/// Tells which groups' files changed, a person's or the administrator's.
/// Its file descriptor turns readable when one has: a loop polls it and
/// calls [`Watcher::changed`].
pub struct Watcher {
    fd: OwnedFd,
}

const CHANGES: WatchFlags = WatchFlags::CLOSE_WRITE
    .union(WatchFlags::MOVED_TO)
    .union(WatchFlags::MOVED_FROM)
    .union(WatchFlags::DELETE);

impl Watcher {
    pub(crate) fn new(folders: &[&Path], system: Option<&Path>) -> io::Result<Self> {
        let fd = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK)?;
        for folder in folders {
            inotify::add_watch(&fd, *folder, CHANGES)?;
        }
        for folder in system
            .into_iter()
            .flat_map(|system| [system.to_owned(), system.join("locked")])
        {
            if folder.is_dir() {
                inotify::add_watch(&fd, &folder, CHANGES)?;
            }
        }
        Ok(Self { fd })
    }

    /// The groups whose files changed since it was last asked, by name.
    pub fn changed(&mut self) -> Vec<String> {
        let mut buffer = [MaybeUninit::<u8>::uninit(); 4096];
        let mut reader = inotify::Reader::new(&self.fd, &mut buffer);
        let mut changed = BTreeSet::new();
        while let Ok(event) = reader.next() {
            let name = event
                .file_name()
                .and_then(|name| name.to_str().ok())
                .filter(|name| !name.starts_with('.'))
                .and_then(|name| name.strip_suffix(".toml"));
            if let Some(name) = name {
                changed.insert(name.to_owned());
            }
        }
        changed.into_iter().collect()
    }
}

impl AsFd for Watcher {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
}
