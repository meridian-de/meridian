//! The apps installed: desktop entries in the `applications` folders of
//! the data folders, the user's first.

use std::{
    collections::HashSet,
    io,
    mem::MaybeUninit,
    os::fd::{AsFd, BorrowedFd, OwnedFd},
    path::{Path, PathBuf},
};

use rustix::fs::inotify::{self, CreateFlags, WatchFlags};

use crate::DesktopEntry;

/// The folders desktop entries are in, the user's first.
pub fn application_folders() -> Vec<PathBuf> {
    meridian_dirs::data_folders()
        .into_iter()
        .map(|folder| folder.join("applications"))
        .collect()
}

/// Every app installed: each desktop entry of type Application, by its id
/// the first of the folders has, those taken away with `Hidden` left out.
/// Those not to be listed (`NoDisplay`, other desktops) are in, for
/// [`DesktopEntry::shows`] to tell.
pub fn all() -> Vec<DesktopEntry> {
    all_in(&application_folders())
}

/// [`all`] from `folders`, the first winning for an id.
pub fn all_in(folders: &[PathBuf]) -> Vec<DesktopEntry> {
    let mut seen = HashSet::new();
    let mut apps = Vec::new();
    for folder in folders {
        let mut files = Vec::new();
        let mut visited = HashSet::new();
        entry_files(folder, folder, 0, &mut visited, &mut files);
        files.sort();
        for (id, path) in files {
            if !seen.insert(id.clone()) {
                continue;
            }
            if let Some(entry) = DesktopEntry::load(id, &path).filter(is_app) {
                apps.push(entry);
            }
        }
    }
    apps
}

/// The app with the desktop file id `id`, if it is installed.
pub fn find(id: &str) -> Option<DesktopEntry> {
    find_in(&application_folders(), id)
}

/// [`find`] in `folders`. An id is the path below a folder with each '/'
/// made a '-', so one holding a '/' is no id, and would reach outside.
pub fn find_in(folders: &[PathBuf], id: &str) -> Option<DesktopEntry> {
    if id.contains('/') {
        return None;
    }
    let id = if id.ends_with(".desktop") {
        id.to_owned()
    } else {
        format!("{id}.desktop")
    };
    folders
        .iter()
        .find_map(|folder| {
            path_of_id(folder, &id).map(|path| DesktopEntry::load(id.clone(), &path))
        })
        .flatten()
        .filter(is_app)
}

fn is_app(entry: &DesktopEntry) -> bool {
    entry.kind().as_deref() == Some("Application")
        && !entry.hidden()
        && (entry.exec().is_some() || entry.dbus_activatable())
}

fn path_of_id(folder: &Path, id: &str) -> Option<PathBuf> {
    let direct = folder.join(id);
    if direct.is_file() {
        return Some(direct);
    }
    let (first, rest) = id.split_once('-')?;
    if matches!(first, "" | "." | "..") {
        return None;
    }
    let below = folder.join(first);
    below.is_dir().then(|| path_of_id(&below, rest)).flatten()
}

// Caps recursion depth in nested application folders.
const MAX_DEPTH: usize = 16;

fn entry_files(
    root: &Path,
    folder: &Path,
    depth: usize,
    visited: &mut HashSet<(u64, u64)>,
    files: &mut Vec<(String, PathBuf)>,
) {
    use std::os::unix::fs::MetadataExt as _;
    if depth > MAX_DEPTH {
        return;
    }
    let Ok(meta) = std::fs::metadata(folder) else {
        return;
    };
    if !meta.is_dir() || !visited.insert((meta.dev(), meta.ino())) {
        return;
    }
    let Ok(read) = std::fs::read_dir(folder) else {
        return;
    };
    for entry in read.flatten() {
        let path = entry.path();
        if path.is_dir() {
            entry_files(root, &path, depth + 1, visited, files);
        } else if path
            .extension()
            .is_some_and(|extension| extension == "desktop")
            && let Ok(relative) = path.strip_prefix(root)
        {
            let id = relative.to_string_lossy().replace('/', "-");
            files.push((id, path));
        }
    }
}

/// Tells when an app is installed, removed or changed. Its file
/// descriptor turns readable then: a loop polls it and calls
/// [`Watcher::changed`].
pub struct Watcher {
    fd: OwnedFd,
    folders: Vec<PathBuf>,
}

const CHANGES: WatchFlags = WatchFlags::CLOSE_WRITE
    .union(WatchFlags::MOVED_TO)
    .union(WatchFlags::MOVED_FROM)
    .union(WatchFlags::CREATE)
    .union(WatchFlags::DELETE);

impl Watcher {
    /// Watches the application folders.
    ///
    /// # Errors
    /// When inotify cannot be had.
    pub fn new() -> io::Result<Self> {
        Self::of(application_folders())
    }

