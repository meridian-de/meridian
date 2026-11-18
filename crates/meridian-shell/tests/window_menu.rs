//! The window menu, shown on Super and the middle button over a window,
//! and what choosing in it does to the window.

use meridian_testing::{Client, KeyAction, Session, Window, WindowId, wait_until};

const SHELL: &str = env!("CARGO_BIN_EXE_meridian-shell");
const GREEN: u32 = 0x00ff00;
const CARD: [u8; 3] = [0x29, 0x31, 0x31];
const MINIMIZE: i32 = 43;
const ALWAYS_ON_TOP: i32 = 140;
const CLOSE: i32 = 290;

fn close_to(pixel: [u8; 3], color: [u8; 3], tolerance: u8) -> bool {
    pixel
        .iter()
        .zip(color)
        .all(|(&channel, wanted)| channel.abs_diff(wanted) <= tolerance)
}

struct Menu {
    session: Session,
    _window: Window,
    id: WindowId,
    _shell: Client,
}

impl Menu {
    fn start() -> Self {
        let session = Session::builder().dark().start();
        let shell = session.client(session.command(SHELL));
        let bus = session.session_bus();
        let connection = bus.connect();
        wait_until("the shell on the bus", || {
            bus.has_owner(&connection, "org.meridian.Shell")
        });
        let window = Window::open(session.compositor(), "Green");
        window.paint(GREEN);
        let id = session.compositor().wait_window("Green").id;
        session.compositor().settle();
        Self {
            session,
            _window: window,
            id,
            _shell: shell,
        }
    }

    fn card_at(&self, (x, y): (i32, i32)) -> bool {
        close_to(self.session.compositor().screenshot().pixel(x, y), CARD, 8)
    }

    fn open(&self) -> (i32, i32) {
        let compositor = self.session.compositor();
        let window = compositor.window(self.id);
        let (x, y) = (window.x + window.width / 2, window.y + window.height / 4);
        compositor.move_pointer(x, y);
        compositor.key("Super_L", KeyAction::Press);
        compositor.middle_click(x, y);
        compositor.key("Super_L", KeyAction::Release);
        wait_until("the menu at the pointer", || {
            self.card_at(beside_rows(x, y))
        });
        compositor.settle();
        (x, y)
    }
}

fn beside_rows(x: i32, y: i32) -> (i32, i32) {
    (x + 200, y + 190)
}

#[test]
fn it_opens_at_the_pointer_not_its_corner_first() {
    let menu = Menu::start();
    let compositor = menu.session.compositor();
    let window = compositor.window(menu.id);
    let (x, y) = (window.x + window.width / 2, window.y + window.height / 4);
    compositor.move_pointer(x, y);
    compositor.key("Super_L", KeyAction::Press);
    compositor.middle_click(x, y);
    compositor.key("Super_L", KeyAction::Release);
    let mut first = None;
    wait_until("the menu shown", || {
        let shot = compositor.screenshot();
        // Each inside the card where it is, and outside where it is not.
        let corner = close_to(shot.pixel(60, 100), CARD, 8);
        let (beside_x, beside_y) = beside_rows(x, y);
        let at_pointer = close_to(shot.pixel(beside_x, beside_y), CARD, 8);
        first = (corner || at_pointer).then_some(at_pointer);
        first.is_some()
    });
    assert_eq!(first, Some(true), "first shown in the top left corner");
}

#[test]
fn chosen_always_on_top_keeps_the_window_above() {
    let menu = Menu::start();
    let compositor = menu.session.compositor();
    assert!(!compositor.window(menu.id).above);
    let (x, y) = menu.open();
    compositor.click(x + 100, y + ALWAYS_ON_TOP);
    wait_until("the window kept above", || compositor.window(menu.id).above);
    wait_until("the menu gone", || !menu.card_at(beside_rows(x, y)));
}

#[test]
fn chosen_minimize_minimizes_the_window() {
    let menu = Menu::start();
    let compositor = menu.session.compositor();
    let (x, y) = menu.open();
    compositor.click(x + 100, y + MINIMIZE);
    wait_until("the window minimized", || {
        compositor.window(menu.id).minimized
    });
}

#[test]
fn chosen_close_closes_the_window() {
    let menu = Menu::start();
    let compositor = menu.session.compositor();
    let (x, y) = menu.open();
    compositor.click(x + 100, y + CLOSE);
    wait_until("the window closed", || {
        compositor
            .windows()
            .iter()
            .all(|window| window.id != menu.id)
    });
}
