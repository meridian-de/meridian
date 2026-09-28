//! The clipboard history, shown on Super+V, and what choosing in it puts
//! back on the clipboard.

use meridian_testing::{Client, Copier, KeyAction, Session, wait_until};

const SHELL: &str = env!("CARGO_BIN_EXE_meridian-shell");
const CARD: [u8; 3] = [0x36, 0x36, 0x3A];

fn close_to(pixel: [u8; 3], color: [u8; 3], tolerance: u8) -> bool {
    pixel
        .iter()
        .zip(color)
        .all(|(&channel, wanted)| channel.abs_diff(wanted) <= tolerance)
}

struct History {
    session: Session,
    copier: Copier,
    _shell: Client,
}

impl History {
    fn start() -> Self {
        let session = Session::start();
        let shell = session.client(session.command(SHELL));
        let bus = session.session_bus();
        let connection = bus.connect();
        wait_until("the shell on the bus", || {
            bus.has_owner(&connection, "org.meridian.Shell")
        });
        let copier = Copier::new(session.compositor());
        Self {
            session,
            copier,
            _shell: shell,
        }
    }

    fn copy(&self, text: &str) {
        self.copier.copy(text);
        self.copier.wait_read(text);
    }

    /// Whether the card is in the middle of the display, in its padding.
    fn shown(&self) -> bool {
        let screenshot = self.session.compositor().screenshot();
        let (width, height) = (
            i32::try_from(screenshot.width).unwrap(),
            i32::try_from(screenshot.height).unwrap(),
        );
        close_to(screenshot.pixel(width / 2 - 225, height / 2), CARD, 8)
    }

    fn open(&self) {
        self.session.compositor().chord(&["Super_L", "v"]);
        wait_until("the history shown", || self.shown());
        self.session.compositor().settle();
    }

    fn keys(&self, keysyms: &[&str]) {
        let compositor = self.session.compositor();
        for keysym in keysyms {
            compositor.key(keysym, KeyAction::Tap);
        }
        compositor.settle();
    }

    #[track_caller]
    fn wait_pasted(&self, text: &str) {
        wait_until(&format!("{text:?} on the clipboard"), || {
            let mut paste = self.session.command("wl-paste");
            paste.arg("--no-newline");
            paste
                .output()
                .is_ok_and(|pasted| pasted.stdout == text.as_bytes())
        });
    }
}

#[test]
fn text_copied_before_is_put_back_on_the_clipboard() {
    let history = History::start();
    history.copy("first");
    history.copy("second");
    history.open();
    history.keys(&["Down", "Return"]);
    history.wait_pasted("first");
    wait_until("the history closed", || !history.shown());
}

#[test]
fn a_password_is_not_kept() {
    let history = History::start();
    history.copy("older");
    history.copier.copy_password("hunter2");
    history.open();
    history.keys(&["Return"]);
    history.wait_pasted("older");
    assert!(!history.copier.read().iter().any(|read| read == "hunter2"));
}

#[test]
fn delete_forgets_an_entry() {
    let history = History::start();
    history.copy("kept");
    history.copy("forgotten");
    history.copy("newest");
    history.open();
    history.keys(&["Down", "Delete", "Return"]);
    history.wait_pasted("kept");
}

#[test]
fn escape_closes_it() {
    let history = History::start();
    history.copy("something");
    history.open();
    history.keys(&["Escape"]);
    wait_until("the history closed", || !history.shown());
}

#[test]
fn the_emoji_picker_opening_closes_it() {
    let history = History::start();
    history.copy("something");
    history.open();
    history.session.compositor().chord(&["Super_L", "period"]);
    wait_until("the history closed", || !history.shown());
}
