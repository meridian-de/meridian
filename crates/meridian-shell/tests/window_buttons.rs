//! No window buttons while a Mobile display is alone, the layout chosen
//! kept aside and put back after.

#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

use meridian_config::groups::Mobile;
use meridian_testing::{Client, Session, SessionBuilder};

const SHELL: &str = env!("CARGO_BIN_EXE_meridian-shell");
const WM: (&str, &str) = ("org.gnome.desktop.wm.preferences", "button-layout");
const CHOSEN: &str = "appmenu:minimize,maximize,close";

struct Shell {
    session: Session,
    _shell: Client,
}

impl Shell {
    fn start(builder: SessionBuilder) -> Self {
        let session = builder.start();
        let shell = session.client(session.command(SHELL));
        Self {
            session,
            _shell: shell,
        }
    }

    fn get(&self, (schema, key): (&str, &str)) -> String {
        let mut command = self.session.command("gsettings");
        command.args(["get", schema, key]);
        let output = command.output().unwrap();
        let text = String::from_utf8_lossy(&output.stdout);
        text.trim().trim_matches('\'').to_owned()
    }

    fn kept(&self) -> String {
        self.session.config().get::<Mobile>().kept_button_layout
    }

    fn set(&self, (schema, key): (&str, &str), value: &str) {
        let mut command = self.session.command("gsettings");
        command.args(["set", schema, key, value]);
        assert!(command.status().unwrap().success());
    }

    #[track_caller]
    fn wait_buttons(&self, layout: &str, kept: &str) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let held = (self.get(WM), self.kept());
            if held == (layout.to_owned(), kept.to_owned()) {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the buttons {}, {} kept aside, not {layout}, {kept}",
                held.0,
                held.1
            );
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
}

#[test]
fn a_mobile_display_alone_has_windows_without_buttons_until_it_is_left() {
    let shell = Shell::start(
        Session::builder()
            .setting("org/meridian/behaviour", "device-type", "'phone'")
            .setting(
                "org/gnome/desktop/wm/preferences",
                "button-layout",
                &format!("'{CHOSEN}'"),
            ),
    );
    shell.wait_buttons(":", CHOSEN);

    shell.set(WM, "'close,minimize:appmenu'");
    shell.wait_buttons(":", "close,minimize:appmenu");

    shell.set(("org.meridian.behaviour", "device-type"), "'desktop'");
    shell.wait_buttons("close,minimize:appmenu", "");
}

#[test]
fn buttons_kept_aside_by_a_shell_that_ended_are_put_back() {
    let shell = Shell::start(
        Session::builder()
            .setting("org/gnome/desktop/wm/preferences", "button-layout", "':'")
            .config::<Mobile>(|mobile| mobile.kept_button_layout = CHOSEN.to_owned()),
    );
    shell.wait_buttons(CHOSEN, "");
}

#[test]
fn without_a_mobile_display_the_buttons_are_left_as_set() {
    let shell = Shell::start(Session::builder().setting(
        "org/gnome/desktop/wm/preferences",
        "button-layout",
        &format!("'{CHOSEN}'"),
    ));
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert_eq!(
        (shell.get(WM), shell.kept()),
        (CHOSEN.to_owned(), String::new())
    );
}
