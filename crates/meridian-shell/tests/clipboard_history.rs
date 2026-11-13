//! The clipboard history, shown on Super+V, and what choosing in it puts
//! back on the clipboard.

use glib::variant::ToVariant;
use meridian_testing::{Client, Copier, KeyAction, Locker, Locking, Session, wait_until};

const SHELL: &str = env!("CARGO_BIN_EXE_meridian-shell");
const CARD: [u8; 3] = [0x36, 0x36, 0x3A];
/// Where the pointer is as the history opens, and so the top left of its
/// card.
const POINTER: (i32, i32) = (240, 250);

fn close_to(pixel: [u8; 3], color: [u8; 3], tolerance: u8) -> bool {
    pixel
        .iter()
        .zip(color)
        .all(|(&channel, wanted)| channel.abs_diff(wanted) <= tolerance)
}

struct History {
    session: Session,
    copier: Copier,
    shell: Client,
}

impl History {
    fn start() -> Self {
        let session = Session::builder().dark().start();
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
            shell,
        }
    }

    fn copy(&self, text: &str) {
        self.copier.copy(text);
        self.copier.wait_read(text);
        wait_until(&format!("{text:?} kept"), || {
            entries(&self.session).first().map(String::as_str) == Some(text)
        });
    }

    /// Whether the card is under the pointer, in its padding.
    fn shown(&self) -> bool {
        self.shown_at(POINTER)
    }

    /// Whether the card's top left is at `corner`, by its padding.
    fn shown_at(&self, corner: (i32, i32)) -> bool {
        let screenshot = self.session.compositor().screenshot();
        close_to(screenshot.pixel(corner.0 + 15, corner.1 + 70), CARD, 8)
    }

    fn open(&self) {
        self.session.compositor().move_pointer(POINTER.0, POINTER.1);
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

    fn set_history(&self, on: bool) {
        let mut command = self.session.command("gsettings");
        command.args([
            "set",
            "org.meridian.behaviour",
            "clipboard-history",
            if on { "true" } else { "false" },
        ]);
        assert!(command.status().expect("gsettings runs").success());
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

fn entries(session: &Session) -> Vec<String> {
    let keyboard = session.session_bus().connect();
    // Allowed to be taken over, and taking it over: one asking before may
    // not have let go yet.
    keyboard
        .call_sync(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "RequestName",
            Some(&("org.meridian.Keyboard", 3_u32).to_variant()),
            Some(glib::VariantTy::new("(u)").expect("a type")),
            gio::DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
        )
        .expect("the keyboard's name");
    read_entries(&keyboard).expect("the entries")
}

fn read_entries(connection: &gio::DBusConnection) -> Result<Vec<String>, glib::Error> {
    Ok(connection
        .call_sync(
            Some("org.meridian.Shell"),
            "/org/meridian/Shell/ClipboardHistory",
            "org.meridian.ClipboardHistory",
            "Entries",
            None,
            Some(glib::VariantTy::new("(as)").expect("a type")),
            gio::DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
        )?
        .get::<(Vec<String>,)>()
        .expect("a list")
        .0)
}

#[test]
fn only_the_on_screen_keyboard_is_told_what_was_copied() {
    let history = History::start();
    history.copy("secret");
    let stranger = history.session.session_bus().connect();
    let refused = read_entries(&stranger).expect_err("a stranger was told");
    assert!(refused.matches(gio::DBusError::AccessDenied), "{refused}");
    assert_eq!(entries(&history.session), ["secret"]);
}

#[test]
fn a_copy_never_written_whole_is_given_up_at_the_next() {
    let history = History::start();
    history.copy("first");
    let fds = format!("/proc/{}/fd", history.shell.id());
    let pipes = || {
        std::fs::read_dir(&fds)
            .expect("the shell's files")
            .flatten()
            .filter(|fd| {
                std::fs::read_link(fd.path())
                    .is_ok_and(|to| to.to_string_lossy().starts_with("pipe:"))
            })
            .count()
    };
    let before = pipes();
    for at in 0..20 {
        let text = format!("unended {at}");
        history.copier.copy_unended(&text);
        history.copier.wait_read(&text);
    }
    history.copy("last");
    assert_eq!(
        entries(&history.session).first().map(String::as_str),
        Some("last")
    );
    let after = pipes();
    assert!(
        after <= before + 1,
        "{before} pipes open before, {after} after"
    );
}

#[test]
fn what_was_copied_is_read_over_d_bus_newest_first_but_not_while_locked() {
    let history = History::start();
    history.copy("first");
    history.copy("second");
    assert_eq!(entries(&history.session), ["second", "first"]);
    let locker = Locker::lock(history.session.compositor(), 0x00_00_00);
    locker.wait_for(Locking::Locked);
    wait_until("nothing told while locked", || {
        entries(&history.session).is_empty()
    });
    locker.unlock();
    wait_until("told again once unlocked", || {
        entries(&history.session).len() == 2
    });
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
fn another_card_s_shortcut_leaves_it_open_and_its_own_closes_it() {
    let history = History::start();
    history.copy("something");
    history.open();
    let compositor = history.session.compositor();
    compositor.chord(&["Super_L", "period"]);
    std::thread::sleep(std::time::Duration::from_millis(500));
    compositor.settle();
    assert!(history.shown(), "closed for the emoji picker");
    compositor.chord(&["Super_L", "v"]);
    wait_until("the history closed", || !history.shown());
}

#[test]
fn it_opens_with_a_corner_at_the_pointer_away_from_the_edges() {
    let history = History::start();
    history.copy("something");
    let compositor = history.session.compositor();
    let (x, y) = (900, 600);
    compositor.move_pointer(x, y);
    compositor.chord(&["Super_L", "v"]);
    let screenshot = || compositor.screenshot();
    // In the card's padding, clear of its rows and its round corners.
    wait_until("the card's bottom right at the pointer", || {
        let shot = screenshot();
        close_to(shot.pixel(x - 14, y - 50), CARD, 8)
            && !close_to(shot.pixel(x + 4, y - 60), CARD, 8)
            && !close_to(shot.pixel(x - 60, y + 4), CARD, 8)
    });
    compositor.chord(&["Super_L", "v"]);
    wait_until("the history closed", || !history.shown());
    let (x, y) = (200, 150);
    compositor.move_pointer(x, y);
    compositor.chord(&["Super_L", "v"]);
    wait_until("the card's top left at the pointer", || {
        let shot = screenshot();
        close_to(shot.pixel(x + 14, y + 50), CARD, 8)
            && !close_to(shot.pixel(x - 4, y + 60), CARD, 8)
            && !close_to(shot.pixel(x + 60, y - 4), CARD, 8)
    });
}

#[test]
fn an_entry_that_is_a_colour_has_a_dot_of_it_at_the_right() {
    let history = History::start();
    history.copy("plain");
    history.copy("#00ff00");
    history.copy("rgb(0, 0, 255)");
    history.open();
    let compositor = history.session.compositor();
    // At the right end of each row, a row under the other.
    let (x, y) = POINTER;
    let dots = || {
        let shot = compositor.screenshot();
        [0, 1, 2].map(|row| shot.pixel(x + 439, y + 76 + row * 41))
    };
    let shown = |[blue, green, plain]: [[u8; 3]; 3]| {
        close_to(blue, [0, 0, 0xFF], 8)
            && close_to(green, [0, 0xFF, 0], 8)
            && close_to(plain, CARD, 8)
    };
    let mut seen = dots();
    let deadline = std::time::Instant::now() + meridian_testing::PATIENCE;
    while !shown(seen) && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(50));
        seen = dots();
    }
    assert!(shown(seen), "{seen:?}");
}

#[test]
fn with_the_history_off_nothing_copied_is_read_or_kept() {
    let history = History::start();
    history.copy("before");
    history.set_history(false);
    wait_until("what was kept forgotten", || {
        entries(&history.session).is_empty()
    });
    history.copier.copy("while off");
    let compositor = history.session.compositor();
    compositor.move_pointer(POINTER.0, POINTER.1);
    compositor.chord(&["Super_L", "v"]);
    std::thread::sleep(std::time::Duration::from_millis(500));
    compositor.settle();
    assert!(!history.shown(), "opened while off");

    history.set_history(true);
    history.open();
    history.keys(&["Escape"]);
    wait_until("the history closed", || !history.shown());
    history.copy("after");
    assert_eq!(entries(&history.session), ["after"]);
    assert!(!history.copier.read().iter().any(|read| read == "while off"));
}
