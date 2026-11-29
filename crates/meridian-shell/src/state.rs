//! What the shell keeps of how it was last used, in
//! `$XDG_STATE_HOME/meridian`: history, and how a tool was last left. It
//! changes too often to be settings, whose every write keeps the version
//! before it.

use std::{
    fs::{self, DirBuilder},
    io::{self, Write as _},
    os::unix::fs::DirBuilderExt as _,
    path::{Path, PathBuf},
};

use serde_json::Value;

fn path(name: &str) -> PathBuf {
    meridian_dirs::state_home().join("meridian").join(name)
}

/// What is kept in `name`; null where nothing is, or what is cannot be read.
pub fn read(name: &str) -> Value {
    fs::read_to_string(path(name))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or(Value::Null)
}

/// Replaces what is kept in `name`.
pub fn write(name: &str, kept: &Value) {
    let path = path(name);
    if let Err(error) = replace(&path, kept.to_string().as_bytes(), false) {
        tracing::warn!("{} was not written: {error}", path.display());
    }
}

/// Replaces `file` with `bytes` at once, so a reader never sees half of
/// it, synced first where `synced`. What the shell keeps tells what the
/// user did, so the file and the folders made for it are theirs alone to
/// read, wherever their home is open to others.
pub fn replace(file: &Path, bytes: &[u8], synced: bool) -> io::Result<()> {
    let folder = file
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no folder"))?;
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(folder)?;
    let mut written = tempfile::NamedTempFile::new_in(folder)?;
    written.write_all(bytes)?;
    if synced {
        written.as_file().sync_all()?;
    }
    written.persist(file)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    #[test]
    fn what_is_kept_is_the_user_s_alone_in_folders_of_theirs() {
        rustix::process::umask(rustix::fs::Mode::from_raw_mode(0o022));
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("state/meridian/notifications");
        let mode = |path: &Path| path.metadata().unwrap().permissions().mode() & 0o777;
        for (bytes, synced) in [("first", false), ("second", true)] {
            replace(&file, bytes.as_bytes(), synced).unwrap();
            assert_eq!(fs::read_to_string(&file).unwrap(), bytes);
            assert_eq!(mode(&file), 0o600);
        }
        assert_eq!(mode(&root.path().join("state")), 0o700);
        assert_eq!(mode(&root.path().join("state/meridian")), 0o700);
        assert_eq!(fs::read_dir(file.parent().unwrap()).unwrap().count(), 1);
    }
}
