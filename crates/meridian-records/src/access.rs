//! Telling a sandboxed app from the rest of the session, as the session's
//! services do before answering one.

use std::path::Path;

/// Whether the process `pid` runs in a sandbox: Flatpak's leaves its
/// description at the root of the app's own filesystem.
pub fn sandboxed(pid: u32) -> bool {
    sandboxed_at(&Path::new("/proc").join(pid.to_string()))
}

fn sandboxed_at(process: &Path) -> bool {
    match process.join("root").try_exists() {
        Ok(true) => process.join("root/.flatpak-info").exists(),
        // Its root cannot be looked into, as for a process that keeps
        // itself from being inspected because it holds a password: the
        // scope it runs in tells, Flatpak giving each app one of its own.
        // An app reaching the bus itself, not through Flatpak's filtering
        // proxy, has been given the whole session bus anyway. One gone is
        // not taken for the session's.
        _ => std::fs::read_to_string(process.join("cgroup"))
            .map_or(true, |cgroup| cgroup.contains("/app-flatpak-")),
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
    }

    #[test]
    fn a_process_not_to_be_looked_into_is_told_by_its_scope() {
        let process = tempfile::tempdir().unwrap();
        let cgroup = process.path().join("cgroup");
        std::fs::write(
            &cgroup,
            "0::/user.slice/user-1000.slice/user@1000.service/session.slice/meridian-lock.service\n",
        )
        .unwrap();
        assert!(!sandboxed_at(process.path()));
        std::fs::write(
            &cgroup,
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/\
             app-flatpak-org.example.App-3625.scope\n",
        )
        .unwrap();
        assert!(sandboxed_at(process.path()));
        assert!(sandboxed_at(&process.path().join("gone")));
    }
}
