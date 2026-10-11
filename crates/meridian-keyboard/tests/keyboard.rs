use std::time::Duration;

use meridian_testing::{Client, Fake, LayerInfo, Path, Session, Switch, Window, wait_until};

const Q: (usize, f64) = (0, 2.0);
const W: (usize, f64) = (0, 6.0);
const SHIFT: (usize, f64) = (2, 3.0);
const BACKSPACE: (usize, f64) = (2, 37.0);
const NUMBERS: (usize, f64) = (3, 3.0);
const EMOJI: (usize, f64) = (3, 8.0);
const SPACE: (usize, f64) = (3, 20.0);
const HIDE: (usize, f64) = (3, 32.0);
const ONE: (usize, f64) = (0, 2.0);
const WIDEST: f64 = 40.0;
const ROWS: f64 = 4.0;
/// Between the surface's edges and the keys' grid: the plate's padding.
const PADDING: (i32, i32, i32) = (6, 6, 8);

struct Keyboard {
    session: Session,
    keys: Client,
}

impl Keyboard {
    fn start() -> Self {
        let session = Session::start();
        let compositor = session.compositor();
        compositor.fake(Fake::Touchscreen(true));
        let keys = session.client(session.command(env!("CARGO_BIN_EXE_meridian-keyboard")));
        let keyboard = Self { session, keys };
        for _ in 0..50 {
            if keyboard.surface().is_some() {
                return keyboard;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("no surface: {:?}", keyboard.keys.heard());
    }

    fn surface(&self) -> Option<LayerInfo> {
        self.session
            .compositor()
            .layers()
            .into_iter()
            .find(|layer| layer.namespace == "keyboard")
    }

    fn bring_up(&self) {
        assert!(
            self.session
                .compositor()
                .on_screen_keyboard(Some(Switch::On)),
            "not brought up"
        );
        // As it slides up.
        std::thread::sleep(Duration::from_millis(700));
        self.session.compositor().settle();
    }

    fn at(&self, (row, across): (usize, f64)) -> (i32, i32) {
        let surface = self.surface().expect("the keyboard's surface");
        let (side, top, bottom) = PADDING;
        let width = f64::from(surface.width - 2 * side);
        let height = f64::from(surface.height - top - bottom);
        let x = surface.x + side + (across / WIDEST * width) as i32;
        let y = surface.y + top + ((row as f64 + 0.5) / ROWS * height) as i32;
        (x, y)
    }

    fn tap(&self, key: (usize, f64)) {
        let (x, y) = self.at(key);
        let compositor = self.session.compositor();
        compositor.tap_touch(x, y);
        compositor.settle();
    }

    fn swipe(&self, paths: &[Path]) {
        let compositor = self.session.compositor();
        compositor.touch_drag(paths, false);
        compositor.settle();
    }

    fn width(&self) -> i32 {
        self.surface().expect("the keyboard's surface").width
    }

    fn pinch(&self, from: i32, to: i32) {
        let (middle, y) = self.at((1, WIDEST / 2.0));
        self.swipe(&[
            ((middle - from / 2, y), (middle - to / 2, y)),
            ((middle + from / 2, y), (middle + to / 2, y)),
        ]);
    }
}

#[test]
fn the_keys_type_into_a_text_field_through_the_input_method() {
    let keyboard = Keyboard::start();
    let editor = Window::open_with_text_field(keyboard.session.compositor(), "editor");
    keyboard.bring_up();
    keyboard.tap(Q);
    keyboard.tap(W);
    editor.wait_typed("qw");
}

#[test]
fn shift_types_one_capital() {
    let keyboard = Keyboard::start();
    let editor = Window::open_with_text_field(keyboard.session.compositor(), "editor");
    keyboard.bring_up();
    keyboard.tap(SHIFT);
    keyboard.tap(Q);
    keyboard.tap(W);
    editor.wait_typed("Qw");
}

#[test]
fn where_there_is_no_text_field_the_keys_type_as_keys() {
    let keyboard = Keyboard::start();
    let window = Window::open(keyboard.session.compositor(), "terminal");
    keyboard.bring_up();
    keyboard.tap(Q);
    keyboard.tap(W);
    window.wait_typed("qw");
    keyboard.tap(BACKSPACE);
    window.wait_typed("q");
}

#[test]
fn the_numbers_page_types_digits() {
    let keyboard = Keyboard::start();
    let editor = Window::open_with_text_field(keyboard.session.compositor(), "editor");
    keyboard.bring_up();
    keyboard.tap(NUMBERS);
    keyboard.tap(ONE);
    editor.wait_typed("1");
}

#[test]
fn the_hide_key_sends_it_down() {
    let keyboard = Keyboard::start();
    keyboard.bring_up();
    keyboard.tap(HIDE);
    wait_until("the keyboard down", || {
        !keyboard.session.compositor().on_screen_keyboard(None)
    });
}

#[test]
fn a_swipe_left_across_the_keys_deletes_a_word() {
    let keyboard = Keyboard::start();
    let window = Window::open(keyboard.session.compositor(), "terminal");
    keyboard.bring_up();
    for key in [Q, W, SPACE, Q, W] {
        keyboard.tap(key);
    }
    window.wait_typed("qw qw");
    keyboard.swipe(&[(keyboard.at((1, 36.0)), keyboard.at((1, 4.0)))]);
    window.wait_typed("qw ");
}

#[test]
fn a_swipe_down_the_keys_sends_them_down() {
    let keyboard = Keyboard::start();
    let window = Window::open(keyboard.session.compositor(), "terminal");
    keyboard.bring_up();
    keyboard.swipe(&[(keyboard.at((0, 12.0)), keyboard.at((3, 12.0)))]);
    wait_until("the keyboard down", || {
        !keyboard.session.compositor().on_screen_keyboard(None)
    });
    assert_eq!(window.typed(), "", "a key typed as it went");
}

#[test]
fn a_finger_slid_along_the_space_bar_moves_the_cursor() {
    let keyboard = Keyboard::start();
    let window = Window::open(keyboard.session.compositor(), "terminal");
    keyboard.bring_up();
    keyboard.tap(Q);
    keyboard.tap(W);
    window.wait_typed("qw");
    let (x, y) = keyboard.at(SPACE);
    keyboard.swipe(&[((x, y), (x - 40, y))]);
    keyboard.tap(W);
    window.wait_typed("wqw");
}

#[test]
fn pinched_the_keyboard_floats_and_spread_it_docks_again() {
    let keyboard = Keyboard::start();
    keyboard.bring_up();
    let display = keyboard.width();
    keyboard.pinch(400, 60);
    wait_until("the keyboard floating", || keyboard.width() < display / 2);
    keyboard.pinch(60, 300);
    wait_until("the keyboard docked", || keyboard.width() == display);
}

#[test]
fn spread_apart_the_keys_split_and_leave_the_middle_empty() {
    let keyboard = Keyboard::start();
    let editor = Window::open_with_text_field(keyboard.session.compositor(), "editor");
    keyboard.bring_up();
    keyboard.pinch(60, 400);
    std::thread::sleep(Duration::from_millis(300));
    // T, docked.
    keyboard.tap((0, 18.0));
    keyboard.tap(Q);
    editor.wait_typed("q");
}

#[test]
fn the_emoji_page_types_an_emoji() {
    let keyboard = Keyboard::start();
    let editor = Window::open_with_text_field(keyboard.session.compositor(), "editor");
    keyboard.bring_up();
    keyboard.tap(EMOJI);
    std::thread::sleep(Duration::from_millis(300));
    let surface = keyboard.surface().expect("the keyboard's surface");
    let (side, top, _) = PADDING;
    let compositor = keyboard.session.compositor();
    compositor.tap_touch(surface.x + side + 24, surface.y + top + 24);
    compositor.settle();
    wait_until("an emoji typed", || {
        editor
            .typed()
            .chars()
            .next()
            .is_some_and(|c| u32::from(c) > 0x2000)
    });
}
