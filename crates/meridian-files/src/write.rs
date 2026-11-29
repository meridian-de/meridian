//! Whole-file atomic replacement through a temporary file in the target's
//! folder, with optional durability syncing of both the file and its folder.

use std::{
    fs::{self, DirBuilder},
    io::{self, Write as _},
    os::unix::fs::{DirBuilderExt as _, PermissionsExt as _},
    path::Path,
};

/// Permissions for a file written with [`write_whole`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// As `fs::write` creates a file (0666 masked by umask, default folder mode).
    Default,
    /// Owner-only (0600 file in 0700 folders).
    Private,
}

/// Permissions and durability for [`write_whole`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WriteOptions {
    pub mode: Mode,
    /// Sync the temporary file before replacing and sync the parent folder
    /// afterwards so a crash cannot bring back the previous version.
    pub sync: bool,
}

impl WriteOptions {
    pub const DEFAULT: Self = Self {
        mode: Mode::Default,
        sync: false,
    };
    pub const DEFAULT_SYNCED: Self = Self {
        mode: Mode::Default,
        sync: true,
    };
    pub const PRIVATE: Self = Self {
        mode: Mode::Private,
        sync: false,
    };
    pub const PRIVATE_SYNCED: Self = Self {
        mode: Mode::Private,
        sync: true,
    };
}

/// Writes `bytes` to `path` in one step via a temporary file in `path`'s
/// folder, so a reader sees either the previous file or all of `bytes`.
///
/// # Errors
/// When `path` has no file name, its folder cannot be created, or writing,
/// syncing, or replacing fails.
pub fn write_whole(path: &Path, bytes: &[u8], how: WriteOptions) -> io::Result<()> {
    if path.file_name().is_none() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path has no file name",
        ));
    }
    let folder = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    match how.mode {
        Mode::Default => fs::create_dir_all(folder)?,
        Mode::Private => DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(folder)?,
    }
    let mut written = match how.mode {
        Mode::Default => tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o666))
            .tempfile_in(folder)?,
        Mode::Private => tempfile::NamedTempFile::new_in(folder)?,
    };
    written.write_all(bytes)?;
    if how.sync {
        written.as_file().sync_all()?;
    }
    written.persist(path).map_err(|error| error.error)?;
    if how.sync {
        fs::File::open(folder)?.sync_all()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::MetadataExt as _;

    use super::*;

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().mode() & 0o777
    }

    #[test]
    fn default_mode_matches_plain_write_and_replaces_whole() {
        let root = tempfile::tempdir().unwrap();
        let plain = root.path().join("plain");
        fs::write(&plain, "").unwrap();

        let target = root.path().join("nested/data");
        for (bytes, how) in [
            ("first", WriteOptions::DEFAULT),
            ("second", WriteOptions::DEFAULT_SYNCED),
        ] {
            write_whole(&target, bytes.as_bytes(), how).unwrap();
            assert_eq!(fs::read_to_string(&target).unwrap(), bytes);
            assert_eq!(mode(&target), mode(&plain));
            assert_eq!(fs::read_dir(target.parent().unwrap()).unwrap().count(), 1);
        }
    }

    #[test]
    fn private_mode_restricts_file_and_created_folders_to_owner() {
        rustix::process::umask(rustix::fs::Mode::from_raw_mode(0o022));
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("state/meridian/kept");
        for (bytes, how) in [
            ("first", WriteOptions::PRIVATE),
            ("second", WriteOptions::PRIVATE_SYNCED),
        ] {
            write_whole(&target, bytes.as_bytes(), how).unwrap();
            assert_eq!(fs::read_to_string(&target).unwrap(), bytes);
            assert_eq!(mode(&target), 0o600);
            assert_eq!(fs::read_dir(target.parent().unwrap()).unwrap().count(), 1);
        }
        assert_eq!(mode(&root.path().join("state")), 0o700);
        assert_eq!(mode(&root.path().join("state/meridian")), 0o700);
    }

    #[test]
    fn failed_replace_keeps_target_and_leaves_no_temp_file() {
        let root = tempfile::tempdir().unwrap();
        let target_dir = root.path().join("existing");
        fs::create_dir(&target_dir).unwrap();
        let marker = target_dir.join("kept");
        fs::write(&marker, "intact").unwrap();

        assert!(write_whole(&target_dir, b"new", WriteOptions::DEFAULT_SYNCED).is_err());
        assert_eq!(fs::read_to_string(&marker).unwrap(), "intact");
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }
}
