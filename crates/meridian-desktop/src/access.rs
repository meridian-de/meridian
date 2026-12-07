//! Telling a sandboxed app from the rest of the session, as the session's
//! services do before answering one.

use std::{collections::HashMap, path::Path};

/// Whether the process `pid` runs in a sandbox: Flatpak's leaves its
/// description at the root of the app's own filesystem.
#[must_use]
pub fn sandboxed(pid: u32) -> bool {
    sandboxed_at(&Path::new("/proc").join(pid.to_string()))
}

/// The app id of the sandboxed process `pid`, as its sandbox names it.
#[must_use]
pub fn app_id(pid: u32) -> Option<String> {
    app_id_at(&Path::new("/proc").join(pid.to_string()))
}

fn app_id_at(process: &Path) -> Option<String> {
    if let Ok(info) = crate::KeyFile::load(&process.join("root/.flatpak-info")) {
        return info
            .string("Application", "name")
            .filter(|id| !id.is_empty());
    }
    // As in sandboxed_at: the scope is app-flatpak-<app id>-<number>.scope.
    let cgroup = std::fs::read_to_string(process.join("cgroup")).ok()?;
    cgroup.lines().find_map(|line| {
        line.rsplit('/').find_map(|segment| {
            let scope = segment
                .strip_prefix("app-flatpak-")?
                .strip_suffix(".scope")?;
            let (id, number) = scope.rsplit_once('-')?;
            (!id.is_empty()
                && !number.is_empty()
                && number.bytes().all(|byte| byte.is_ascii_digit()))
            .then(|| id.to_owned())
        })
    })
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

/// Whether `pid` (owned by `uid`) is an unsandboxed process belonging to root
/// or to a user currently owning an active local seat session.
#[must_use]
pub fn allow_seat_peer(pid: u32, uid: u32) -> bool {
    if sandboxed(pid) {
        return false;
    }
    if uid == 0 {
        return true;
    }
    uid_owns_active_seat(
        uid,
        Path::new("/run/systemd/seats"),
        Path::new("/run/systemd/sessions"),
    )
}

fn uid_owns_active_seat(uid: u32, seats_dir: &Path, sessions_dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(seats_dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let Ok(seat) = std::fs::read_to_string(entry.path()) else {
            continue;
        };
        let Some(active) = seat
            .lines()
            .find_map(|line| line.strip_prefix("ACTIVE="))
            .map(str::trim)
            .filter(|id| !id.is_empty() && !id.contains('/'))
        else {
            continue;
        };
        let Ok(session) = std::fs::read_to_string(sessions_dir.join(active)) else {
            continue;
        };
        let session_uid = session
            .lines()
            .find_map(|line| line.strip_prefix("UID="))
            .and_then(|value| value.trim().parse::<u32>().ok());
        let is_user = session
            .lines()
            .find_map(|line| line.strip_prefix("CLASS="))
            .is_none_or(|class| class.trim() == "user");
        if session_uid == Some(uid) && is_user {
            return true;
        }
    }
    false
}

/// The callers asked about, each with whether it left the bus meanwhile:
/// the bus answers and tells of callers leaving over two connections, in
/// either order. Unique names are never used again on a bus.
#[derive(Default)]
pub struct Lookups(HashMap<String, bool>);

impl Lookups {
    pub fn start(&mut self, name: &str) {
        self.0.insert(name.to_owned(), false);
    }

    pub fn left(&mut self, name: &str) {
        if let Some(left) = self.0.get_mut(name) {
            *left = true;
        }
    }

    /// Whether `name` is still on the bus as it is known.
    pub fn end(&mut self, name: &str) -> bool {
        self.0.remove(name) == Some(false)
    }
}

#[cfg(test)]
mod tests {
    use super::{Lookups, app_id_at, sandboxed, sandboxed_at, uid_owns_active_seat};

    #[test]
    fn this_test_is_not_sandboxed_and_a_flatpak_root_is() {
        assert!(!sandboxed(std::process::id()));
        let process = tempfile::tempdir().unwrap();
        std::fs::create_dir(process.path().join("root")).unwrap();
        assert!(!sandboxed_at(process.path()));
        std::fs::write(process.path().join("root/.flatpak-info"), "[Application]\n").unwrap();
        assert!(sandboxed_at(process.path()));
        assert_eq!(app_id_at(process.path()), None);
        std::fs::write(
            process.path().join("root/.flatpak-info"),
            "[Application]\nname=org.example.App\n",
        )
        .unwrap();
        assert_eq!(
            app_id_at(process.path()).as_deref(),
            Some("org.example.App")
        );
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
        assert_eq!(
            app_id_at(process.path()).as_deref(),
            Some("org.example.App")
        );
        assert!(sandboxed_at(&process.path().join("gone")));
        assert_eq!(app_id_at(&process.path().join("gone")), None);
    }

    #[test]
    fn nested_flatpak_cgroup_segments_resolve_app_id() {
        let process = tempfile::tempdir().expect("temp dir");
        let cgroup = process.path().join("cgroup");
        std::fs::write(
            &cgroup,
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/\
             app-flatpak-org.example.App-3625.scope/app\n",
        )
        .expect("write cgroup");
        assert!(sandboxed_at(process.path()));
        assert_eq!(
            app_id_at(process.path()).as_deref(),
            Some("org.example.App")
        );

        std::fs::write(
            &cgroup,
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/\
             app-flatpak-org.example.Deep-42.scope/app/child\n",
        )
        .expect("write deep cgroup");
        assert_eq!(
            app_id_at(process.path()).as_deref(),
            Some("org.example.Deep")
        );

        std::fs::write(
            &cgroup,
            "0::/user.slice/app-flatpak-org.example.Bad-.scope/app\n",
        )
        .expect("write invalid cgroup");
        assert_eq!(app_id_at(process.path()), None);
    }

    #[test]
    fn a_caller_that_leaves_while_asked_about_is_not_kept() {
        let mut lookups = Lookups::default();
        lookups.start(":1.7");
        lookups.left(":1.7");
        assert!(!lookups.end(":1.7"));
        lookups.start(":1.8");
        lookups.left(":1.9");
        assert!(lookups.end(":1.8"));
    }

    #[test]
    fn active_seat_uid_matches_only_active_user_session() {
        let dir = tempfile::tempdir().unwrap();
        let seats = dir.path().join("seats");
        let sessions = dir.path().join("sessions");
        std::fs::create_dir_all(&seats).unwrap();
        std::fs::create_dir_all(&sessions).unwrap();
        std::fs::write(seats.join("seat0"), "IS_SEAT0=1\nACTIVE=2\n").unwrap();
        std::fs::write(sessions.join("2"), "UID=1000\nCLASS=user\nSTATE=active\n").unwrap();
        std::fs::write(sessions.join("3"), "UID=1001\nCLASS=user\nSTATE=online\n").unwrap();
        assert!(uid_owns_active_seat(1000, &seats, &sessions));
        assert!(!uid_owns_active_seat(1001, &seats, &sessions));
        std::fs::write(seats.join("seat0"), "IS_SEAT0=1\nACTIVE=c1\n").unwrap();
        std::fs::write(sessions.join("c1"), "UID=970\nCLASS=greeter\n").unwrap();
        assert!(!uid_owns_active_seat(1000, &seats, &sessions));
        assert!(!uid_owns_active_seat(970, &seats, &sessions));
    }
}
