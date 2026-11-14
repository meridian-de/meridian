//! Telling a sandboxed app from the rest of the session, as the session's
//! services do before answering one.

use std::path::Path;

/// Whether the process `pid` runs in a sandbox: Flatpak's leaves its
/// description at the root of the app's own filesystem.
pub fn sandboxed(pid: u32) -> bool {
    sandboxed_at(&Path::new("/proc").join(pid.to_string()))
}

fn sandboxed_at(process: &Path) -> bool {
    // A root that cannot be looked into is not taken for the session's.
    match process.join("root").try_exists() {
        Ok(true) => process.join("root/.flatpak-info").exists(),
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::{sandboxed, sandboxed_at};

    #[test]
    fn this_test_is_not_sandboxed_and_a_flatpak_root_is() {
        assert!(!sandboxed(std::process::id()));
        let process = tempfile::tempdir().unwrap();
        std::fs::create_dir(process.path().join("root")).unwrap();
        assert!(!sandboxed_at(process.path()));
        std::fs::write(process.path().join("root/.flatpak-info"), "[Application]\n").unwrap();
        assert!(sandboxed_at(process.path()));
        assert!(sandboxed_at(&process.path().join("gone")));
    }
}
