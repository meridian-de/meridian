//! The session's settings, through a keyfile as `GSettings` keeps them.

mod support;

use std::{
    fmt::Write,
    path::{Path, PathBuf},
};

use meridian::{config::SettingsSource, control::KeyAction};
use tempfile::TempDir;

use support::{Heard, Session, Solid, compiled_schemas, wait_until};

const TITLEBAR: i32 = 46;
const KEY_Y: u32 = 21;

struct Keyfile {
    _directory: TempDir,
    path: PathBuf,
}

impl Keyfile {
    fn new(groups: &[(&str, &[(&str, &str)])]) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("keyfile");
        let keyfile = Self {
            _directory: directory,
            path,
        };
        keyfile.write(groups);
        keyfile
    }

    fn write(&self, groups: &[(&str, &[(&str, &str)])]) {
        const BACKGROUND: &str = "org/gnome/desktop/background";
        let background: (&str, &[(&str, &str)]) = (BACKGROUND, &[("primary-color", "'#d0d0d0'")]);
        let named = groups.iter().any(|(group, _)| *group == BACKGROUND);
        let mut text = String::new();
        for (group, keys) in groups.iter().chain((!named).then_some(&background)) {
            writeln!(text, "[{group}]").unwrap();
            for (key, value) in *keys {
                writeln!(text, "{key}={value}").unwrap();
            }
        }
        let written = self.path.with_extension("new");
        std::fs::write(&written, text).unwrap();
        std::fs::rename(written, &self.path).unwrap();
    }

    fn session(&self) -> Session {
        let file = self.path.clone();
        Session::configured(|config| {
            config.settings = SettingsSource::Keyfile {
                file,
                schemas: compiled_schemas(),
            };
        })
    }
}

fn gone(session: &Session, id: meridian::WindowId) -> bool {
    session.windows().iter().all(|window| window.id != id)
}

#[test]
fn the_background_is_the_session_s_colour() {
    let keyfile = Keyfile::new(&[(
        "org/gnome/desktop/background",
        &[("primary-color", "'#305070'")],
    )]);
    let session = keyfile.session();
    wait_until(
        || session.screenshot().pixel(10, 10) == [0x30, 0x50, 0x70],
        "the background colour",
    );
}

#[test]
fn the_titlebar_buttons_follow_the_setting() {
    const WM: &str = "org/gnome/desktop/wm/preferences";
    let keyfile = Keyfile::new(&[(WM, &[("button-layout", "'close,minimize,maximize:'")])]);
    let session = keyfile.session();
    let (_client, window) = session.open_window(Solid::new("solid", 0xFF0000).size(300, 200));
    // The second slot from the left: minimize.
    let slot = (window.x + 6 + 17 + 37, window.y + TITLEBAR / 2);
    let before = session.screenshot().pixel(slot.0, slot.1);

    keyfile.write(&[(WM, &[("button-layout", "':close'")])]);
    wait_until(
        || session.screenshot().pixel(slot.0, slot.1) != before,
        "the titlebar changing",
    );
    session.click(slot.0, slot.1);
    session.settle();
    assert!(!session.window(window.id).minimized);
    session.click(window.x + window.width - 6 - 17, slot.1);
    wait_until(|| gone(&session, window.id), "the close button closing");
}

#[test]
fn shortcuts_come_from_the_session() {
    let keyfile = Keyfile::new(&[(
        "org/gnome/desktop/wm/keybindings",
        &[("close", "['<Super>q']")],
    )]);
    let session = keyfile.session();
    let (client, window) = session.open_window(Solid::new("solid", 0xFF0000).with_input());
    session.chord(&["Alt_L", "F4"]);
    session.type_text("x");
    client
        .heard()
        .wait_for("x", |heard| *heard == Heard::Text("x".to_owned()));
    assert!(!gone(&session, window.id));
    session.chord(&["Super_L", "q"]);
    wait_until(|| gone(&session, window.id), "Super+Q closing the window");
}

#[test]
fn a_custom_shortcut_from_the_session_runs_its_command() {
    let directory = tempfile::tempdir().unwrap();
    let ran = directory.path().join("ran");
    let shortcuts = format!("[('Probe', 'touch {}', '<Super>b')]", ran.display());
    let keyfile = Keyfile::new(&[(
        "org/meridian/keybindings",
        &[("custom-shortcuts", shortcuts.as_str())],
    )]);
    let session = keyfile.session();
    session.chord(&["Super_L", "b"]);
    wait_until(|| Path::new(&ran).exists(), "the command running");
}

#[test]
fn the_keyboard_follows_the_session() {
    const SOURCES: &str = "org/gnome/desktop/input-sources";
    const KEYBOARD: &str = "org/gnome/desktop/peripherals/keyboard";
    let keyfile = Keyfile::new(&[(SOURCES, &[("sources", "[('xkb', 'de')]")])]);
    let session = keyfile.session();
    let (client, _) = session.open_window(Solid::new("probe", 0xFF0000).with_input());
    let heard = client.heard();
    heard.wait_for("the keyboard", |heard| *heard == Heard::Focus(true));
    let mark = heard.mark();
    session.key("z", KeyAction::Tap);
    heard.wait_since(mark, "z where the German layout has it", |heard| {
        *heard
            == Heard::Key {
                code: KEY_Y,
                pressed: true,
            }
    });

    keyfile.write(&[
        (SOURCES, &[("sources", "[('xkb', 'de')]")]),
        (
            KEYBOARD,
            &[("repeat-interval", "uint32 50"), ("delay", "uint32 300")],
        ),
    ]);
    heard.wait_for("the repeat from the session", |heard| {
        *heard
            == Heard::Repeat {
                rate: 20,
                delay: 300,
            }
    });
}
