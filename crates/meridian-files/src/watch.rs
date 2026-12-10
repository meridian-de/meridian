//! Files and folders followed as they change, through inotify: a loop
//! polls the watch's file descriptor and reads the paths that changed
//! once it turns readable, or a task awaits them.

use std::{
    ffi::OsStr,
    ffi::OsString,
    io,
    mem::MaybeUninit,
    os::{
        fd::{AsFd, BorrowedFd, OwnedFd},
        unix::ffi::OsStrExt,
    },
    path::{Path, PathBuf},
};

use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};

const CHANGES: WatchFlags = WatchFlags::CLOSE_WRITE
    .union(WatchFlags::CREATE)
    .union(WatchFlags::DELETE)
    .union(WatchFlags::MOVED_FROM)
    .union(WatchFlags::MOVED_TO)
    .union(WatchFlags::DELETE_SELF)
    .union(WatchFlags::MOVE_SELF);

/// Files and folders followed together.
pub struct Watch {
    fd: OwnedFd,
    watched: Vec<Watched>,
}

struct Watched {
    descriptor: i32,
    folder: PathBuf,
    names: Option<Vec<OsString>>,
}

impl Watch {
    /// A watch following nothing yet.
    ///
    /// # Errors
    /// When inotify cannot be had.
    pub fn new() -> io::Result<Self> {
        Ok(Self {
            fd: inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK)?,
            watched: Vec::new(),
        })
    }

    /// Follows the file at `path`, through its folder: a file replaced by
    /// another moved over it is followed on.
    ///
    /// # Errors
    /// When its folder cannot be watched, as when it is not there.
    pub fn file(&mut self, path: &Path) -> io::Result<()> {
        let (folder, name) = folder_and_name(path)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "a path with no name"))?;
        let watched = self.watch(folder)?;
        if let Some(names) = &mut watched.names
            && !names.iter().any(|known| known == name)
        {
            names.push(name.to_owned());
        }
        Ok(())
    }

    /// Follows what is in the folder at `path`, not what is in the folders
    /// in it.
    ///
    /// # Errors
    /// When it cannot be watched, as when it is not there.
    pub fn folder(&mut self, path: &Path) -> io::Result<()> {
        self.watch(path)?.names = None;
        Ok(())
    }

    /// Stops following the file or the folder at `path`.
    pub fn forget(&mut self, path: &Path) {
        let file = folder_and_name(path);
        let Some(at) = self
            .watched
            .iter()
            .position(|watched| match &watched.names {
                None => watched.folder == path,
                Some(names) => file.is_some_and(|(folder, name)| {
                    watched.folder == folder && names.iter().any(|known| known == name)
                }),
            })
        else {
            return;
        };
        let watched = &mut self.watched[at];
        if let (Some(names), Some((_, name))) = (&mut watched.names, file) {
            names.retain(|known| known != name);
            if !names.is_empty() {
                return;
            }
        }
        let _ = inotify::remove_watch(&self.fd, watched.descriptor);
        self.watched.remove(at);
    }

    /// The paths followed that changed, waiting for a change when none
    /// did since this was last asked.
    ///
    /// # Errors
    /// When the watch cannot be waited on.
    pub async fn next(&mut self) -> io::Result<Vec<PathBuf>> {
        loop {
            let changes = self.changes();
            if !changes.is_empty() {
                return Ok(changes);
            }
            async_io::Async::new(self.fd.as_fd())?.readable().await?;
        }
    }

    fn watch(&mut self, folder: &Path) -> io::Result<&mut Watched> {
        let descriptor = inotify::add_watch(&self.fd, folder, CHANGES)?;
        let at = self
            .watched
            .iter()
            .position(|watched| watched.descriptor == descriptor)
            .unwrap_or_else(|| {
                self.watched.push(Watched {
                    descriptor,
                    folder: folder.to_owned(),
                    names: Some(Vec::new()),
                });
                self.watched.len() - 1
            });
        Ok(&mut self.watched[at])
    }

    /// The paths followed that changed since this was last asked, each
    /// once: a file, a folder's entry, or a folder followed itself taken
    /// away, which ends following it.
    pub fn changes(&mut self) -> Vec<PathBuf> {
        let mut buffer = [MaybeUninit::<u8>::uninit(); 4096];
        let mut reader = inotify::Reader::new(&self.fd, &mut buffer);
        let mut changed: Vec<PathBuf> = Vec::new();
        let mut gone = Vec::new();
        while let Ok(event) = reader.next() {
            let Some(watched) = self
                .watched
                .iter()
                .find(|watched| watched.descriptor == event.wd())
            else {
                continue;
            };
            if event.events().contains(ReadFlags::IGNORED) {
                gone.push(event.wd());
            }
            let path = match event.file_name() {
                Some(name) => {
                    let name = std::ffi::OsStr::from_bytes(name.to_bytes());
                    if watched
                        .names
                        .as_ref()
                        .is_some_and(|names| !names.iter().any(|known| known == name))
                    {
                        continue;
                    }
                    watched.folder.join(name)
                }
                None if watched.names.is_none() => watched.folder.clone(),
                None => continue,
            };
            if !changed.contains(&path) {
                changed.push(path);
            }
        }
        self.watched
            .retain(|watched| !gone.contains(&watched.descriptor));
        changed
    }
}

