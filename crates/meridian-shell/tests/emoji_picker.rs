//! The emoji picker, shown on Super+period, and the emoji picked typed into
//! the window in use. The emoji are the toolkit's list, nine to a line: the
//! faces first, a globe the first of the places, and the snowflake among
//! them.

use std::{fs, path::PathBuf, process::Command};

use meridian_testing::{Client, KeyAction, Session, wait_until};

const SHELL: &str = env!("CARGO_BIN_EXE_meridian-shell");
const CARD: [u8; 3] = [0x36, 0x36, 0x3A];
const POINTER: (i32, i32) = (262, 110);
const FIRST: (i32, i32) = (POINTER.0 + 41, POINTER.1 + 129);
const LINE: i32 = 40;
const BAR: (i32, i32) = (POINTER.0 + 21, POINTER.1 + 413);
const BAR_WIDTH: i32 = 360;

fn close_to(pixel: [u8; 3], color: [u8; 3], tolerance: u8) -> bool {
    pixel
        .iter()
        .zip(color)
        .all(|(&channel, wanted)| channel.abs_diff(wanted) <= tolerance)
}

fn yellow([red, green, blue]: [u8; 3]) -> bool {
    red > 0xD0 && green > 0x90 && blue < 0x60
}

struct Picker {
    session: Session,
    _shell: Client,
    typed: PathBuf,
    _terminal: Client,
}

impl Picker {
    fn start() -> Self {
        let session = Session::builder().dark().start();
        let shell = session.client(session.command(SHELL));
        Self::on_bus(session, shell)
    }

    fn on_bus(session: Session, shell: Client) -> Self {
        Self::with_terminal(session, shell, |session, reading| {
            let mut terminal = session.command("foot");
            terminal.args(["--app-id", "terminal", "sh", "-c", reading]);
            terminal
        })
    }

    fn with_terminal(
        session: Session,
        shell: Client,
        terminal: impl FnOnce(&Session, &str) -> Command,
    ) -> Self {
        let bus = session.session_bus();
        let connection = bus.connect();
        wait_until("the shell on the bus", || {
            bus.has_owner(&connection, "org.meridian.Shell")
        });
        let typed = session.directory().join("typed");
        let reading = format!("stty raw -echo; exec cat > {}", typed.display());
        let terminal = session.client(terminal(&session, &reading));
        let compositor = session.compositor();
        compositor.wait_window("terminal");
        wait_until("the terminal reading", || typed.exists());
        compositor.settle();
        Self {
            session,
            _shell: shell,
            typed,
            _terminal: terminal,
        }
    }

    fn open() -> Self {
        let picker = Self::start();
        picker.open_again();
        picker
    }

    fn open_again(&self) {
        let compositor = self.session.compositor();
        compositor.move_pointer(POINTER.0, POINTER.1);
        compositor.chord(&["Super_L", "period"]);
        wait_until("the picker shown", || self.shown());
        compositor.settle();
    }

    /// Whether the card is under the pointer, in its padding.
    fn shown(&self) -> bool {
        let screenshot = self.session.compositor().screenshot();
        close_to(screenshot.pixel(POINTER.0 + 15, POINTER.1 + 210), CARD, 8)
    }

    fn keys(&self, keysyms: &[&str]) {
        let compositor = self.session.compositor();
        for keysym in keysyms {
            compositor.key(keysym, KeyAction::Tap);
        }
        compositor.settle();
    }

    #[track_caller]
    fn wait_typed(&self, emoji: &str) {
        wait_until(&format!("{emoji} typed"), || {
            fs::read(&self.typed).is_ok_and(|typed| typed == emoji.as_bytes())
        });
    }
}

#[test]
fn an_emoji_found_is_typed_with_enter() {
    let picker = Picker::open();
    picker.session.compositor().type_text("snowflake");
    picker.keys(&["Return"]);
    picker.wait_typed("\u{2744}\u{fe0f}");
    wait_until("the picker closed", || !picker.shown());
}

#[test]
fn the_arrows_choose_what_enter_picks() {
    let picker = Picker::open();
    // The second face, the eleventh under it, and the tenth before that.
    picker.keys(&["Right", "Down", "Left", "Return"]);
    picker.wait_typed("\u{1F643}");
}

#[test]
fn an_emoji_clicked_is_typed_into_the_window_in_use() {
    let picker = Picker::open();
    picker
        .session
        .compositor()
        .click(FIRST.0 + 2 * LINE, FIRST.1 + LINE);
    picker.wait_typed("\u{1F609}");
    wait_until("the picker closed", || !picker.shown());
    // The keyboard types its own keys again after.
    picker.session.compositor().type_text("a");
    picker.wait_typed("\u{1F609}a");
}

#[test]
fn an_emoji_is_typed_into_an_x11_window_too() {
    let session = Session::builder().x11().dark().start();
    let shell = session.client(session.command(SHELL));
    let picker = Picker::with_terminal(session, shell, |session, reading| {
        let mut terminal = session.command("xterm");
        terminal.args(["-class", "terminal", "-e", "sh", "-c", reading]);
        terminal
    });
    picker.open_again();
    picker.session.compositor().type_text("snowflake");
    picker.keys(&["Return"]);
    picker.wait_typed("\u{2744}\u{fe0f}");
    // Its own keys type as before.
    picker.session.compositor().type_text("a");
    picker.wait_typed("\u{2744}\u{fe0f}a");
}