    /// Watches `folders`, and for each not there yet the nearest folder
    /// above it that is, so one made later is watched from then on.
    ///
    /// # Errors
    /// When inotify cannot be had.
    pub fn of(folders: Vec<PathBuf>) -> io::Result<Self> {
        let fd = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK)?;
        let watcher = Self { fd, folders };
        watcher.watch();
        Ok(watcher)
    }

    fn watch(&self) {
        for folder in &self.folders {
            if folder.is_dir() {
                watch_below(&self.fd, folder);
            } else if let Some(above) = folder.ancestors().find(|above| above.is_dir()) {
                let _ = inotify::add_watch(&self.fd, above, CHANGES);
            }
        }
    }

    /// Whether anything changed since it was last asked.
    pub fn changed(&mut self) -> bool {
        let mut buffer = [MaybeUninit::<u8>::uninit(); 4096];
        let mut reader = inotify::Reader::new(&self.fd, &mut buffer);
        let mut changed = false;
        while reader.next().is_ok() {
            changed = true;
        }
        if changed {
            // Folders made since are watched too; a watch added twice is
            // the same watch.
            self.watch();
        }
        changed
    }
}

fn watch_below(fd: &OwnedFd, folder: &Path) {
    if inotify::add_watch(fd, folder, CHANGES).is_err() {
        return;
    }
    let Ok(read) = std::fs::read_dir(folder) else {
        return;
    };
    for entry in read.flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            watch_below(fd, &entry.path());
        }
    }
}

impl AsFd for Watcher {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn write(folder: &Path, name: &str, text: &str) {
        let path = folder.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    const APP: &str = "[Desktop Entry]\nType=Application\nName=App\nExec=app\n";

    #[test]
    fn the_first_folder_wins_and_hidden_takes_an_app_away() {
        let root = tempfile::tempdir().unwrap();
        let (user, system) = (root.path().join("user"), root.path().join("system"));
        write(&system, "org.example.Kept.desktop", APP);
        write(&system, "org.example.Removed.desktop", APP);
        write(&system, "kde/org.example.Nested.desktop", APP);
        write(
            &system,
            "org.example.Link.desktop",
            "[Desktop Entry]\nType=Link\nName=L\n",
        );
        write(
            &system,
            "org.example.NoExec.desktop",
            "[Desktop Entry]\nType=Application\nName=N\n",
        );
        write(
            &system,
            "org.example.Bus.desktop",
            "[Desktop Entry]\nType=Application\nName=Bus\nDBusActivatable=true\n",
        );
        write(
            &user,
            "org.example.Kept.desktop",
            &APP.replace("Name=App", "Name=Mine"),
        );
        write(
            &user,
            "org.example.Removed.desktop",
            "[Desktop Entry]\nType=Application\nHidden=true\n",
        );
        let folders = [user, system];
        let apps = all_in(&folders);
        let ids: Vec<&str> = apps.iter().map(DesktopEntry::id).collect();
        assert_eq!(
            ids,
            [
                "org.example.Kept.desktop",
                "kde-org.example.Nested.desktop",
                "org.example.Bus.desktop"
            ]
        );
        assert_eq!(apps[0].name(), "Mine");
        assert_eq!(
            find_in(&folders, "kde-org.example.Nested").map(|app| app.name()),
            Some("App".to_owned())
        );
        assert_eq!(find_in(&folders, "org.example.Removed.desktop"), None);
        assert_eq!(find_in(&folders, "org.example.Missing"), None);
    }

    #[test]
    fn an_id_finds_nothing_outside_the_folders() {
        let root = tempfile::tempdir().unwrap();
        let (folder, outside) = (root.path().join("share/applications"), root.path());
        write(&folder, "kde/org.example.Nested.desktop", APP);
        write(outside, "org.example.Outside.desktop", APP);
        let folders = [folder.clone()];
        for id in [
            "../../org.example.Outside",
            "kde/../../../org.example.Outside.desktop",
            "..-..-org.example.Outside",
            &outside.join("org.example.Outside").display().to_string(),
        ] {
            assert_eq!(find_in(&folders, id), None, "{id}");
        }
        assert!(find_in(&folders, "kde-org.example.Nested").is_some());
    }

    #[test]
    fn an_app_installed_later_is_heard_of() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("share/applications");
        let mut watcher = Watcher::of(vec![folder.clone()]).unwrap();
        assert!(!watcher.changed());
        fs::create_dir_all(&folder).unwrap();
        assert!(watcher.changed());
        write(&folder, "org.example.New.desktop", APP);
        assert!(watcher.changed());
        write(&folder, "sub/org.example.Deep.desktop", APP);
        assert!(watcher.changed());
        fs::remove_file(folder.join("sub/org.example.Deep.desktop")).unwrap();
        assert!(watcher.changed());
        assert!(!watcher.changed());
    }

    #[test]
    fn directory_symlink_cycles_do_not_recurse_and_valid_symlinks_work() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().expect("temp dir");
        let apps_dir = root.path().join("applications");
        let external = root.path().join("external");
        write(&apps_dir, "org.example.App.desktop", APP);
        write(&external, "org.example.Ext.desktop", APP);
        fs::create_dir_all(apps_dir.join("sub")).expect("sub dir");
        symlink(".", apps_dir.join("loop")).expect("self symlink");
        symlink(".", apps_dir.join("loop2")).expect("second self symlink");
        symlink("..", apps_dir.join("sub/back")).expect("parent symlink");
        symlink(&external, apps_dir.join("ext")).expect("external symlink");

        let apps = all_in(&[apps_dir]);
        let ids: Vec<&str> = apps.iter().map(DesktopEntry::id).collect();
        assert_eq!(
            ids,
            ["ext-org.example.Ext.desktop", "org.example.App.desktop"]
        );
    }
}
