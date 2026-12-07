//! The trash, as the freedesktop trash specification has it: files on the
//! home folder's drive go to the home trash in the data folder; each other
//! drive keeps the user's part of the trash at its top, in a shared
//! `.Trash` the administrator made (sticky, no link) or in `.Trash-UID`.

use std::{
    ffi::{OsStr, OsString},
    fmt::Write as _,
    fs::{self, DirBuilder, OpenOptions},
    io::{self, Write as _},
    os::{
        fd::OwnedFd,
        unix::{
            ffi::{OsStrExt, OsStringExt},
            fs::{DirBuilderExt, MetadataExt, PermissionsExt},
        },
    },
    path::{Component, Path, PathBuf},
};

/// Why a file could not be put in the trash.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{} is on a system drive, which has no trash", .0.display())]
    SystemDrive(PathBuf),
    #[error("cannot put {} in the trash: {source}", path.display())]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("cannot put {} back from the trash: {source}", path.display())]
    PutBack {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
}

/// The home trash: `Trash` in the data folder.
pub fn home() -> PathBuf {
    meridian_dirs::data_home().join("Trash")
}

/// Puts the file or folder at `path` in the trash; where it went.
///
/// # Errors
/// When it is not there, is on a system drive, or cannot be moved into
/// the trash of its drive.
pub fn put(path: &Path) -> Result<PathBuf, Error> {
    put_in(path, &home())
}

fn put_in(path: &Path, home: &Path) -> Result<PathBuf, Error> {
    let failed = |source| Error::Io {
        path: path.to_owned(),
        source,
    };
    let path = absolute(path).map_err(failed)?;
    let device = path.symlink_metadata().map_err(failed)?.dev();
    let home_device = home
        .ancestors()
        .find_map(|folder| folder.metadata().ok())
        .map(|folder| folder.dev());
    let uid = rustix::process::getuid().as_raw();
    let (trash, top) = if home_device == Some(device) {
        make_folder(home).map_err(failed)?;
        (home.to_owned(), None)
    } else {
        let top = drive_top_of(&path, device);
        if is_system_path(&top) {
            return Err(Error::SystemDrive(path));
        }
        (drive_trash(&top, uid).map_err(failed)?, Some(top))
    };
    for part in ["files", "info"] {
        let part = trash.join(part);
        make_folder(&part).map_err(failed)?;
        if !owned(&part, uid) {
            return Err(failed(not_own(&part)));
        }
    }
    let named = top
        .as_deref()
        .and_then(|top| path.strip_prefix(top).ok())
        .unwrap_or(&path);
    let info = format!(
        "[Trash Info]\nPath={}\nDeletionDate={}\n",
        escape(named),
        jiff::ZonedDateTime::now().strftime("%Y-%m-%dT%H:%M:%S")
    );
    move_into_trash(&trash, &path, &info).map_err(failed)
}

/// Puts what is at `trashed` in a trash back where its info file says it
/// came from; where that is.
///
/// # Errors
/// When its info file cannot be read, or something else took its place.
pub fn put_back(trashed: &Path) -> Result<PathBuf, Error> {
    let failed = |source| Error::PutBack {
        path: trashed.to_owned(),
        source,
    };
    let (trash, info_file) = trashed_layout(trashed).map_err(failed)?;
    let info = fs::read_to_string(&info_file).map_err(failed)?;
    let named = (info.lines())
        .find_map(|line| line.strip_prefix("Path="))
        .map(|named| from_address(named.trim()))
        .ok_or_else(|| {
            failed(io::Error::new(
                io::ErrorKind::InvalidData,
                "an info file with no path",
            ))
        })?;
    let original = restore_target(trash, named).map_err(failed)?;
    move_unless_taken(trashed, &original).map_err(failed)?;
    if let Err(error) = fs::remove_file(&info_file) {
        tracing::warn!("cannot delete {}: {error}", info_file.display());
    }
    Ok(original)
}

