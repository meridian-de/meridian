//! The theme of GTK 3 apps in the variant of the style in use.

#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

use meridian_testing::{Client, Session, wait_until};

const SHELL: &str = env!("CARGO_BIN_EXE_meridian-shell");
const INTERFACE: &str = "org.gnome.desktop.interface";

struct Shell {
    session: Session,
    _shell: Client,
}

impl Shell {
    fn start(themes: &[&str]) -> Self {
        let session = Session::builder().start();
        for theme in themes {
            let folder = session
                .directory()
                .join("data/themes")
                .join(theme)
                .join("gtk-3.0");
            std::fs::create_dir_all(folder).unwrap();
        }
        let shell = session.client(session.command(SHELL));
        Self {
            session,
            _shell: shell,
        }
    }

    fn get(&self, key: &str) -> String {
        let mut command = self.session.command("gsettings");
        command.args(["get", INTERFACE, key]);
        let output = command.output().unwrap();
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    fn set(&self, key: &str, value: &str) {
        let mut command = self.session.command("gsettings");
        command.args(["set", INTERFACE, key, value]);
        assert!(command.status().unwrap().success());
    }

    #[track_caller]
    fn wait_theme(&self, value: &str) {
        wait_until(&format!("the GTK 3 theme to be {value}"), || {
            self.get("gtk-theme") == value
        });
    }
}

#[test]
fn a_theme_with_a_dark_variant_follows_the_style() {
    let shell = Shell::start(&["paper", "paper-dark"]);
    shell.set("gtk-theme", "'paper'");
    shell.set("color-scheme", "'prefer-dark'");
    shell.wait_theme("'paper-dark'");
    shell.set("color-scheme", "'default'");
    shell.wait_theme("'paper'");
    shell.set("color-scheme", "'prefer-dark'");
    shell.wait_theme("'paper-dark'");
    shell.set("gtk-theme", "'Adwaita'");
    shell.wait_theme("'Adwaita-dark'");
}

#[test]
fn a_theme_without_a_dark_variant_is_left_as_it_is() {
    let shell = Shell::start(&["plain"]);
    shell.set("gtk-theme", "'plain'");
    shell.set("color-scheme", "'prefer-dark'");
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert_eq!(shell.get("gtk-theme"), "'plain'");
}
