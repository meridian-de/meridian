//! The cursor theme of the style in use.

#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

use meridian_testing::{Client, Session, wait_until};

const SHELL: &str = env!("CARGO_BIN_EXE_meridian-shell");
const INTERFACE: &str = "org.gnome.desktop.interface";
const APPEARANCE: &str = "org.meridian.appearance";

struct Shell {
    session: Session,
    _shell: Client,
}

impl Shell {
    fn start() -> Self {
        let session = Session::builder().start();
        let shell = session.client(session.command(SHELL));
        Self {
            session,
            _shell: shell,
        }
    }

    fn get(&self, schema: &str, key: &str) -> String {
        let mut command = self.session.command("gsettings");
        command.args(["get", schema, key]);
        let output = command.output().unwrap();
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    fn set(&self, schema: &str, key: &str, value: &str) {
        let mut command = self.session.command("gsettings");
        command.args(["set", schema, key, value]);
        assert!(command.status().unwrap().success());
    }

    #[track_caller]
    fn wait_value(&self, schema: &str, key: &str, value: &str) {
        wait_until(&format!("{schema} {key} to be {value}"), || {
            self.get(schema, key) == value
        });
    }
}

#[test]
fn the_cursor_follows_the_style_once_both_are_chosen() {
    let shell = Shell::start();
    shell.set(INTERFACE, "cursor-theme", "'mine'");
    shell.set(APPEARANCE, "cursor-theme-dark", "'night'");
    // One alone is not followed.
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert_eq!(shell.get(INTERFACE, "cursor-theme"), "'mine'");
    shell.set(APPEARANCE, "cursor-theme-light", "'day'");
    shell.wait_value(INTERFACE, "cursor-theme", "'day'");
    shell.set(INTERFACE, "color-scheme", "'prefer-dark'");
    shell.wait_value(INTERFACE, "cursor-theme", "'night'");
    shell.set(INTERFACE, "color-scheme", "'default'");
    shell.wait_value(INTERFACE, "cursor-theme", "'day'");
}
