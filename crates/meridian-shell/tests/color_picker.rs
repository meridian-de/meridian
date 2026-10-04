//! The color picker, on Shift+Super+C: the color clicked shown in a card
//! with a row for each way of writing it, the row chosen on the clipboard.

use meridian_testing::{Client, KeyAction, Session, Window, wait_until};

const SHELL: &str = env!("CARGO_BIN_EXE_meridian-shell");
const GREEN: u32 = 0x00ff00;
const CARD: [u8; 3] = [0x36, 0x36, 0x3A];

fn close_to(pixel: [u8; 3], color: [u8; 3], tolerance: u8) -> bool {
    pixel
        .iter()
        .zip(color)
        .all(|(&channel, wanted)| channel.abs_diff(wanted) <= tolerance)
}

struct Picking {
    session: Session,
    _shell: Client,
    _window: Window,
    /// Where the color is clicked, and so the card's top left.
    at: (i32, i32),
}

impl Picking {
    fn pick() -> Self {
        let session = Session::builder().dark().start();
        let shell = session.client(session.command(SHELL));
        let bus = session.session_bus();
        let connection = bus.connect();
        wait_until("the shell on the bus", || {
            bus.has_owner(&connection, "org.meridian.Shell")
        });
        let compositor = session.compositor();
        let window = Window::open(compositor, "Green");
        window.paint(GREEN);
        let frame = compositor.wait_window("Green");
        compositor.settle();
        // High enough for the card to open down from it.
        let at = (frame.x + 30, frame.y + 60);
        compositor.move_pointer(at.0, at.1);
        compositor.chord(&["Shift_L", "Super_L", "c"]);
        // The pixel under the pointer, ringed in the loupe down and right
        // of it.
        wait_until("the picking begun", || {
            compositor.screenshot().pixel(at.0 + 84, at.1 + 90) == [0, 0, 0]
        });
        compositor.click(at.0, at.1);
        let picking = Self {
            session,
            _shell: shell,
            _window: window,
            at,
        };
        wait_until("the card shown", || picking.shown());
        picking.session.compositor().settle();
        picking
    }

    fn shown(&self) -> bool {
        let shot = self.session.compositor().screenshot();
        let (x, y) = self.at;
        close_to(shot.pixel(x + 14, y + 40), CARD, 8)
            && close_to(shot.pixel(x + 60, y + 40), [0, 0xFF, 0], 8)
            && close_to(shot.pixel(x + 14, y + 120), CARD, 8)
    }

    fn keys(&self, keysyms: &[&str]) {
        let compositor = self.session.compositor();
        for keysym in keysyms {
            compositor.key(keysym, KeyAction::Tap);
        }
        compositor.settle();
    }

    fn pasted(&self) -> Vec<u8> {
        let mut paste = self.session.command("wl-paste");
        paste.arg("--no-newline");
        paste
            .output()
            .map(|pasted| pasted.stdout)
            .unwrap_or_default()
    }
}

#[test]
fn the_row_chosen_is_copied() {
    let picking = Picking::pick();
    assert!(
        picking.pasted().is_empty(),
        "copied before a row was chosen"
    );
    picking.keys(&["Down", "Return"]);
    wait_until("the green as rgb on the clipboard", || {
        picking.pasted() == b"rgb(0, 255, 0)"
    });
    wait_until("the card closed", || !picking.shown());
}

#[test]
fn escape_closes_it_with_nothing_copied() {
    let picking = Picking::pick();
    picking.keys(&["Escape"]);
    wait_until("the card closed", || !picking.shown());
    assert!(picking.pasted().is_empty());
}