fn trashed_layout(trashed: &Path) -> io::Result<(&Path, PathBuf)> {
    let not_trashed = || io::Error::new(io::ErrorKind::InvalidInput, "not in a trash");
    let name = trashed.file_name().ok_or_else(not_trashed)?;
    let files = trashed
        .parent()
        .filter(|parent| parent.file_name() == Some(OsStr::new("files")))
        .ok_or_else(not_trashed)?;
    let trash = files.parent().ok_or_else(not_trashed)?;
    if trash.parent().is_some_and(|parent| {
        parent.file_name() == Some(OsStr::new(".Trash"))
            && !parent.symlink_metadata().is_ok_and(|meta| meta.is_dir())
    }) {
        return Err(not_trashed());
    }
    let info_dir = trash.join("info");
    let uid = rustix::process::getuid().as_raw();
    for folder in [trash, files, info_dir.as_path()] {
        if !owned(folder, uid) {
            return Err(not_own(folder));
        }
    }
    let mut info_name = name.to_owned();
    info_name.push(".trashinfo");
    Ok((trash, info_dir.join(info_name)))
}

fn is_drive_trash(trash: &Path) -> bool {
    trash
        .file_name()
        .and_then(OsStr::to_str)
        .is_some_and(|name| name.starts_with(".Trash-"))
        || trash
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|name| name == ".Trash")
}

fn restore_target(trash: &Path, named: PathBuf) -> io::Result<PathBuf> {
    let invalid = |message| io::Error::new(io::ErrorKind::InvalidData, message);
    let raw = named.as_os_str().as_bytes();
    if raw.is_empty()
        || raw.contains(&0)
        || named
            .components()
            .any(|component| matches!(component, Component::ParentDir))
        || !matches!(named.components().next_back(), Some(Component::Normal(_)))
    {
        return Err(invalid("invalid restore path"));
    }
    if !is_drive_trash(trash) {
        return Ok(if named.is_absolute() {
            named
        } else {
            top_of(trash).join(named)
        });
    }
    let top = top_of(trash);
    let top_canon = top.canonicalize()?;
    let original = if named.is_absolute() {
        if (!named.starts_with(top) && !named.starts_with(&top_canon))
            || named == top
            || named == top_canon
        {
            return Err(invalid("restore path outside drive"));
        }
        named
    } else {
        top.join(named)
    };
    let parent = original
        .parent()
        .ok_or_else(|| invalid("invalid restore path"))?;
    if !parent.canonicalize()?.starts_with(&top_canon) {
        return Err(invalid("restore path outside drive"));
    }
    Ok(original)
}

fn top_of(trash: &Path) -> &Path {
    let above = trash.parent().unwrap_or(trash);
    if above.file_name().is_some_and(|name| name == ".Trash") {
        above.parent().unwrap_or(above)
    } else {
        above
    }
}

fn move_unless_taken(from: &Path, to: &Path) -> io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    match renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE) {
        // Some file systems cannot be asked not to replace.
        Err(rustix::io::Errno::INVAL) => {
            if to.symlink_metadata().is_ok() {
                Err(io::Error::from(io::ErrorKind::AlreadyExists))
            } else {
                fs::rename(from, to)
            }
        }
        moved => moved.map_err(io::Error::from),
    }
}

fn absolute(path: &Path) -> io::Result<PathBuf> {
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "a path with no name"))?;
    let folder = match path.parent() {
        Some(folder) if !folder.as_os_str().is_empty() => folder,
        _ => Path::new("."),
    };
    Ok(folder.canonicalize()?.join(name))
}

fn drive_top_of(path: &Path, device: u64) -> PathBuf {
    let mut top = path.parent().unwrap_or(path);
    while let Some(above) = top.parent() {
        if above.metadata().map(|above| above.dev()).ok() != Some(device) {
            break;
        }
        top = above;
    }
    top.to_owned()
}

fn drive_trash(top: &Path, uid: u32) -> io::Result<PathBuf> {
    if let Some(shared) = shared_trash(top) {
        let own = shared.join(uid.to_string());
        if make_folder(&own).is_ok() && owned(&own, uid) {
            return Ok(own);
        }
    }
    let own = top.join(format!(".Trash-{uid}"));
    make_folder(&own)?;
    if owned(&own, uid) {
        Ok(own)
    } else {
        Err(not_own(&own))
    }
}

fn not_own(folder: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!("{} is not the user's own folder", folder.display()),
    )
}

fn shared_trash(top: &Path) -> Option<PathBuf> {
    let shared = top.join(".Trash");
    shared
        .symlink_metadata()
        .is_ok_and(|shared| shared.is_dir() && shared.permissions().mode() & 0o1000 != 0)
        .then_some(shared)
}

