//! The desktop each person last started from the login screen, which the
//! login screen picks for them the next time. mdm keeps it in a file of its
//! own; nothing of it comes from the people's homes.

use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write as _},
    os::unix::fs::PermissionsExt,
    path::Path,
};

/// Desktop ids by user name.
pub type Picked = BTreeMap<String, String>;

/// What `file` holds, or nothing where it cannot be read.
pub fn read(file: &Path) -> Picked {
    fs::read(file)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Notes in `file` that `user` started the desktop `session`, replacing the
/// file whole so that it is never left half written.
///
/// # Errors
/// When the file cannot be written.
pub fn remember(file: &Path, user: &str, session: &str) -> io::Result<()> {
    let mut picked = read(file);
    if picked.get(user).is_some_and(|known| known == session) {
        return Ok(());
    }
    picked.insert(user.to_owned(), session.to_owned());
    let mut next = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o666))
        .tempfile_in(file.parent().unwrap_or(Path::new(".")))?;
    next.write_all(&serde_json::to_vec(&picked)?)?;
    next.as_file().sync_all()?;
    next.persist(file)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_person_keeps_their_own_desktop() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("desktops");
        assert!(read(&file).is_empty());
        remember(&file, "ada", "meridian").unwrap();
        remember(&file, "grace", "another").unwrap();
        remember(&file, "ada", "another").unwrap();
        let picked = read(&file);
        assert_eq!(picked.get("ada").map(String::as_str), Some("another"));
        assert_eq!(picked.get("grace").map(String::as_str), Some("another"));
    }

    #[test]
    fn the_file_is_as_readable_as_one_written_plainly() {
        use std::os::unix::fs::MetadataExt;

        let directory = tempfile::tempdir().unwrap();
        let plain = directory.path().join("plain");
        fs::write(&plain, "").unwrap();
        let file = directory.path().join("desktops");
        remember(&file, "ada", "meridian").unwrap();
        let mode = |path: &Path| fs::metadata(path).unwrap().mode() & 0o777;
        assert_eq!(mode(&file), mode(&plain));
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 2);
    }

    #[test]
    fn a_damaged_file_is_as_none() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("desktops");
        fs::write(&file, "{ada").unwrap();
        assert!(read(&file).is_empty());
        remember(&file, "ada", "meridian").unwrap();
        assert_eq!(read(&file).len(), 1);
    }
}