fn folder_and_name(path: &Path) -> Option<(&Path, &OsStr)> {
    let name = path.file_name()?;
    let folder = match path.parent() {
        Some(folder) if !folder.as_os_str().is_empty() => folder,
        _ => Path::new("."),
    };
    Some((folder, name))
}

impl AsFd for Watch {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn a_file_followed_is_told_as_it_is_written_or_replaced_and_its_neighbours_are_not() {
        let folder = tempfile::tempdir().unwrap();
        let picture = folder.path().join("picture.png");
        fs::write(&picture, "one").unwrap();
        let mut watch = Watch::new().unwrap();
        watch.file(&picture).unwrap();
        fs::write(folder.path().join("other.png"), "x").unwrap();
        assert_eq!(watch.changes(), [] as [String; 0]);
        fs::write(&picture, "two").unwrap();
        assert_eq!(watch.changes(), std::slice::from_ref(&picture));
        let written = folder.path().join(".picture.png.new");
        fs::write(&written, "three").unwrap();
        fs::rename(&written, &picture).unwrap();
        assert_eq!(watch.changes(), std::slice::from_ref(&picture));
        fs::remove_file(&picture).unwrap();
        assert_eq!(watch.changes(), [picture]);
    }

    #[test]
    fn a_folder_followed_tells_its_entries_and_its_own_going() {
        let above = tempfile::tempdir().unwrap();
        let folder = above.path().join("folder");
        fs::create_dir(&folder).unwrap();
        let mut watch = Watch::new().unwrap();
        watch.folder(&folder).unwrap();
        fs::write(folder.join("a"), "a").unwrap();
        fs::create_dir(folder.join("b")).unwrap();
        fs::write(folder.join("b/deeper"), "c").unwrap();
        assert_eq!(watch.changes(), [folder.join("a"), folder.join("b")]);
        fs::rename(folder.join("a"), above.path().join("a")).unwrap();
        assert_eq!(watch.changes(), [folder.join("a")]);
        fs::remove_dir_all(&folder).unwrap();
        assert!(watch.changes().contains(&folder));
        assert!(watch.watched.is_empty());
    }

    #[test]
    fn a_file_forgotten_is_told_no_more_and_its_folder_let_go_with_the_last() {
        let folder = tempfile::tempdir().unwrap();
        let (a, b) = (folder.path().join("a"), folder.path().join("b"));
        let mut watch = Watch::new().unwrap();
        watch.file(&a).unwrap();
        watch.file(&b).unwrap();
        watch.forget(&a);
        fs::write(&a, "a").unwrap();
        fs::write(&b, "b").unwrap();
        assert_eq!(watch.changes(), std::slice::from_ref(&b));
        watch.forget(&b);
        assert!(watch.watched.is_empty());
        fs::write(&b, "b again").unwrap();
        assert_eq!(watch.changes(), [] as [String; 0]);
        watch.folder(folder.path()).unwrap();
        watch.forget(folder.path());
        assert!(watch.watched.is_empty());
    }

    #[test]
    fn a_task_waits_for_the_next_change() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("a");
        let mut watch = Watch::new().unwrap();
        watch.file(&file).unwrap();
        let writing = {
            let file = file.clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(50));
                fs::write(file, "a").unwrap();
            })
        };
        assert_eq!(
            async_io::block_on(watch.next()).unwrap(),
            std::slice::from_ref(&file)
        );
        writing.join().unwrap();
    }

    #[test]
    fn a_file_followed_beside_its_folder_tells_the_whole_folder() {
        let folder = tempfile::tempdir().unwrap();
        let mut watch = Watch::new().unwrap();
        watch.file(&folder.path().join("a")).unwrap();
        watch.folder(folder.path()).unwrap();
        fs::write(folder.path().join("b"), "b").unwrap();
        assert_eq!(watch.changes(), [folder.path().join("b")]);
    }
}
