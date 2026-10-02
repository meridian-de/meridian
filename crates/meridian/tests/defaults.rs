//! What opens folders in a Meridian session: the desktop-specific defaults
//! shipped in data/, as `GLib` reads them, with the user's own choice above.

#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

use std::{fs, path::Path, process::Command};

const SPIRAL: &str = "io.github.sachesi.spiral.desktop";
const OTHER: &str = "org.example.Other.desktop";

fn entry(directory: &Path, id: &str) {
    fs::write(
        directory.join(id),
        "[Desktop Entry]\nType=Application\nName=Files\nExec=true %U\nMimeType=inode/directory;\n",
    )
    .expect("an entry written");
}

struct Desktop {
    directory: tempfile::TempDir,
}

impl Desktop {
    fn with(installed: &[&str]) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let applications = directory.path().join("share/applications");
        fs::create_dir_all(&applications).unwrap();
        fs::create_dir_all(directory.path().join("config")).unwrap();
        for id in installed {
            entry(&applications, id);
        }
        fs::write(
            applications.join("mimeapps.list"),
            format!("[Default Applications]\ninode/directory={OTHER};\n"),
        )
        .unwrap();
        fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/meridian-mimeapps.list"),
            applications.join("meridian-mimeapps.list"),
        )
        .unwrap();
        Self { directory }
    }

    fn opened_by_gio(&self, desktop: &str) -> Option<String> {
        let root = self.directory.path();
        let marker = root.join("marker");
        let script = root.join("record.sh");
        fs::write(
            &script,
            format!("#!/bin/sh\necho \"$1\" >> {}\n", marker.display()),
        )
        .unwrap();
        fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        fs::write(
            root.join("share/applications").join(SPIRAL),
            format!(
                "[Desktop Entry]\nType=Application\nName=Files\nMimeType=inode/directory;\n\
                 Exec={} %u\n",
                script.display()
            ),
        )
        .unwrap();
        self.gio(desktop).arg("open").arg(root).status().unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            if let Ok(text) = fs::read_to_string(&marker) {
                return Some(text.trim().to_owned());
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        None
    }

    fn gio(&self, desktop: &str) -> Command {
        let root = self.directory.path();
        let mut command = Command::new("gio");
        command
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("XDG_CURRENT_DESKTOP", desktop)
            .env("XDG_CONFIG_HOME", root.join("config"))
            .env("XDG_CONFIG_DIRS", root.join("nowhere"))
            .env("XDG_DATA_HOME", root.join("data"))
            .env("XDG_DATA_DIRS", root.join("share"))
            .env("HOME", root);
        command
    }

    fn user_chooses(&self, id: &str) {
        fs::write(
            self.directory.path().join("config/mimeapps.list"),
            format!("[Default Applications]\ninode/directory={id};\n"),
        )
        .unwrap();
    }

    fn folders_in(&self, desktop: &str) -> String {
        let output = self
            .gio(desktop)
            .args(["mime", "inode/directory"])
            .output()
            .expect("gio runs");
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .find_map(|line| line.strip_prefix("Default application for “inode/directory”: "))
            .unwrap_or_default()
            .to_owned()
    }
}

#[test]
fn spiral_opens_folders_in_a_meridian_session() {
    let desktop = Desktop::with(&[SPIRAL, OTHER]);
    assert_eq!(desktop.folders_in("meridian"), SPIRAL);
}

#[test]
fn elsewhere_the_system_default_stays() {
    let desktop = Desktop::with(&[SPIRAL, OTHER]);
    assert_eq!(desktop.folders_in("other"), OTHER);
}

#[test]
fn without_spiral_installed_the_next_handler_opens_folders() {
    let desktop = Desktop::with(&[OTHER]);
    assert_eq!(desktop.folders_in("meridian"), OTHER);
}

#[test]
fn a_users_own_choice_wins() {
    let desktop = Desktop::with(&[SPIRAL, OTHER]);
    desktop.user_chooses(OTHER);
    assert_eq!(desktop.folders_in("meridian"), OTHER);
}

#[test]
fn a_folder_opened_from_a_session_goes_to_spiral() {
    let desktop = Desktop::with(&[SPIRAL, OTHER]);
    let opened = desktop.opened_by_gio("meridian").expect("Spiral started");
    assert!(
        opened.starts_with("file://") || opened.starts_with('/'),
        "{opened}"
    );
}