fn owned(folder: &Path, uid: u32) -> bool {
    folder
        .symlink_metadata()
        .is_ok_and(|folder| folder.is_dir() && folder.uid() == uid)
}

fn usable(trash: &Path, uid: u32) -> bool {
    owned(trash, uid)
        && ["files", "info"].into_iter().all(|part| {
            let part = trash.join(part);
            match part.symlink_metadata() {
                Ok(_) => owned(&part, uid),
                Err(error) => error.kind() == io::ErrorKind::NotFound,
            }
        })
}

fn make_folder(folder: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(folder)
}

fn move_into_trash(trash: &Path, path: &Path, info: &str) -> io::Result<PathBuf> {
    let name = path.file_name().unwrap_or_default();
    let (stem, extension) = match name.as_bytes().iter().rposition(|byte| *byte == b'.') {
        Some(dot) if dot > 0 => name.as_bytes().split_at(dot),
        _ => (name.as_bytes(), &[][..]),
    };
    for number in 1_u32.. {
        let name = if number == 1 {
            name.to_owned()
        } else {
            let mut numbered = stem.to_vec();
            numbered.extend_from_slice(format!(".{number}").as_bytes());
            numbered.extend_from_slice(extension);
            OsString::from_vec(numbered)
        };
        let mut info_name = name.clone();
        info_name.push(".trashinfo");
        let info_file = trash.join("info").join(info_name);
        let mut file = match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&info_file)
        {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        };
        if let Err(error) = file.write_all(info.as_bytes()) {
            let _ = fs::remove_file(&info_file);
            return Err(error);
        }
        drop(file);
        let to = trash.join("files").join(&name);
        match move_unless_taken(path, &to) {
            Ok(()) => return Ok(to),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                let _ = fs::remove_file(&info_file);
            }
            Err(error) => {
                let _ = fs::remove_file(&info_file);
                return Err(error);
            }
        }
    }
    unreachable!("a name is found before the numbers run out")
}

fn escape(path: &Path) -> String {
    let mut escaped = String::new();
    for byte in path.as_os_str().as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                escaped.push(char::from(*byte));
            }
            byte => {
                let _ = write!(escaped, "%{byte:02X}");
            }
        }
    }
    escaped
}

/// The mount table: its descriptor is flagged with priority data and an
/// error each time a drive is mounted or unmounted, for a loop to poll.
pub struct MountTable(fs::File);

impl MountTable {
    /// # Errors
    /// When the process's mount table cannot be read.
    pub fn open() -> io::Result<Self> {
        fs::File::open("/proc/self/mounts").map(Self)
    }
}

impl From<MountTable> for OwnedFd {
    fn from(table: MountTable) -> Self {
        table.0.into()
    }
}

/// The tops of the drives a part of the trash can be on: those mounted
/// for the user to write to, not the system's own.
pub fn drive_tops() -> Vec<PathBuf> {
    fs::read_to_string("/proc/self/mounts")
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
        && !SYSTEM_KINDS.contains(&kind)
        && !SYSTEM_DEVICES.contains(&device)
        && !is_system_path(&top);
    usable.then_some(top)
}

const SYSTEM_KINDS: &[&str] = &[
    "autofs",
    "binfmt_misc",
    "bpf",
    "cgroup",
    "cgroup2",
    "configfs",
    "debugfs",
    "devpts",
    "devtmpfs",
    "efivarfs",
    "fusectl",
    "hugetlbfs",
    "mqueue",
    "nfsd",
    "nsfs",
    "overlay",
    "proc",
    "pstore",
    "rootfs",
    "rpc_pipefs",
    "securityfs",
    "selinuxfs",
    "squashfs",
    "sysfs",
    "tmpfs",
    "tracefs",
];

const SYSTEM_DEVICES: &[&str] = &[
    "devpts", "devtmpfs", "none", "proc", "rootfs", "sysfs", "tmpfs",
];

const SYSTEM_PATHS: &[&str] = &[
    "/",
    "/bin",
    "/boot",
    "/boot/efi",
    "/dev",
    "/efi",
    "/etc",
    "/home",
    "/lib",
    "/lib64",
    "/media",
    "/mnt",
    "/opt",
    "/proc",
    "/root",
    "/run",
    "/sbin",
    "/srv",
    "/sys",
    "/sysroot",
    "/tmp",
    "/usr",
    "/usr/local",
    "/var",
    "/var/log",
    "/var/tmp",
];