#[test]
fn a_group_s_button_goes_to_its_group_from_a_search_too() {
    let picker = Picker::open();
    let compositor = picker.session.compositor();
    // Found emoji fill the top line, with no title above it, leaving the
    // place of the first under a title empty.
    let first_empty = || close_to(compositor.screenshot().pixel(FIRST.0, FIRST.1), CARD, 8);
    compositor.type_text("food");
    wait_until("the search to show what it found", first_empty);
    // The places, the fifth of nine.
    compositor.click(BAR.0 + BAR_WIDTH / 2, BAR.1);
    wait_until("the places shown", || !first_empty());
    compositor.settle();
    compositor.click(FIRST.0, FIRST.1);
    picker.wait_typed("\u{1F30D}");
}

#[test]
fn the_field_is_one_piece_of_glass() {
    let session = Session::builder()
        .dark()
        .setting("org/meridian/appearance", "glass", "true")
        .start();
    let shell = session.client(session.command(SHELL));
    let picker = Picker::on_bus(session, shell);
    let compositor = picker.session.compositor();
    compositor.move_pointer(POINTER.0, POINTER.1);
    // Under the magnifier, and along the same line across where the text
    // begins, below its letters.
    let (beside, y) = (POINTER.0 + 38, POINTER.1 + 54);
    let desktop = compositor.screenshot().pixel(beside, y);
    compositor.chord(&["Super_L", "period"]);
    wait_until("the field shown", || {
        compositor.screenshot().pixel(beside, y) != desktop
    });
    compositor.settle();
    let shot = compositor.screenshot();
    let field = shot.pixel(beside, y);
    for x in POINTER.0 + 56..POINTER.0 + 70 {
        assert!(
            close_to(shot.pixel(x, y), field, 4),
            "a rim of the text's own at {x}: {:?} in {field:?}",
            shot.pixel(x, y)
        );
    }
}

#[test]
fn escape_closes_it() {
    let picker = Picker::open();
    picker.keys(&["Escape"]);
    wait_until("the picker closed", || !picker.shown());
}

#[test]
fn its_keys_again_close_it() {
    let picker = Picker::open();
    picker.session.compositor().chord(&["Super_L", "period"]);
    wait_until("the picker closed", || !picker.shown());
}

#[test]
fn it_opens_at_the_pointer_not_its_corner_first() {
    let picker = Picker::start();
    let compositor = picker.session.compositor();
    let pointer = (500, 150);
    compositor.move_pointer(pointer.0, pointer.1);
    compositor.chord(&["Super_L", "period"]);
    let mut first = None;
    wait_until("the card shown", || {
        let screenshot = compositor.screenshot();
        // Each inside the card where it is, and outside where it is not.
        let corner = close_to(screenshot.pixel(40, 300), CARD, 8);
        let at_pointer = close_to(screenshot.pixel(pointer.0 + 15, pointer.1 + 300), CARD, 8);
        first = (corner || at_pointer).then_some(at_pointer);
        first.is_some()
    });
    assert_eq!(first, Some(true), "first shown in the top left corner");
}

#[test]
fn it_opens_filled_in_rather_than_filling_in_as_it_shows() {
    let session = Session::builder()
        .dark()
        .setting("org/gnome/desktop/interface", "enable-animations", "true")
        .start();
    let shell = session.client(session.command(SHELL));
    let picker = Picker::on_bus(session, shell);
    let compositor = picker.session.compositor();
    compositor.move_pointer(POINTER.0, POINTER.1);
    compositor.chord(&["Super_L", "period"]);
    let mut frames = 0;
    let mut empty = 0;
    wait_until("the picker shown a while", || {
        let screenshot = compositor.screenshot();
        // In the card's padding, as in Picker::shown.
        if close_to(screenshot.pixel(POINTER.0 + 15, POINTER.1 + 210), CARD, 8) {
            frames += 1;
            let faces = (0..LINE)
                .flat_map(|dx| (-12..12).map(move |dy| (dx, dy)))
                .filter(|&(dx, dy)| yellow(screenshot.pixel(FIRST.0 - LINE / 2 + dx, FIRST.1 + dy)))
                .count();
            empty += usize::from(faces < 20);
        }
        frames >= 10
    });
    assert_eq!(
        empty, 0,
        "{empty} of {frames} frames without the first face"
    );
}

#[test]
fn the_emoji_picked_last_are_there_from_the_first_frame() {
    let picker = Picker::open();
    let compositor = picker.session.compositor();
    compositor.type_text("snowflake");
    picker.keys(&["Return"]);
    wait_until("the picker closed", || !picker.shown());
    compositor.chord(&["Super_L", "period"]);
    // The card comes in before what is on it: the first frame with an
    // emoji first under the first title has to have the snowflake's white
    // and blue, even partially faded, instead of a face's yellow.
    let mut first = None;
    wait_until("the list shown again", || {
        let screenshot = compositor.screenshot();
        let drawn: Vec<[u8; 3]> = (-8..=8)
            .flat_map(|dx| (-8..=8).map(move |dy| (dx, dy)))
            .map(|(dx, dy)| screenshot.pixel(FIRST.0 + dx, FIRST.1 + dy))
            .filter(|pixel| {
                !close_to(*pixel, CARD, 24) && pixel.iter().any(|&channel| channel > 0x60)
            })
            .collect();
        if drawn.is_empty() {
            return false;
        }
        first = Some(drawn.iter().all(|&pixel| !yellow(pixel)));
        true
    });
    assert_eq!(first, Some(true), "the faces came before the snowflake");
}
