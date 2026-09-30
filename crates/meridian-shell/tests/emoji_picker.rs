//! The emoji picker, shown on Super+period, and the emoji picked put on the
//! clipboard. Searched for an emoji that fonts other than emoji ones draw,
//! as the picker leaves out what no font has.

use meridian_testing::{Client, KeyAction, Session, wait_until};

const SHELL: &str = env!("CARGO_BIN_EXE_meridian-shell");
const CARD: [u8; 3] = [0x36, 0x36, 0x3A];
const POINTER: (i32, i32) = (262, 110);

fn close_to(pixel: [u8; 3], color: [u8; 3], tolerance: u8) -> bool {
    pixel
        .iter()
        .zip(color)
        .all(|(&channel, wanted)| channel.abs_diff(wanted) <= tolerance)
}

struct Picker {
    session: Session,
    _shell: Client,
}

impl Picker {
    fn open() -> Self {
        let session = Session::start();
        let shell = session.client(session.command(SHELL));
        let bus = session.session_bus();
        let connection = bus.connect();
        wait_until("the shell on the bus", || {
            bus.has_owner(&connection, "org.meridian.Shell")
        });
        let picker = Self {
            session,
            _shell: shell,
        };
        let compositor = picker.session.compositor();
        compositor.move_pointer(POINTER.0, POINTER.1);
        compositor.chord(&["Super_L", "period"]);
        wait_until("the picker shown", || picker.shown());
        picker.session.compositor().settle();
        picker
    }

    /// Whether the card is under the pointer, in its padding.
    fn shown(&self) -> bool {
        let screenshot = self.session.compositor().screenshot();
        close_to(screenshot.pixel(POINTER.0 + 23, POINTER.1 + 210), CARD, 8)
    }
}

#[test]
fn an_emoji_found_is_copied_with_enter() {
    let picker = Picker::open();
    let compositor = picker.session.compositor();
    compositor.type_text("snowflake");
    compositor.settle();
    compositor.key("Return", KeyAction::Tap);
    wait_until("the snowflake on the clipboard", || {
        let mut paste = picker.session.command("wl-paste");
        paste.arg("--no-newline");
        paste
            .output()
            .is_ok_and(|pasted| pasted.stdout == "\u{2744}\u{fe0f}".as_bytes())
    });
    wait_until("the picker closed", || !picker.shown());
}

#[test]
fn escape_closes_it() {
    let picker = Picker::open();
    picker.session.compositor().key("Escape", KeyAction::Tap);
    wait_until("the picker closed", || !picker.shown());
}

#[test]
fn it_opens_at_the_pointer_not_its_corner_first() {
    let session = Session::start();
    let _shell = session.client(session.command(SHELL));
    let bus = session.session_bus();
    let connection = bus.connect();
    wait_until("the shell on the bus", || {
        bus.has_owner(&connection, "org.meridian.Shell")
    });
    let compositor = session.compositor();
    compositor.settle();
    let pointer = (500, 150);
    compositor.move_pointer(pointer.0, pointer.1);
    compositor.chord(&["Super_L", "period"]);
    let mut first = None;
    wait_until("the card shown", || {
        let screenshot = compositor.screenshot();
        // Each inside the card where it is, and outside where it is not.
        let corner = close_to(screenshot.pixel(40, 300), CARD, 8);
        let at_pointer = close_to(screenshot.pixel(pointer.0 + 23, pointer.1 + 300), CARD, 8);
        first = (corner || at_pointer).then_some(at_pointer);
        first.is_some()
    });
    assert_eq!(first, Some(true), "first shown in the top left corner");
}

#[test]
fn it_opens_filled_in_rather_than_filling_in_as_it_shows() {
    // Left of the ring of the magnifier of "No Results Found", in the
    // middle of the card.
    const NOTHING_FOUND: (i32, i32) = (440, 310);
    let session = Session::builder()
        .setting("org/gnome/desktop/interface", "enable-animations", "true")
        .start();
    let _shell = session.client(session.command(SHELL));
    let bus = session.session_bus();
    let connection = bus.connect();
    wait_until("the shell on the bus", || {
        bus.has_owner(&connection, "org.meridian.Shell")
    });
    let compositor = session.compositor();
    compositor.settle();
    compositor.move_pointer(POINTER.0, POINTER.1);
    compositor.chord(&["Super_L", "period"]);
    let mut frames = 0;
    let mut empty = 0;
    wait_until("the picker shown a while", || {
        let screenshot = compositor.screenshot();
        // In the card's padding, as in Picker::shown.
        if close_to(screenshot.pixel(285, 320), CARD, 8) {
            frames += 1;
            let gray = |[red, green, blue]: [u8; 3]| {
                red > 0x60 && red.abs_diff(green) < 6 && green.abs_diff(blue) < 6
            };
            empty += usize::from(
                (0..30).any(|dx| gray(screenshot.pixel(NOTHING_FOUND.0 + dx, NOTHING_FOUND.1))),
            );
        }
        frames >= 10
    });
    assert_eq!(empty, 0, "{empty} of {frames} frames found nothing");
}

#[test]
fn the_emoji_picked_last_are_there_from_the_first_frame() {
    // Top left in the list, over the categories, while the search is empty.
    const RECENT: (i32, i32) = (318, 199);
    let picker = Picker::open();
    let compositor = picker.session.compositor();
    compositor.type_text("snowflake");
    compositor.settle();
    compositor.key("Return", KeyAction::Tap);
    wait_until("the picker closed", || !picker.shown());
    compositor.chord(&["Super_L", "period"]);
    // The card comes in before what is on it: the first frame with an
    // emoji there has to have the snowflake's white, even faded in part,
    // rather than the colors of another's.
    let mut first = None;
    wait_until("the list shown again", || {
        let screenshot = compositor.screenshot();
        if !close_to(screenshot.pixel(480, 320), CARD, 8) {
            return false;
        }
        let drawn: Vec<[u8; 3]> = (-8..=8)
            .flat_map(|dx| (-8..=8).map(move |dy| (dx, dy)))
            .map(|(dx, dy)| screenshot.pixel(RECENT.0 + dx, RECENT.1 + dy))
            .filter(|pixel| pixel.iter().any(|&channel| channel > 0x60))
            .collect();
        if drawn.is_empty() {
            return false;
        }
        first = Some(drawn.iter().any(|&[red, green, blue]| {
            blue.saturating_add(8) >= red && blue.saturating_add(8) >= green
        }));
        true
    });
    assert_eq!(first, Some(true), "the snowflake came after the categories");
}

#[test]
fn its_keys_again_close_it() {
    let picker = Picker::open();
    picker.session.compositor().chord(&["Super_L", "period"]);
    wait_until("the picker closed", || !picker.shown());
}