fn is_system_path(top: &Path) -> bool {
    let Some(text) = top.to_str() else {
        return false;
    };
    SYSTEM_PATHS.contains(&text)
        || [
            "/dev/",
            "/proc/",
            "/sys/",
            "/var/lib/",
            "/var/run/",
            "/snap/",
        ]
        .iter()
        .any(|prefix| text.starts_with(prefix))
        || (text.starts_with("/run/") && !text.starts_with("/run/media/"))
}

fn from_address(text: &str) -> PathBuf {
    let mut path = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let Some((&first, after)) = rest.split_first() {
        let escaped = (first == b'%')
            .then(|| after.get(..2))
            .flatten()
            .and_then(|hex| std::str::from_utf8(hex).ok())
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        if let Some(byte) = escaped {
            path.push(byte);
            rest = &after[2..];
        } else {
            path.push(first);
            rest = after;
        }
    }
    PathBuf::from(OsString::from_vec(path))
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

/// The parts of the trash there are, the home trash first, among those on
/// the drives at `tops`. It reads the drives, so it is run off a loop.
pub fn folders(tops: &[PathBuf]) -> Vec<PathBuf> {
    let uid = rustix::process::getuid().as_raw();
    std::iter::once(home())
        .chain(tops.iter().flat_map(|top| {
            shared_trash(top)
                .map(|shared| shared.join(uid.to_string()))
                .into_iter()
                .chain([top.join(format!(".Trash-{uid}"))])
        }))
        .filter(|trash| usable(trash, uid))
        .collect()
}

/// Whether any of the parts of the trash `trashes` holds anything.
pub fn full(trashes: &[PathBuf]) -> bool {
    trashes.iter().any(|trash| {
        fs::read_dir(trash.join("files")).is_ok_and(|mut entries| entries.next().is_some())
    })
}

/// Deletes what is in the parts of the trash `trashes` for good.
pub fn empty(trashes: &[PathBuf]) {
    let uid = rustix::process::getuid().as_raw();
    for trash in trashes {
        for part in ["files", "info"] {
            delete_inside(&trash.join(part), uid);
        }
        let _ = fs::remove_file(trash.join("directorysizes"));
    }
}

fn delete_inside(folder: &Path, uid: u32) {
    if !owned(folder, uid) {
        return;
    }
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let removed = if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            fs::remove_dir_all(&path)
        } else {
            fs::remove_file(&path)
        };
        if let Err(error) = removed {
            tracing::warn!("cannot delete {}: {error}", path.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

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
        assert_eq!(drive_top("/dev/nvme0n1p3 /boot ext4 rw 0 0"), None);
        assert_eq!(drive_top("/dev/dm-0 /run/user/1000/doc fuse rw 0 0"), None);
        assert_eq!(
            drive_top("/dev/sdc1 /data ext4 rw 0 0"),
            Some(PathBuf::from("/data"))
        );
        assert_eq!(unescape("/a\\011b\\134c\\0"), PathBuf::from("/a\tb\\c\\0"));
    }

    #[test]
    fn a_drive_s_trash_is_the_user_s_own_or_in_a_shared_one_that_is_sticky() {
        let uid = rustix::process::getuid().as_raw();
        let top = tempfile::tempdir().expect("a drive");
        let on_drive = || {
            folders(&[top.path().to_owned()])
                .into_iter()
                .filter(|trash| trash.starts_with(top.path()))
                .collect::<Vec<_>>()
        };
        let own = top.path().join(format!(".Trash-{uid}"));
        fs::create_dir_all(own.join("files")).expect("the user's own part");
        assert_eq!(on_drive(), std::slice::from_ref(&own));

        let shared = top.path().join(".Trash");
        DirBuilder::new()
            .mode(0o777)
            .create(&shared)
            .expect("a shared trash");
        fs::create_dir(shared.join(uid.to_string())).expect("the user's part in it");
        assert_eq!(on_drive(), std::slice::from_ref(&own));
        fs::set_permissions(&shared, fs::Permissions::from_mode(0o1777))
            .expect("the shared trash sticky");
        assert_eq!(on_drive(), [shared.join(uid.to_string()), own.clone()]);

        let elsewhere = tempfile::tempdir().expect("another drive");
        fs::remove_dir_all(&own).expect("the own part gone");
        symlink(elsewhere.path(), &own).expect("a link in its place");
        assert_eq!(on_drive(), [shared.join(uid.to_string())]);
    }

    #[test]
    fn a_drive_s_trash_is_made_in_the_shared_one_when_it_is_sticky_else_the_user_s_own() {
        let uid = rustix::process::getuid().as_raw();
        let top = tempfile::tempdir().expect("a drive");
        let own = top.path().join(format!(".Trash-{uid}"));
        assert_eq!(drive_trash(top.path(), uid).unwrap(), own);
        assert_eq!(own.metadata().unwrap().permissions().mode() & 0o777, 0o700);
        let shared = top.path().join(".Trash");
        DirBuilder::new().mode(0o1777).create(&shared).unwrap();
        fs::set_permissions(&shared, fs::Permissions::from_mode(0o1777)).unwrap();
        assert_eq!(
            drive_trash(top.path(), uid).unwrap(),
            shared.join(uid.to_string())
        );
    }

    #[test]
    fn the_trash_is_full_while_any_part_of_it_holds_something_until_emptied() {
        let top = tempfile::tempdir().expect("a drive");
        let (first, second) = (top.path().join("first"), top.path().join("second"));
        for trash in [&first, &second] {
            fs::create_dir_all(trash.join("files")).expect("a part of the trash");
            fs::create_dir_all(trash.join("info")).expect("a part of the trash");
        }
        let parts = [first, second.clone()];
        assert!(!full(&parts));
        fs::create_dir(second.join("files/folder")).unwrap();
        fs::write(second.join("files/folder/junk"), "junk").expect("something in it");
        fs::write(second.join("info/folder.trashinfo"), "info").unwrap();
        assert!(full(&parts));
        empty(&parts);
        assert!(!full(&parts));
        assert!(fs::read_dir(second.join("info")).unwrap().next().is_none());
    }

    #[test]
    fn a_drive_s_trash_holding_a_link_for_its_files_or_info_is_neither_listed_nor_emptied() {
        let uid = rustix::process::getuid().as_raw();
        for linked in ["files", "info"] {
            let top = tempfile::tempdir().expect("a drive");
            let elsewhere = tempfile::tempdir().expect("a folder elsewhere");
            fs::write(elsewhere.path().join("kept"), "kept").unwrap();
            let trash = top.path().join(format!(".Trash-{uid}"));
            fs::create_dir(&trash).unwrap();
            for part in ["files", "info"] {
                if part == linked {
                    symlink(elsewhere.path(), trash.join(part)).unwrap();
                } else {
                    fs::create_dir(trash.join(part)).unwrap();
                }
            }
            let listed = folders(&[top.path().to_owned()]);
            assert!(!listed.contains(&trash), "{linked} linked: {listed:?}");
            empty(std::slice::from_ref(&trash));
            assert!(elsewhere.path().join("kept").exists(), "{linked} linked");

            fs::remove_file(trash.join(linked)).unwrap();
            fs::create_dir(trash.join(linked)).unwrap();
            fs::write(trash.join("files/junk"), "junk").unwrap();
            fs::write(trash.join("info/junk.trashinfo"), "info").unwrap();
            assert!(folders(&[top.path().to_owned()]).contains(&trash));
            empty(std::slice::from_ref(&trash));
            assert!(!full(std::slice::from_ref(&trash)));
            assert!(!trash.join("info/junk.trashinfo").exists());
        }
    }

    #[test]
    fn a_file_is_not_put_in_a_trash_holding_a_link_for_its_files_or_info() {
        for linked in ["files", "info"] {
            let folder = tempfile::tempdir().unwrap();
            let elsewhere = tempfile::tempdir().unwrap();
            let home = folder.path().join("Trash");
            fs::create_dir_all(&home).unwrap();
            symlink(elsewhere.path(), home.join(linked)).unwrap();
            let file = folder.path().join("notes");
            fs::write(&file, "notes").unwrap();
            assert!(put_in(&file, &home).is_err(), "{linked} linked");
            assert!(file.exists(), "{linked} linked");
            assert!(
                fs::read_dir(elsewhere.path()).unwrap().next().is_none(),
                "{linked} linked"
            );
        }
    }

    #[test]
    fn a_file_put_in_the_trash_goes_with_its_info_and_a_name_of_its_own() {
        let folder = tempfile::tempdir().unwrap();
        let home = folder.path().join("data/Trash");
        let file = folder.path().join("my notes.txt");
        fs::write(&file, "first").unwrap();
        let went = put_in(&file, &home).unwrap();
        assert_eq!(went, home.join("files/my notes.txt"));
        assert!(!file.exists());
        assert_eq!(fs::read_to_string(&went).unwrap(), "first");
        let info = fs::read_to_string(home.join("info/my notes.txt.trashinfo")).unwrap();
        let mut lines = info.lines();
        assert_eq!(lines.next(), Some("[Trash Info]"));
        assert_eq!(
            lines.next().map(str::to_owned),
            Some(format!(
                "Path={}",
                escape(&folder.path().canonicalize().unwrap().join("my notes.txt"))
            ))
        );
        let date = lines.next().unwrap().strip_prefix("DeletionDate=").unwrap();
        assert!(date.parse::<jiff::civil::DateTime>().is_ok(), "{date}");
        assert!(info.contains("%20notes.txt\n"));
        assert_eq!(home.metadata().unwrap().permissions().mode() & 0o777, 0o700);

        fs::write(&file, "second").unwrap();
        assert_eq!(
            put_in(&file, &home).unwrap(),
            home.join("files/my notes.2.txt")
        );
        assert!(home.join("info/my notes.2.txt.trashinfo").exists());

        let link = folder.path().join("link");
        symlink(&went, &link).unwrap();
        assert_eq!(put_in(&link, &home).unwrap(), home.join("files/link"));
        assert!(
            home.join("files/link")
                .symlink_metadata()
                .unwrap()
                .is_symlink()
        );
        assert!(put_in(&folder.path().join("missing"), &home).is_err());
        assert!(!home.join("info/missing.trashinfo").exists());
    }

    #[test]
    fn trashing_does_not_replace_an_orphan_already_in_files() {
        let folder = tempfile::tempdir().unwrap();
        let home = folder.path().join("data/Trash");
        fs::create_dir_all(home.join("files")).unwrap();
        fs::create_dir_all(home.join("info")).unwrap();
        let orphan = home.join("files/a.txt");
        fs::write(&orphan, "earlier").unwrap();

        let file = folder.path().join("a.txt");
        fs::write(&file, "later").unwrap();
        let went = put_in(&file, &home).unwrap();
        assert_eq!(went, home.join("files/a.2.txt"));
        assert_eq!(fs::read_to_string(&orphan).unwrap(), "earlier");
        assert_eq!(fs::read_to_string(&went).unwrap(), "later");
        assert!(!home.join("info/a.txt.trashinfo").exists());
        assert!(home.join("info/a.2.txt.trashinfo").exists());
    }

    #[test]
    fn a_file_put_in_the_trash_goes_back_where_it_was_unless_its_place_is_taken() {
        let folder = tempfile::tempdir().unwrap();
        let home = folder.path().join("data/Trash");
        let file = folder.path().canonicalize().unwrap().join("100% done.txt");
        fs::write(&file, "kept").unwrap();
        let went = put_in(&file, &home).unwrap();
        assert_eq!(put_back(&went).unwrap(), file);
        assert_eq!(fs::read_to_string(&file).unwrap(), "kept");
        assert!(!home.join("info/100% done.txt.trashinfo").exists());

        let went = put_in(&file, &home).unwrap();
        fs::write(&file, "in its place").unwrap();
        assert!(put_back(&went).is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), "in its place");
        assert!(went.exists(), "left in the trash");
    }

    #[test]
    fn a_file_put_back_from_a_drive_s_trash_goes_under_the_drive_s_top() {
        let top = tempfile::tempdir().unwrap();
        for trash in [
            top.path().join(".Trash-1000"),
            top.path().join(".Trash/1000"),
        ] {
            fs::create_dir_all(trash.join("files")).unwrap();
            fs::create_dir_all(trash.join("info")).unwrap();
            fs::write(trash.join("files/a b"), "on the drive").unwrap();
            fs::write(
                trash.join("info/a b.trashinfo"),
                "[Trash Info]\nPath=photos/a%20b\nDeletionDate=2026-11-27T12:00:00\n",
            )
            .unwrap();
            fs::create_dir_all(top.path().join("photos")).unwrap();
            let back = put_back(&trash.join("files/a b")).unwrap();
            assert_eq!(back, top.path().join("photos/a b"));
            assert!(back.exists());
            fs::remove_file(back).unwrap();
        }
    }

    fn write_trashed_entry(trash: &Path, name: &str, path_value: &str) -> PathBuf {
        fs::create_dir_all(trash.join("files")).expect("files dir");
        fs::create_dir_all(trash.join("info")).expect("info dir");
        let item = trash.join("files").join(name);
        fs::write(&item, "payload").expect("write item");
        fs::write(
            trash.join("info").join(format!("{name}.trashinfo")),
            format!("[Trash Info]\nPath={path_value}\nDeletionDate=2026-11-27T12:00:00\n"),
        )
        .expect("write info");
        item
    }

    #[test]
    fn put_back_refuses_traversal_and_escape_outside_drive_trash() {
        let root = tempfile::tempdir().expect("temp dir");
        let drive = root.path().join("drive");
        let outside = root.path().join("outside");
        fs::create_dir_all(&outside).expect("outside dir");
        fs::create_dir_all(&drive).expect("drive dir");

        let trash = drive.join(".Trash-1000");
        let rel = write_trashed_entry(&trash, "rel", "../outside/escaped-rel");
        assert!(put_back(&rel).is_err());
        assert!(rel.exists() && !outside.join("escaped-rel").exists());

        let shared = drive.join(".Trash/1000");
        let escaped_abs = outside.join("escaped-abs");
        let abs = write_trashed_entry(&shared, "abs", &escape(&escaped_abs));
        assert!(put_back(&abs).is_err());
        assert!(abs.exists() && !escaped_abs.exists());

        symlink(&outside, drive.join("linked-dir")).expect("symlink subdir");
        let via_link = write_trashed_entry(&trash, "via-link", "linked-dir/escaped-link");
        assert!(put_back(&via_link).is_err());
        assert!(via_link.exists() && !outside.join("escaped-link").exists());

        for (name, bad_path) in [("empty", ""), ("nul", "bad%00name"), ("dot", ".")] {
            let entry = write_trashed_entry(&trash, name, bad_path);
            assert!(put_back(&entry).is_err(), "{name}");
            assert!(entry.exists(), "{name}");
        }
    }

    #[test]
    fn put_back_refuses_non_files_parent_and_symlinked_trash_folders() {
        let root = tempfile::tempdir().expect("temp dir");
        let drive = root.path().join("drive");
        let trash = drive.join(".Trash-1000");
        fs::create_dir_all(trash.join("other")).expect("other dir");
        fs::create_dir_all(trash.join("info")).expect("info dir");
        let wrong_parent = trash.join("other/not-in-files");
        fs::write(&wrong_parent, "payload").expect("write item");
        fs::write(
            trash.join("info/not-in-files.trashinfo"),
            "[Trash Info]\nPath=restored\nDeletionDate=2026-11-27T12:00:00\n",
        )
        .expect("write info");
        assert!(put_back(&wrong_parent).is_err());
        assert!(wrong_parent.exists());

        let elsewhere = root.path().join("elsewhere");
        fs::create_dir_all(&elsewhere).expect("elsewhere dir");
        for linked in ["files", "info"] {
            let bad_trash = drive.join(format!(".Trash-{linked}"));
            fs::create_dir_all(&bad_trash).expect("bad trash");
            for part in ["files", "info"] {
                if part == linked {
                    symlink(&elsewhere, bad_trash.join(part)).expect("symlink part");
                } else {
                    fs::create_dir(bad_trash.join(part)).expect("dir part");
                }
            }
            let item = bad_trash.join("files/sym");
            fs::write(&item, "payload").expect("write sym");
            fs::write(
                bad_trash.join("info/sym.trashinfo"),
                "[Trash Info]\nPath=restored-sym\nDeletionDate=2026-11-27T12:00:00\n",
            )
            .expect("write sym info");
            assert!(put_back(&item).is_err(), "{linked} linked");
            assert!(item.exists(), "{linked} linked");
        }
    }
}
