use std::{
    cell::{Cell, RefCell},
    time::Duration,
};

use meridian_config::groups::{self, KeysMode, Windows};
use meridian_testing::{
    Client, Fake, LayerInfo, Path, Reply, Service, Session, SessionBuilder, Switch, TouchAction,
    Window, wait_until,
};

const HISTORY_PATH: &str = "/org/meridian/Shell/ClipboardHistory";

const Q: (usize, f64) = (0, 2.0);
const W: (usize, f64) = (0, 6.0);
const E: (usize, f64) = (0, 10.0);
const T: (usize, f64) = (0, 18.0);
const R: (usize, f64) = (0, 14.0);
const O: (usize, f64) = (0, 34.0);
const S: (usize, f64) = (1, 8.0);
const D: (usize, f64) = (1, 12.0);
const H: (usize, f64) = (1, 24.0);
const L: (usize, f64) = (1, 36.0);
const SHIFT: (usize, f64) = (2, 3.0);
const BACKSPACE: (usize, f64) = (2, 37.0);
const NUMBERS: (usize, f64) = (3, 3.0);
const SPACE: (usize, f64) = (3, 20.0);
const COMMA: (usize, f64) = (3, 8.0);
const PERIOD: (usize, f64) = (3, 32.0);
const HELLO: [(usize, f64); 5] = [H, (0, 10.0), L, L, O];
const WORLD: [(usize, f64); 5] = [W, O, R, L, D];
const ONE: (usize, f64) = (0, 2.0);
const TWO: (usize, f64) = (0, 6.0);
const CONTROLS: (usize, f64) = (3, 8.0);
const F5: (usize, f64) = (0, 14.5);
const CONTROL_SHIFT: (usize, f64) = (2, 2.0);
const LEFT: (usize, f64) = (2, 18.0);
const EXTRA_CONTROL: (usize, f64) = (0, 10.0);
const LETTERS: (f64, f64) = (40.0, 4.0);
const CONTROL_KEYS: (f64, f64) = (38.0, 4.0);
/// Between the plate's edges and the keys: its padding, and above them the
/// toolbar.
const SIDE: i32 = 6;
const ABOVE: i32 = 42;
const BELOW: i32 = 8;
const TOOL: i32 = 44;
const FIRST_TOOL: i32 = 29;
const TOOLS_DOWN: i32 = 22;
const MODES: i32 = 0;
const RESIZE: i32 = 1;
const EMOJI: i32 = 2;
const CLIPBOARD: i32 = 3;
const EXTRA_KEYS: i32 = 4;
const FIRST_MODE: i32 = -150;
const MODE: i32 = 32;
const FIRST_OF_E: i32 = 200;
const FIRST_OF_S: i32 = 75;
const ACCENT: i32 = 50;
const ACCENTS_UP: i32 = 60;
const DOCKED_GAP: i32 = 8;
/// Floating, the room round the plate for its shadow, and its handle.
const FLOATING_MARGIN: (i32, i32, i32) = (12, 12, 20);
const HANDLE: i32 = 20;
const ONE_HANDED: i32 = 480;
const NARROWEST: i32 = 314;
const CENTRED: i32 = 720;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Docked,
    Centred,
    Floating,
    Split,
    OneHanded,
}

impl Mode {
    fn item(self) -> i32 {
        match self {
            Self::Docked => 0,
            Self::Centred => 1,
            Self::Floating => 2,
            Self::Split => 3,
            Self::OneHanded => 4,
        }
    }
}

struct Keyboard {
    session: Session,
    keys: RefCell<Client>,
    grid: Cell<(f64, f64)>,
    docked_gap: Cell<i32>,
    centred: Cell<Option<i32>>,
}

impl Keyboard {
    fn start() -> Self {
        Self::start_with(Session::builder())
    }

    fn start_with(builder: SessionBuilder) -> Self {
        Self::start_running(builder, &[])
    }

    fn start_for_login_screen(builder: SessionBuilder) -> Self {
        Self::start_running(builder, &["--login-screen"])
    }

    fn start_running(builder: SessionBuilder, arguments: &[&str]) -> Self {
        let session = builder.start();
        session.compositor().fake(Fake::Touchscreen(true));
        let mut command = session.command(env!("CARGO_BIN_EXE_meridian-keyboard"));
        command.args(arguments);
        let keys = RefCell::new(session.client(command));
        let keyboard = Self {
            session,
            keys,
            grid: Cell::new(LETTERS),
            docked_gap: Cell::new(DOCKED_GAP),
            centred: Cell::new(None),
        };
        keyboard.wait_for_surface();
        keyboard
    }

    fn wait_for_surface(&self) {
        for _ in 0..50 {
            if self.surface().is_some() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("no surface: {:?}", self.keys.borrow().heard());
    }

    fn restart(&self) {
        self.keys.borrow_mut().terminate();
        wait_until("the surface gone", || self.surface().is_none());
        self.keys.replace(
            self.session.client(
                self.session
                    .command(env!("CARGO_BIN_EXE_meridian-keyboard")),
            ),
        );
        self.wait_for_surface();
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

    fn display_width(&self) -> i32 {
        self.session.compositor().outputs()[0].width
    }

    fn plate(&self) -> (i32, i32, i32, i32) {
        let (left, top, right, bottom) = self.whole_plate();
        match self.centred.get() {
            Some(width) => {
                let middle = i32::midpoint(left, right);
                let half = width / 2 + SIDE;
                (middle - half, top, middle + half, bottom)
            }
            None => (left, top, right, bottom),
        }
    }

    fn whole_plate(&self) -> (i32, i32, i32, i32) {
        let surface = self.surface().expect("the keyboard's surface");
        let (left, top) = (surface.x, surface.y);
        let (right, bottom) = (left + surface.width, top + surface.height);
        let (side, above, below) = if surface.width < self.display_width() {
            FLOATING_MARGIN
        } else {
            let gap = self.docked_gap.get();
            (gap, 0, gap)
        };
        (left + side, top + above, right - side, bottom - below)
    }

    fn keys(&self, mode: Mode) -> (i32, i32, i32, i32) {
        let (left, top, right, bottom) = self.plate();
        let handle = if mode == Mode::Floating { HANDLE } else { 0 };
        let (x, width) = if mode == Mode::OneHanded {
            (right - SIDE - ONE_HANDED, ONE_HANDED)
        } else {
            (left + SIDE, right - left - 2 * SIDE)
        };
        (x, top + ABOVE, width, bottom - top - ABOVE - BELOW - handle)
    }

    fn at_in(&self, mode: Mode, (row, across): (usize, f64)) -> (i32, i32) {
        let (x, y, width, height) = self.keys(mode);
        let (widest, rows) = self.grid.get();
        (
            x + (across / widest * f64::from(width)) as i32,
            y + ((row as f64 + 0.5) / rows * f64::from(height)) as i32,
        )
    }

    fn at(&self, key: (usize, f64)) -> (i32, i32) {
        self.at_in(Mode::Docked, key)
    }

    fn tap(&self, key: (usize, f64)) {
        self.tap_in(Mode::Docked, key);
    }

    fn tap_in(&self, mode: Mode, key: (usize, f64)) {
        let (x, y) = self.at_in(mode, key);
        self.tap_at((x, y));
    }

    fn tap_at(&self, (x, y): (i32, i32)) {
        let compositor = self.session.compositor();
        compositor.tap_touch(x, y);
        compositor.settle();
    }

    fn tool(&self, index: i32) -> (i32, i32) {
        let (left, top, _, _) = self.plate();
        (left + FIRST_TOOL + TOOL * index, top + TOOLS_DOWN)
    }

    fn last_tool(&self) -> (i32, i32) {
        let (_, top, right, _) = self.plate();
        (right - FIRST_TOOL - 8, top + TOOLS_DOWN)
    }

    fn choose(&self, mode: Mode) {
        self.tap_at(self.tool(MODES));
        std::thread::sleep(Duration::from_millis(300));
        let (left, top, _, _) = self.plate();
        self.tap_at((left + 60, top + FIRST_MODE + MODE * mode.item()));
        std::thread::sleep(Duration::from_millis(300));
        self.session.compositor().settle();
    }

    fn hold(&self, key: (usize, f64)) {
        let (x, y) = self.at(key);
        let compositor = self.session.compositor();
        compositor.settle();
        let before = compositor.screenshot();
        let left = (x - 60).max(0);
        let right = (x + 60).min(before.width.cast_signed());
        let row = (y - 50).max(0);
        compositor.touch(TouchAction::Down {
            finger: 0,
            x: f64::from(x),
            y: f64::from(y),
        });
        compositor.settle();
        std::thread::sleep(Duration::from_millis(450));
        wait_until("long-press popup offered", || {
            let shot = compositor.screenshot();
            (left..right)
                .step_by(4)
                .any(|across| shot.pixel(across, row) != before.pixel(across, row))
        });
        compositor.settle();
    }

    fn glide(&self, keys: &[(usize, f64)], held: bool) {
        const STEPS: i32 = 6;
        let compositor = self.session.compositor();
        let points: Vec<(i32, i32)> = keys.iter().map(|&key| self.at(key)).collect();
        let (x, y) = points[0];
        compositor.touch(TouchAction::Down {
            finger: 0,
            x: f64::from(x),
            y: f64::from(y),
        });
        for pair in points.windows(2) {
            let ((from_x, from_y), (to_x, to_y)) = (pair[0], pair[1]);
            for step in 1..=STEPS {
                compositor.touch(TouchAction::Move {
                    finger: 0,
                    x: f64::from(from_x + (to_x - from_x) * step / STEPS),
                    y: f64::from(from_y + (to_y - from_y) * step / STEPS),
                });
            }
            compositor.settle();
        }
        if !held {
            compositor.touch(TouchAction::Up { finger: 0 });
        }
        compositor.settle();
    }

    fn strip_word(&self, index: i32) -> (i32, i32) {
        let (left, top, right, _) = self.plate();
        let (from, to) = (left + SIDE + 3, right - SIDE - 3);
        (from + (to - from) * (2 * index + 1) / 6, top + TOOLS_DOWN)
    }

    fn type_word(&self, editor: &Window, keys: &[(usize, f64)], typed: &str) {
        for &key in keys {
            self.tap(key);
        }
        editor.wait_typed(typed);
        std::thread::sleep(Duration::from_millis(300));
        self.session.compositor().settle();
    }

    fn hold_at(&self, (x, y): (i32, i32)) {
        let compositor = self.session.compositor();
        compositor.touch(TouchAction::Down {
            finger: 0,
            x: f64::from(x),
            y: f64::from(y),
        });
        std::thread::sleep(Duration::from_millis(700));
        compositor.touch(TouchAction::Up { finger: 0 });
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

    fn height(&self) -> i32 {
        self.surface().expect("the keyboard's surface").height
    }

    fn change(&self, change: impl FnOnce(&mut groups::Keyboard)) {
        (self.session.config().update(change)).expect("the keyboard's settings written");
        std::thread::sleep(Duration::from_millis(300));
        self.session.compositor().settle();
    }

    fn finger_down(&self, finger: u32, key: (usize, f64)) {
        let (x, y) = self.at(key);
        self.session.compositor().touch(TouchAction::Down {
            finger,
            x: f64::from(x),
            y: f64::from(y),
        });
        self.session.compositor().settle();
    }

    fn finger_up(&self, finger: u32) {
        self.session.compositor().touch(TouchAction::Up { finger });
        self.session.compositor().settle();
    }

    fn show_extra_keys(&self) {
        self.tap_at(self.tool(EXTRA_KEYS));
        std::thread::sleep(Duration::from_millis(300));
        self.session.compositor().settle();
        let (widest, rows) = LETTERS;
        self.grid.set((widest, rows + 1.0));
    }

    fn pull_in(&self) {
        let compositor = self.session.compositor();
        let (width, y) = (self.display_width(), compositor.outputs()[0].height / 2);
        compositor.touch_drag(&[((2, y), (width * 3 / 4, y))], true);
        wait_until("the keys floating", || self.width() < width);
        compositor.touch(TouchAction::Up { finger: 0 });
        compositor.settle();
        assert!(compositor.on_screen_keyboard(None), "the keys down");
    }

    fn kept(&self) -> groups::Keyboard {
        self.session.config().get()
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
fn every_key_pressed_ticks_the_motor() {
    let keyboard = Keyboard::start();
    let compositor = keyboard.session.compositor();
    compositor.fake(Fake::Motor(true));
    let editor = Window::open_with_text_field(compositor, "editor");
    keyboard.bring_up();
    keyboard.tap(Q);
    keyboard.tap(W);
    editor.wait_typed("qw");
    assert_eq!(compositor.felt(), ["key", "key"]);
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
fn a_key_types_as_the_finger_lifts_though_it_drifted_onto_another() {
    let keyboard = Keyboard::start();
    let window = Window::open(keyboard.session.compositor(), "terminal");
    keyboard.bring_up();
    keyboard.tap(NUMBERS);
    keyboard.swipe(&[(keyboard.at(ONE), keyboard.at(TWO))]);
    window.wait_typed("1");
}

#[test]
fn a_finger_glided_over_the_letters_types_the_word_and_a_space() {
    let keyboard = Keyboard::start();
    let editor = Window::open_with_text_field(keyboard.session.compositor(), "editor");
    keyboard.bring_up();
    keyboard.glide(&HELLO, false);
    editor.wait_typed("hello ");
    keyboard.glide(&WORLD, false);
    editor.wait_typed("hello world ");
}

#[test]
fn a_glide_after_a_tapped_word_puts_a_space_first_and_shift_gives_it_a_capital() {
    let keyboard = Keyboard::start();
    let editor = Window::open_with_text_field(keyboard.session.compositor(), "editor");
    keyboard.bring_up();
    keyboard.tap(Q);
    keyboard.tap(W);
    editor.wait_typed("qw");
    keyboard.tap(SHIFT);
    keyboard.glide(&HELLO, false);
    editor.wait_typed("qw Hello ");
}

#[test]
fn backspace_right_after_a_glide_deletes_the_word_and_then_a_character() {
    let keyboard = Keyboard::start();
    let editor = Window::open_with_text_field(keyboard.session.compositor(), "editor");
    keyboard.bring_up();
    keyboard.glide(&HELLO, false);
    keyboard.glide(&WORLD, false);
    editor.wait_typed("hello world ");
    keyboard.tap(BACKSPACE);
    editor.wait_typed("hello ");
    keyboard.tap(BACKSPACE);
    editor.wait_typed("hello");
}

#[test]
fn punctuation_right_after_a_glide_takes_the_place_of_its_space() {
    let keyboard = Keyboard::start();
    let editor = Window::open_with_text_field(keyboard.session.compositor(), "editor");
    keyboard.bring_up();
    keyboard.glide(&HELLO, false);
    editor.wait_typed("hello ");
    keyboard.tap(PERIOD);
    editor.wait_typed("hello.");
    keyboard.glide(&WORLD, false);
    editor.wait_typed("hello. world ");
}

#[test]
fn after_a_glide_the_toolbar_offers_other_words_and_a_tap_swaps_one_in() {
    let keyboard = Keyboard::start();
    let editor = Window::open_with_text_field(keyboard.session.compositor(), "editor");
    keyboard.bring_up();
    keyboard.glide(&HELLO, false);
    editor.wait_typed("hello ");
    keyboard.tap_at(keyboard.strip_word(0));
    wait_until("another word typed", || {
        let typed = editor.typed();
        typed != "hello " && typed.ends_with(' ') && !typed.trim().contains(' ')
    });
    // Where the one it swapped for went.
    keyboard.tap_at(keyboard.strip_word(0));
    editor.wait_typed("hello ");
}

#[test]
fn the_toolbar_s_buttons_come_back_with_the_next_key() {
    let keyboard = Keyboard::start();
    let editor = Window::open_with_text_field(keyboard.session.compositor(), "editor");
    keyboard.bring_up();
    keyboard.glide(&HELLO, false);
    editor.wait_typed("hello ");
    keyboard.tap(COMMA);
    editor.wait_typed("hello,");
    keyboard.tap_at(keyboard.last_tool());
    wait_until("the keyboard down", || {
        !keyboard.session.compositor().on_screen_keyboard(None)
    });
    assert_eq!(editor.typed(), "hello,", "a word on the strip typed");
}

#[test]
fn the_user_s_words_glide_until_taken_out() {
    const MERIDIAN: [(usize, f64); 8] = [
        (2, 32.0),
        (0, 10.0),
        R,
        (0, 30.0),
        D,
        (0, 30.0),
        (1, 4.0),
        (2, 28.0),
    ];
    let keyboard =
        Keyboard::start_with(Session::builder().config::<groups::Keyboard>(|keyboard| {
            keyboard.words = vec!["Meridian".to_owned()];
        }));
    let editor = Window::open_with_text_field(keyboard.session.compositor(), "editor");
    keyboard.bring_up();
    keyboard.glide(&MERIDIAN, false);
    editor.wait_typed("Meridian ");
    keyboard.change(|keyboard| keyboard.words.clear());
    keyboard.glide(&MERIDIAN, false);
    editor.wait_typed("Meridian meridian ");
}

#[test]
fn a_word_typed_is_offered_others_and_a_tap_types_one_in_its_place() {
    let keyboard = Keyboard::start();
    let editor = Window::open_with_text_field(keyboard.session.compositor(), "editor");
    keyboard.bring_up();
    keyboard.type_word(&editor, &[H, (0, 10.0), L], "hel");
    keyboard.tap_at(keyboard.strip_word(0));
    wait_until("a word typed in place of it", || {
        let typed = editor.typed();
        typed != "hel " && typed.starts_with("he") && typed.ends_with(' ')
    });
    keyboard.tap(BACKSPACE);
    editor.wait_typed("hel");
}

#[test]
fn space_corrects_a_mistyped_word_and_backspace_right_after_puts_it_back() {
    let keyboard = Keyboard::start();
    let editor = Window::open_with_text_field(keyboard.session.compositor(), "editor");
    keyboard.bring_up();
    keyboard.type_word(&editor, &[T, (0, 10.0), H], "teh");
    keyboard.tap(SPACE);
    editor.wait_typed("the ");
    keyboard.tap(BACKSPACE);
    editor.wait_typed("teh ");
}

#[test]
fn the_word_typed_tapped_on_the_strip_is_taken_as_it_is() {
    let keyboard = Keyboard::start();
    let editor = Window::open_with_text_field(keyboard.session.compositor(), "editor");
    keyboard.bring_up();
    keyboard.type_word(&editor, &[T, (0, 10.0), H], "teh");
    keyboard.tap_at(keyboard.strip_word(1));
    editor.wait_typed("teh ");
}

#[test]
fn a_word_held_on_the_strip_is_kept_and_no_longer_corrected() {
    let keyboard = Keyboard::start();
    let editor = Window::open_with_text_field(keyboard.session.compositor(), "editor");
    keyboard.bring_up();
    keyboard.type_word(&editor, &[T, (0, 10.0), H], "teh");
    keyboard.hold_at(keyboard.strip_word(1));
    wait_until("the word kept", || keyboard.kept().words == ["teh"]);
    keyboard.tap(SPACE);
    editor.wait_typed("teh ");
}

#[test]
fn with_autocorrect_off_space_corrects_nothing() {
    let keyboard = Keyboard::start_with(
        Session::builder().config::<groups::Keyboard>(|keyboard| keyboard.autocorrect = false),
    );
    let editor = Window::open_with_text_field(keyboard.session.compositor(), "editor");
    keyboard.bring_up();
    keyboard.type_word(&editor, &[T, (0, 10.0), H], "teh");
    keyboard.tap(SPACE);
    editor.wait_typed("teh ");
}

/// A terminal's field tells none of its text, so the keys go by what they
/// typed themselves, and delete with Backspace.
#[test]
fn in_a_terminal_s_field_a_glide_takes_punctuation_and_backspace_takes_it_back() {
    let keyboard = Keyboard::start();
    let terminal = Window::open_with_terminal_field(keyboard.session.compositor(), "terminal");
    keyboard.bring_up();
    let (widest, rows) = LETTERS;
    keyboard.grid.set((widest, rows + 1.0));
    let below_extras = |keys: &[(usize, f64)]| -> Vec<(usize, f64)> {
        keys.iter()
            .map(|&(row, across)| (row + 1, across))
            .collect()
    };
    keyboard.glide(&below_extras(&HELLO), false);
    terminal.wait_typed("hello ");
    keyboard.tap((COMMA.0 + 1, COMMA.1));
    terminal.wait_typed("hello,");
    keyboard.glide(&below_extras(&WORLD), false);
    terminal.wait_typed("hello, world ");
    keyboard.tap((BACKSPACE.0 + 1, BACKSPACE.1));
    terminal.wait_typed("hello, ");
}

/// A browser's field tells its text only as edits come, and as it was
/// before them, so the keys go by the edits it has yet to tell of.
#[test]
fn in_a_browser_s_field_a_glide_takes_punctuation_and_backspace_takes_it_back() {
    let keyboard = Keyboard::start();
    let browser = Window::open_with_browser_field(keyboard.session.compositor(), "browser");
    keyboard.bring_up();
    keyboard.glide(&HELLO, false);
    browser.wait_typed("hello ");
    keyboard.tap(COMMA);
    browser.wait_typed("hello,");
    keyboard.glide(&WORLD, false);
    browser.wait_typed("hello, world ");
    keyboard.tap(BACKSPACE);
    browser.wait_typed("hello, ");
}

#[test]
fn in_a_browser_s_field_space_corrects_the_word_just_typed() {
    let keyboard = Keyboard::start();
    let browser = Window::open_with_browser_field(keyboard.session.compositor(), "browser");
    keyboard.bring_up();
    keyboard.type_word(&browser, &[T, (0, 10.0), H], "teh");
    keyboard.tap(SPACE);
    browser.wait_typed("the ");
    keyboard.tap(BACKSPACE);
    browser.wait_typed("teh ");
}

/// A finger in a browser's window may move its cursor, which it does not
/// tell, so punctuation after it takes no space.
#[test]
fn in_a_browser_s_field_punctuation_after_a_press_in_its_window_takes_no_space() {
    let keyboard = Keyboard::start();
    let compositor = keyboard.session.compositor();
    let browser = Window::open_with_browser_field(compositor, "browser");
    keyboard.bring_up();
    keyboard.glide(&HELLO, false);
    browser.wait_typed("hello ");
    let window = compositor.wait_window("browser");
    compositor.tap_touch(window.x + 10, window.y + 10);
    compositor.settle();
    keyboard.tap(COMMA);
    browser.wait_typed("hello ,");
}

#[test]
fn in_a_terminal_s_field_space_corrects_nothing() {
    let keyboard = Keyboard::start();
    let terminal = Window::open_with_terminal_field(keyboard.session.compositor(), "terminal");
    keyboard.bring_up();
    let (widest, rows) = LETTERS;
    keyboard.grid.set((widest, rows + 1.0));
    keyboard.type_word(&terminal, &[(1, 18.0), (1, 10.0), (2, 24.0)], "teh");
    keyboard.tap((4, 20.0));
    terminal.wait_typed("teh ");
}

#[test]
fn as_keys_a_glide_is_spaced_after_a_tapped_word_and_backspace_takes_it_back() {
    let keyboard = Keyboard::start();
    let window = Window::open(keyboard.session.compositor(), "terminal");
    keyboard.bring_up();
    keyboard.tap(Q);
    keyboard.tap(W);
    keyboard.glide(&HELLO, false);
    window.wait_typed("qw hello ");
    keyboard.tap(BACKSPACE);
    window.wait_typed("qw ");
}

#[test]
fn a_trail_follows_the_gliding_finger_and_fades_once_it_lifts() {
    let keyboard = Keyboard::start();
    let _editor = Window::open_with_text_field(keyboard.session.compositor(), "editor");
    keyboard.bring_up();
    let (x, y) = keyboard.at((1, 33.0));
    let pixel = || keyboard.session.compositor().screenshot().pixel(x, y);
    let key = pixel();
    keyboard.glide(&[H, L], true);
    let trail = pixel();
    // The accent is blue, the keys gray.
    let blue = |pixel: [u8; 3]| i32::from(pixel[2]) - i32::from(pixel[0]) > 60;
    assert!(
        !blue(key) && blue(trail),
        "no trail over {key:?}: {trail:?}"
    );
    keyboard.finger_up(0);
    std::thread::sleep(Duration::from_millis(600));
    keyboard.session.compositor().settle();
    assert_eq!(pixel(), key, "the trail stayed");
}

#[test]
fn with_glides_off_a_finger_moved_across_the_letters_types_the_one_it_came_down_on() {
    let keyboard = Keyboard::start();
    let window = Window::open(keyboard.session.compositor(), "terminal");
    keyboard.bring_up();
    keyboard.change(|keyboard| keyboard.glide = false);
    keyboard.glide(&HELLO, false);
    window.wait_typed("h");
}

#[test]
fn a_second_finger_down_types_the_first_finger_s_key_at_once() {
    let keyboard = Keyboard::start();
    let window = Window::open(keyboard.session.compositor(), "terminal");
    keyboard.bring_up();
    let compositor = keyboard.session.compositor();
    let down = |finger, (x, y): (i32, i32)| {
        compositor.touch(TouchAction::Down {
            finger,
            x: f64::from(x),
            y: f64::from(y),
        });
    };
    down(0, keyboard.at(Q));
    down(1, keyboard.at(W));
    compositor.touch(TouchAction::Up { finger: 1 });
    compositor.touch(TouchAction::Up { finger: 0 });
    compositor.settle();
    window.wait_typed("qw");
}

#[test]
fn the_toolbar_s_hide_button_sends_it_down() {
    let keyboard = Keyboard::start();
    keyboard.bring_up();
    keyboard.tap_at(keyboard.last_tool());
    wait_until("the keyboard down", || {
        !keyboard.session.compositor().on_screen_keyboard(None)
    });
}

#[test]
fn a_finger_slid_left_from_backspace_deletes_a_word_for_each_key_it_goes() {
    let keyboard = Keyboard::start();
    let window = Window::open(keyboard.session.compositor(), "terminal");
    keyboard.bring_up();
    for key in [Q, W, SPACE, Q, W, SPACE, Q, W] {
        keyboard.tap(key);
    }
    window.wait_typed("qw qw qw");
    keyboard.swipe(&[(keyboard.at(BACKSPACE), keyboard.at((2, 30.6)))]);
    window.wait_typed("qw ");
}

#[test]
fn a_finger_slid_down_the_toolbar_sends_the_keys_down() {
    let keyboard = Keyboard::start();
    let window = Window::open(keyboard.session.compositor(), "terminal");
    keyboard.bring_up();
    let (left, top, right, _) = keyboard.plate();
    let from = (i32::midpoint(left, right), top + TOOLS_DOWN);
    keyboard.swipe(&[(from, (from.0, from.1 + 120))]);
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
fn the_menu_floats_the_keys_and_they_float_still_when_started_again() {
    let keyboard = Keyboard::start();
    let editor = Window::open_with_text_field(keyboard.session.compositor(), "editor");
    keyboard.bring_up();
    let display = keyboard.display_width();
    keyboard.choose(Mode::Floating);
    wait_until("the keyboard floating", || keyboard.width() < display / 2);
    keyboard.tap_in(Mode::Floating, Q);
    editor.wait_typed("q");
    assert_eq!(keyboard.kept().mode_landscape, KeysMode::Floating);

    keyboard.restart();
    keyboard.bring_up();
    wait_until("the keyboard floating again", || {
        keyboard.width() < display / 2
    });
    keyboard.choose(Mode::Docked);
    wait_until("the keyboard docked", || keyboard.width() == display);
}

#[test]
fn pulled_in_from_a_side_the_keys_float_until_gone() {
    let keyboard = Keyboard::start();
    let display = keyboard.display_width();
    let mode = keyboard.kept().mode_landscape;
    keyboard.pull_in();
    assert_eq!(keyboard.kept().mode_landscape, mode);
    keyboard
        .session
        .compositor()
        .on_screen_keyboard(Some(Switch::Off));
    wait_until("the keys docked again", || keyboard.width() == display);
    keyboard.bring_up();
    assert_eq!(keyboard.width(), display, "floating again");
}

#[test]
fn pulled_keys_rest_wholly_on_a_narrow_display() {
    let keyboard = Keyboard::start_with(Session::builder().size(432, 960));
    keyboard.pull_in();
    let surface = keyboard.surface().expect("the keyboard's surface");
    assert!(
        surface.x >= 0 && surface.x + surface.width <= keyboard.display_width(),
        "{surface:?}"
    );
}

#[test]
fn pulled_keys_dragged_up_a_little_aside_stay_on_a_narrow_display() {
    let keyboard = Keyboard::start_with(Session::builder().size(432, 960));
    keyboard.pull_in();
    let before = keyboard.surface().expect("the keyboard's surface");
    let handle = (
        before.x + before.width / 2,
        before.y + before.height - FLOATING_MARGIN.2 - BELOW - HANDLE / 2,
    );
    keyboard.swipe(&[(handle, (handle.0 - 20, handle.1 - 150))]);
    wait_until("the keys moved up", || {
        keyboard
            .surface()
            .is_some_and(|after| (after.y - before.y + 150).abs() <= 2)
    });
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(
        keyboard.session.compositor().on_screen_keyboard(None),
        "the keys gone"
    );
    let after = keyboard.surface().expect("the keyboard's surface");
    assert!(
        after.x >= 0 && after.x + after.width <= keyboard.display_width(),
        "{after:?}"
    );
}

#[test]
fn pulled_keys_dragged_partly_off_a_side_go_down() {
    let keyboard = Keyboard::start();
    let kept = keyboard.kept().floating_landscape;
    keyboard.pull_in();
    let surface = keyboard.surface().expect("the keyboard's surface");
    let handle = (
        surface.x + surface.width / 2,
        surface.y + surface.height - FLOATING_MARGIN.2 - BELOW - HANDLE / 2,
    );
    let to = (handle.0 - surface.x - surface.width / 2, handle.1);
    keyboard.swipe(&[(handle, to)]);
    wait_until("the keys down", || {
        !keyboard.session.compositor().on_screen_keyboard(None)
    });
    assert_eq!(keyboard.kept().floating_landscape, kept);
}

#[test]
fn a_mode_picked_on_keys_pulled_in_holds() {
    let keyboard = Keyboard::start();
    let display = keyboard.display_width();
    keyboard.pull_in();
    keyboard.choose(Mode::Docked);
    wait_until("the keys docked", || keyboard.width() == display);
    let compositor = keyboard.session.compositor();
    wait_until("the keys taking their room", || {
        let output = &compositor.outputs()[0];
        output.usable.height < output.height
    });
    assert!(compositor.on_screen_keyboard(None), "the keys down");
}

#[test]
fn the_login_screen_s_keys_are_docked_and_dark() {
    let keyboard = Keyboard::start_for_login_screen(
        Session::builder()
            .config::<groups::Keyboard>(|keyboard| keyboard.mode_landscape = KeysMode::Floating),
    );
    keyboard.bring_up();
    assert_eq!(keyboard.width(), keyboard.display_width());
    let (left, top, right, _) = keyboard.plate();
    let plate = keyboard
        .session
        .compositor()
        .screenshot()
        .pixel(i32::midpoint(left, right), top + TOOLS_DOWN);
    assert!(plate.iter().all(|&channel| channel < 0x60), "{plate:?}");
}

#[test]
fn split_the_keys_leave_the_middle_empty() {
    let keyboard = Keyboard::start();
    let editor = Window::open_with_text_field(keyboard.session.compositor(), "editor");
    keyboard.bring_up();
    keyboard.choose(Mode::Split);
    // T, docked, falls in the gap split.
    keyboard.tap(T);
    keyboard.tap(Q);
    editor.wait_typed("q");
}

#[test]
fn one_handed_the_keys_keep_to_a_side_and_go_over_to_the_other() {
    let keyboard = Keyboard::start();
    let editor = Window::open_with_text_field(keyboard.session.compositor(), "editor");
    keyboard.bring_up();
    keyboard.choose(Mode::OneHanded);
    std::thread::sleep(Duration::from_millis(300));
    keyboard.tap_in(Mode::OneHanded, Q);
    editor.wait_typed("q");

    // Beside the keys on the right: back to full width, then the other
    // side.
    let (x, y, _, height) = keyboard.keys(Mode::OneHanded);
    let middle = x / 2;
    keyboard.tap_at((middle, y + height / 2 + 22));
    wait_until("the side kept", || {
        keyboard.kept().one_handed_side == groups::Side::Left
    });
    std::thread::sleep(Duration::from_millis(300));
    let (left, ..) = keyboard.plate();
    let (x, y) = keyboard.at_in(Mode::Docked, W);
    // W, one-handed on the left, is as far in as Q would be on a whole
    // row a third as wide.
    let narrowed = left + SIDE + 6 * ONE_HANDED / 40;
    keyboard.tap_at((narrowed, y));
    editor.wait_typed("qw");
    assert!(x > narrowed, "{x} {narrowed}");
}

#[test]
fn resized_the_keys_along_the_bottom_grow_taller_and_stay_so() {
    let keyboard = Keyboard::start();
    let editor = Window::open_with_text_field(keyboard.session.compositor(), "editor");
    keyboard.bring_up();
    let before = keyboard.height();
    keyboard.tap_at(keyboard.tool(RESIZE));
    std::thread::sleep(Duration::from_millis(300));
    // Nothing types while the plate is framed.
    keyboard.tap(Q);
    // Anywhere on the frame, away from the grip on its top edge.
    let (x, y, _, _) = keyboard.keys(Mode::Docked);
    let taken = (x + 60, y + 80);
    keyboard.swipe(&[(taken, (taken.0, taken.1 - 60))]);
    wait_until("the keys as much taller as the finger went", || {
        (keyboard.height() - before - 60).abs() <= 4
    });
    keyboard.tap_at(keyboard.last_tool());
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(editor.typed(), "", "a key typed while resized");
    let kept = keyboard.kept().height_landscape;
    assert!(kept > 1.2, "{kept}");
    keyboard.tap(W);
    editor.wait_typed("w");
}

#[test]
fn resized_with_the_pointer_the_keys_grow_only_as_far_as_it_went() {
    let keyboard = Keyboard::start();
    keyboard.bring_up();
    let before = keyboard.height();
    keyboard.tap_at(keyboard.tool(RESIZE));
    std::thread::sleep(Duration::from_millis(300));
    let (x, y, width, _) = keyboard.keys(Mode::Docked);
    let handle = (x + width / 2, y + 20);
    let compositor = keyboard.session.compositor();
    compositor.drag(handle, (handle.0, handle.1 - 60));
    compositor.settle();
    // Held still, the pointer is told again where it is as the keys grow.
    std::thread::sleep(Duration::from_millis(500));
    let grew = keyboard.height() - before;
    assert!((grew - 60).abs() <= 4, "{grew}");
}

#[test]
fn resized_the_floating_keys_grow_from_the_corner_dragged() {
    let keyboard =
        Keyboard::start_with(Session::builder().config::<groups::Keyboard>(|keyboard| {
            keyboard.mode_landscape = KeysMode::Floating;
        }));
    keyboard.bring_up();
    let (width, height) = (keyboard.width(), keyboard.height());
    keyboard.tap_at(keyboard.tool(RESIZE));
    std::thread::sleep(Duration::from_millis(300));
    // The frame's bottom right corner, at the keys' bottom right.
    let (x, y, keys_width, keys_height) = keyboard.keys(Mode::Floating);
    let corner = (x + keys_width - 20, y + keys_height - 20);
    keyboard.swipe(&[(corner, (corner.0 + 100, corner.1 + 40))]);
    wait_until("the keys as much larger as the finger went", || {
        (keyboard.width() - width - 100).abs() <= 4 && (keyboard.height() - height - 40).abs() <= 4
    });
    let grown = (keyboard.width(), keyboard.height());
    keyboard.tap_at(keyboard.last_tool());
    wait_until("the size kept", || {
        keyboard.kept().floating_landscape != groups::FloatingKeys::default()
    });
    std::thread::sleep(Duration::from_millis(300));
    keyboard.session.compositor().settle();
    assert_eq!(
        (keyboard.width(), keyboard.height()),
        grown,
        "put back as Done was tapped"
    );
}

#[test]
fn resized_the_floating_keys_move_from_the_middle_of_the_frame() {
    let keyboard =
        Keyboard::start_with(Session::builder().config::<groups::Keyboard>(|keyboard| {
            keyboard.mode_landscape = KeysMode::Floating;
        }));
    keyboard.bring_up();
    let before = keyboard.surface().expect("the keyboard's surface");
    keyboard.tap_at(keyboard.tool(RESIZE));
    std::thread::sleep(Duration::from_millis(300));
    let (x, y, width, height) = keyboard.keys(Mode::Floating);
    let middle = (x + width / 2, y + height / 2);
    keyboard.swipe(&[(middle, (middle.0 - 80, middle.1 - 50))]);
    wait_until("the keys moved as far as the finger went", || {
        keyboard.surface().is_some_and(|after| {
            (after.x - before.x + 80).abs() <= 4
                && (after.y - before.y + 50).abs() <= 4
                && after.width == before.width
        })
    });
}

#[test]
fn the_emoji_page_types_an_emoji() {
    let keyboard = Keyboard::start();
    let editor = Window::open_with_text_field(keyboard.session.compositor(), "editor");
    keyboard.bring_up();
    keyboard.tap_at(keyboard.tool(EMOJI));
    std::thread::sleep(Duration::from_millis(300));
    let (x, y, _, _) = keyboard.keys(Mode::Docked);
    keyboard.tap_at((x + 24, y + 24));
    wait_until("an emoji typed", || {
        editor
            .typed()
            .chars()
            .next()
            .is_some_and(|c| u32::from(c) > 0x2000)
    });
}

#[test]
fn the_clipboard_page_types_what_the_shell_s_history_holds() {
    let keyboard = Keyboard::start();
    let held = std::sync::Arc::new(std::sync::Mutex::new(vec!["copied last", "copied first"]));
    let holding = std::sync::Arc::clone(&held);
    let shell = Service::builder("org.meridian.Shell")
        .object(
            HISTORY_PATH,
            r#"<node><interface name="org.meridian.ClipboardHistory">
                <method name="Entries"><arg type="as" direction="out"/></method>
                <method name="Clear"/>
                <signal name="Changed"/>
            </interface></node>"#,
            move |call| match call.method.as_str() {
                "Entries" => Ok(Reply::with(
                    (holding.lock().expect("history lock").clone(),),
                )),
                _ => Ok(Reply::empty()),
            },
        )
        .start(keyboard.session.session_bus().address());
    let editor = Window::open_with_text_field(keyboard.session.compositor(), "editor");
    keyboard.bring_up();
    keyboard.tap_at(keyboard.tool(CLIPBOARD));
    std::thread::sleep(Duration::from_millis(300));
    keyboard.session.compositor().settle();
    // The newest first, along the top of the page.
    let (x, y, width, _) = keyboard.keys(Mode::Docked);
    keyboard.tap_at((x + width / 2, y + 24));
    editor.wait_typed("copied last");
    // Read again when the history says it changed.
    held.lock().unwrap().insert(0, " and now");
    shell.emit(
        HISTORY_PATH,
        "org.meridian.ClipboardHistory",
        "Changed",
        &(),
    );
    std::thread::sleep(Duration::from_millis(300));
    keyboard.session.compositor().settle();
    keyboard.tap_at((x + width / 2, y + 24));
    editor.wait_typed("copied last and now");
    keyboard.tap((3, 10.5));
    wait_until("the history cleared", || shell.calls_to("Clear").len() == 1);
}

#[test]
fn a_letter_held_offers_its_accents_and_types_nothing_itself() {
    let keyboard = Keyboard::start();
    let editor = Window::open_with_text_field(keyboard.session.compositor(), "editor");
    keyboard.bring_up();
    let compositor = keyboard.session.compositor();
    let (x, y) = keyboard.at(S);
    let before = compositor.screenshot();
    keyboard.hold(S);
    // The accents over the row above the key.
    let shot = compositor.screenshot();
    let offered = (x - 60..x + 60)
        .step_by(4)
        .any(|across| shot.pixel(across, y - 50) != before.pixel(across, y - 50));
    compositor.touch(TouchAction::Up { finger: 0 });
    compositor.settle();
    assert!(offered, "no accents offered");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(editor.typed(), "", "the letter held typed");
    // Lifted where it was held, they stay to be tapped.
    keyboard.tap_at((x - FIRST_OF_S, y - ACCENTS_UP));
    editor.wait_typed("ß");
}

#[test]
fn a_letter_held_and_slid_onto_an_accent_types_it() {
    let keyboard = Keyboard::start();
    let editor = Window::open_with_text_field(keyboard.session.compositor(), "editor");
    keyboard.bring_up();
    let compositor = keyboard.session.compositor();
    let (x, y) = keyboard.at(E);
    keyboard.hold(E);
    // Past its digit onto the third accent, ê.
    let left = FIRST_OF_E - 3 * ACCENT;
    for step in 1..=5 {
        compositor.touch(TouchAction::Move {
            finger: 0,
            x: f64::from(x - left * step / 5),
            y: f64::from(y - ACCENTS_UP * step / 5),
        });
        std::thread::sleep(Duration::from_millis(16));
    }
    compositor.touch(TouchAction::Up { finger: 0 });
    compositor.settle();
    editor.wait_typed("ê");
    // And they are put away.
    keyboard.tap(Q);
    editor.wait_typed("êq");
}

#[test]
fn a_window_filling_the_display_is_fitted_once_the_keys_are_resized_not_on_the_way() {
    let keyboard = Keyboard::start();
    let compositor = keyboard.session.compositor();
    let _editor = Window::open_with_text_field(compositor, "editor");
    let editor = compositor.wait_window("editor").id;
    compositor.maximize(editor, true);
    keyboard.bring_up();
    let fitted = compositor.window(editor).height;
    keyboard.tap_at(keyboard.tool(RESIZE));
    std::thread::sleep(Duration::from_millis(300));
    let (x, y, width, _) = keyboard.keys(Mode::Docked);
    let (x, y) = (f64::from(x + width / 2), f64::from(y + 20));
    compositor.touch(TouchAction::Down { finger: 0, x, y });
    for step in 1..=12 {
        compositor.touch(TouchAction::Move {
            finger: 0,
            x,
            y: y - f64::from(step * 5),
        });
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(
            compositor.window(editor).height,
            fitted,
            "fitted on the way, at step {step}"
        );
    }
    compositor.touch(TouchAction::Up { finger: 0 });
    wait_until("the window fitted above the taller keys", || {
        compositor.window(editor).height < fitted - 40
    });
}

#[test]
fn keys_typed_on_after_a_resize_do_not_hold_the_window_back_from_fitting() {
    let keyboard = Keyboard::start();
    let compositor = keyboard.session.compositor();
    let _editor = Window::open_with_text_field(compositor, "editor");
    let editor = compositor.wait_window("editor").id;
    compositor.maximize(editor, true);
    keyboard.bring_up();
    let fitted = compositor.window(editor).height;
    keyboard.tap_at(keyboard.tool(RESIZE));
    std::thread::sleep(Duration::from_millis(300));
    let (x, y, width, _) = keyboard.keys(Mode::Docked);
    let (x, y) = (f64::from(x + width / 2), f64::from(y + 20));
    let done = keyboard.last_tool();
    let q = keyboard.at(Q);
    compositor.touch(TouchAction::Down { finger: 0, x, y });
    for step in 1..=6 {
        compositor.touch(TouchAction::Move {
            finger: 0,
            x,
            y: y - f64::from(step * 10),
        });
        std::thread::sleep(Duration::from_millis(16));
    }
    compositor.touch(TouchAction::Up { finger: 0 });
    // Done and typed on at once, each key pressed drawing the keys anew at
    // the height they settled on.
    compositor.tap_touch(done.0, done.1 - 60);
    for _ in 0..30 {
        std::thread::sleep(Duration::from_millis(50));
        compositor.tap_touch(q.0, q.1 - 60);
    }
    assert!(
        compositor.window(editor).height < fitted - 40,
        "not fitted while typing"
    );
}

#[test]
fn floating_keys_with_no_place_kept_stand_in_the_middle() {
    let keyboard =
        Keyboard::start_with(Session::builder().config::<groups::Keyboard>(|keyboard| {
            keyboard.mode_landscape = KeysMode::Floating;
        }));
    keyboard.bring_up();
    let display = keyboard.display_width();
    let (left, _, right, _) = keyboard.plate();
    assert!(
        (left - (display - right)).abs() <= 1,
        "plate from {left} to {right} on a display {display} wide"
    );
}

#[test]
fn the_floating_keys_follow_their_handle_and_stay_where_let_go() {
    let keyboard =
        Keyboard::start_with(Session::builder().config::<groups::Keyboard>(|keyboard| {
            keyboard.mode_landscape = KeysMode::Floating;
        }));
    keyboard.bring_up();
    let before = keyboard.surface().expect("the keyboard's surface");
    let (left, _, right, bottom) = keyboard.plate();
    let handle = (i32::midpoint(left, right), bottom - HANDLE / 2);
    keyboard.swipe(&[(handle, (handle.0 - 150, handle.1 - 80))]);
    wait_until("the keys moved as far as the finger", || {
        let after = keyboard.surface().expect("the keyboard's surface");
        (after.x - before.x + 150).abs() <= 2 && (after.y - before.y + 80).abs() <= 2
    });
    wait_until("the place kept", || {
        keyboard.kept().floating_landscape != groups::FloatingKeys::default()
    });
}

#[test]
fn gone_over_to_a_built_in_display_the_floating_keys_still_follow_their_handle() {
    let keyboard =
        Keyboard::start_with(Session::builder().config::<groups::Keyboard>(|keyboard| {
            keyboard.mode_landscape = KeysMode::Floating;
        }));
    let compositor = keyboard.session.compositor();
    let built_in = compositor.plug("eDP-1");
    wait_until("the keys on the built-in display", || {
        keyboard
            .surface()
            .is_some_and(|surface| surface.output == built_in.name)
    });
    keyboard.bring_up();
    let before = keyboard.surface().expect("the keyboard's surface");
    let (_, _, below) = FLOATING_MARGIN;
    let handle = (
        before.x + before.width / 2,
        before.y + before.height - below - HANDLE / 2,
    );
    compositor.drag(handle, (handle.0 - 150, handle.1 - 80));
    wait_until("the keys moved as far as the pointer", || {
        let after = keyboard.surface().expect("the keyboard's surface");
        (after.x - before.x + 150).abs() <= 2 && (after.y - before.y + 80).abs() <= 2
    });
}

#[test]
fn the_extra_keys_go_as_they_came_and_the_keys_are_as_tall_again() {
    let keyboard = Keyboard::start();
    keyboard.bring_up();
    let before = keyboard.surface().expect("the keyboard's surface");
    keyboard.show_extra_keys();
    wait_until("the keys taller by a row", || {
        keyboard
            .surface()
            .is_some_and(|surface| surface.height > before.height)
    });
    keyboard.tap_at(keyboard.tool(EXTRA_KEYS));
    wait_until("the row of extra keys gone", || !keyboard.kept().extra_keys);
    wait_until("the keys as tall as before", || {
        keyboard
            .surface()
            .is_some_and(|surface| surface.height == before.height)
    });
}

#[test]
fn a_terminal_s_field_has_the_extra_keys_and_the_slash() {
    let keyboard = Keyboard::start();
    let compositor = keyboard.session.compositor();
    let _editor = Window::open_with_text_field(compositor, "editor");
    keyboard.bring_up();
    let height = keyboard.height();
    let terminal = Window::open_with_terminal_field(compositor, "terminal");
    keyboard.bring_up();
    wait_until("the keys taller by a row", || keyboard.height() > height);
    assert!(!keyboard.kept().extra_keys);
    let (widest, rows) = LETTERS;
    keyboard.grid.set((widest, rows + 1.0));
    keyboard.tap((0, 18.0));
    keyboard.tap((4, 12.0));
    terminal.wait_typed("~/");
}

#[test]
fn control_held_down_holds_for_every_key_tapped_meanwhile() {
    let keyboard = Keyboard::start();
    let window = Window::open(keyboard.session.compositor(), "terminal");
    keyboard.bring_up();
    keyboard.show_extra_keys();
    assert!(keyboard.kept().extra_keys);
    let below = |(row, across): (usize, f64)| (row + 1, across);
    keyboard.finger_down(0, EXTRA_CONTROL);
    keyboard.finger_down(1, below(E));
    keyboard.finger_up(1);
    keyboard.finger_down(1, below(W));
    keyboard.finger_up(1);
    keyboard.finger_up(0);
    keyboard.tap(below(Q));
    window.wait_pressed(&["Control+e", "Control+w", "q"]);
}

#[test]
fn control_tapped_holds_for_one_key_and_tapped_twice_until_tapped_again() {
    let keyboard = Keyboard::start();
    let window = Window::open(keyboard.session.compositor(), "terminal");
    keyboard.bring_up();
    keyboard.show_extra_keys();
    let below = |(row, across): (usize, f64)| (row + 1, across);
    keyboard.tap(EXTRA_CONTROL);
    keyboard.tap(below(Q));
    keyboard.tap(below(W));
    keyboard.tap(EXTRA_CONTROL);
    keyboard.tap(EXTRA_CONTROL);
    keyboard.tap(below(E));
    keyboard.tap(below(T));
    keyboard.tap(EXTRA_CONTROL);
    keyboard.tap(below(Q));
    window.wait_pressed(&["Control+q", "w", "Control+e", "Control+t", "q"]);
}

#[test]
fn the_control_page_has_the_function_keys_and_shift_for_the_arrows() {
    let keyboard = Keyboard::start();
    let window = Window::open(keyboard.session.compositor(), "terminal");
    keyboard.bring_up();
    keyboard.tap(NUMBERS);
    keyboard.tap(CONTROLS);
    keyboard.grid.set(CONTROL_KEYS);
    keyboard.tap(F5);
    keyboard.tap(CONTROL_SHIFT);
    keyboard.tap(LEFT);
    keyboard.tap(LEFT);
    window.wait_pressed(&["F5", "Shift+Left", "Left"]);
}

#[test]
fn a_top_letter_held_types_its_digit_and_the_number_row_types_them_at_once() {
    let keyboard = Keyboard::start();
    let window = Window::open(keyboard.session.compositor(), "terminal");
    keyboard.bring_up();
    keyboard.hold(Q);
    keyboard.finger_up(0);
    window.wait_typed("1");
    keyboard.change(|keyboard| keyboard.number_row = true);
    keyboard.grid.set((40.0, 5.0));
    keyboard.tap((0, 6.0));
    keyboard.tap((1, 2.0));
    window.wait_typed("12q");
}

#[test]
fn docked_the_keys_keep_the_room_windows_keep_from_the_sides() {
    let keyboard = Keyboard::start();
    let editor = Window::open_with_text_field(keyboard.session.compositor(), "editor");
    keyboard.bring_up();
    let (_, y) = keyboard.at(Q);
    // On Q of a plate reaching the side, in the room kept on this one.
    let by_the_side = (SIDE + 2, y);
    keyboard.tap_at(by_the_side);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(editor.typed(), "", "the keys reach the display's side");

    (keyboard.session.config())
        .update(|windows: &mut Windows| windows.edge_tiling = false)
        .expect("the window settings written");
    keyboard.docked_gap.set(0);
    std::thread::sleep(Duration::from_millis(300));
    keyboard.session.compositor().settle();
    keyboard.tap_at(by_the_side);
    editor.wait_typed("q");
}

#[test]
fn docked_keys_reaching_the_display_s_edges_are_square() {
    let keyboard = Keyboard::start();
    let _editor = Window::open_with_text_field(keyboard.session.compositor(), "editor");
    keyboard.bring_up();
    // The plate's top left pixel, against the backdrop far above it.
    let corner_shows_behind = || {
        let (left, top, _, _) = keyboard.whole_plate();
        let shot = keyboard.session.compositor().screenshot();
        let (corner, behind) = (
            shot.pixel(left + 1, top + 1),
            shot.pixel(left + 1, top - 60),
        );
        corner
            .iter()
            .zip(behind)
            .all(|(&corner, behind)| corner.abs_diff(behind) <= 6)
    };
    assert!(corner_shows_behind(), "a square corner keeping room");

    (keyboard.session.config())
        .update(|windows: &mut Windows| windows.edge_tiling = false)
        .expect("the window settings written");
    keyboard.docked_gap.set(0);
    std::thread::sleep(Duration::from_millis(300));
    keyboard.session.compositor().settle();
    assert!(
        !corner_shows_behind(),
        "a round corner at the display's edge"
    );
}

#[test]
fn the_pin_keeps_the_keys_up_and_lets_them_go() {
    let keyboard = Keyboard::start();
    keyboard.bring_up();
    let pinned = || {
        (keyboard.session.config())
            .get::<groups::Toggles>()
            .on_screen_keyboard_pinned
    };
    let (x, y) = keyboard.last_tool();
    keyboard.tap_at((x - TOOL, y));
    wait_until("the keys pinned", pinned);
    keyboard.tap_at((x - TOOL, y));
    wait_until("the keys let go", || !pinned());
}

#[test]
fn the_pages_leave_the_floating_keys_their_size_and_they_resize_after_them() {
    let keyboard =
        Keyboard::start_with(Session::builder().config::<groups::Keyboard>(|keyboard| {
            keyboard.mode_landscape = KeysMode::Floating;
        }));
    keyboard.bring_up();
    let pages_shown = || {
        let size = (keyboard.width(), keyboard.height());
        for page in [EMOJI, CLIPBOARD] {
            keyboard.tap_at(keyboard.tool(page));
            std::thread::sleep(Duration::from_millis(300));
            keyboard.session.compositor().settle();
            assert_eq!(
                (keyboard.width(), keyboard.height()),
                size,
                "on page {page}"
            );
            keyboard.tap_at(keyboard.tool(page));
            std::thread::sleep(Duration::from_millis(300));
        }
    };
    pages_shown();
    let before = keyboard.width();
    keyboard.tap_at(keyboard.tool(RESIZE));
    std::thread::sleep(Duration::from_millis(300));
    let (x, y, width, height) = keyboard.keys(Mode::Floating);
    let corner = (x + width - 20, y + height - 20);
    // Past the narrowest the toolbar lets them be.
    keyboard.swipe(&[(corner, (corner.0 - 200, corner.1))]);
    wait_until("the keys at their narrowest", || {
        keyboard.width() == NARROWEST + 2 * SIDE + FLOATING_MARGIN.0 + FLOATING_MARGIN.1
    });
    // Out again from the narrowest, at once.
    let (x, y, width, height) = keyboard.keys(Mode::Floating);
    let corner = (x + width - 20, y + height - 20);
    keyboard.swipe(&[(corner, (corner.0 + 30, corner.1))]);
    wait_until("the keys as much wider as the finger went", || {
        (keyboard.width() - NARROWEST - 2 * SIDE - 24 - 30).abs() <= 4
    });
    keyboard.tap_at(keyboard.last_tool());
    std::thread::sleep(Duration::from_millis(300));
    assert!(keyboard.width() < before);
    pages_shown();
}

#[test]
fn centred_the_keys_keep_to_the_middle_and_widen_at_both_sides() {
    let keyboard = Keyboard::start();
    let editor = Window::open_with_text_field(keyboard.session.compositor(), "editor");
    keyboard.bring_up();
    let docked_q = keyboard.at(Q);
    keyboard.choose(Mode::Centred);
    keyboard.centred.set(Some(CENTRED));
    assert_eq!(keyboard.width(), keyboard.display_width());
    keyboard.tap_at(docked_q);
    keyboard.tap_in(Mode::Centred, Q);
    editor.wait_typed("q");
    assert_eq!(keyboard.kept().mode_landscape, KeysMode::Centred);
    // The word ended, the toolbar has its buttons again.
    keyboard.tap_in(Mode::Centred, SPACE);
    editor.wait_typed("q ");

    let height = keyboard.height();
    keyboard.tap_at(keyboard.tool(RESIZE));
    std::thread::sleep(Duration::from_millis(300));
    let (x, y, width, keys_height) = keyboard.keys(Mode::Centred);
    let side = (x + width - 10, y + keys_height / 2);
    keyboard.swipe(&[(side, (side.0 + 50, side.1))]);
    std::thread::sleep(Duration::from_millis(300));
    keyboard.session.compositor().settle();
    assert_eq!(keyboard.height(), height, "taller by a side");
    keyboard.centred.set(Some(CENTRED + 100));
    let middle = (x + width / 2, y + keys_height / 2);
    keyboard.swipe(&[(middle, (middle.0, middle.1 - 40))]);
    wait_until("the keys as much taller as the finger went", || {
        (keyboard.height() - height - 40).abs() <= 4
    });
    keyboard.tap_at(keyboard.last_tool());
    wait_until("the width kept", || {
        keyboard.kept().centred_width_landscape == u32::try_from(CENTRED + 100).ok()
    });
    std::thread::sleep(Duration::from_millis(300));
    keyboard.session.compositor().settle();
    keyboard.tap_in(Mode::Centred, W);
    editor.wait_typed("q w");
}

#[test]
fn a_window_s_edge_behind_the_keys_does_not_read_through_them() {
    let keyboard = Keyboard::start_with(Session::builder().size(960, 640).glass());
    let compositor = keyboard.session.compositor();
    let _editor = Window::open_with_text_field(compositor, "editor");
    keyboard.bring_up();
    // Its left edge under the top of the plate.
    let id = compositor.wait_window("editor").id;
    compositor.move_window(id, 300, 380);
    compositor.settle();
    let across = || {
        let shot = compositor.screenshot();
        shot.pixel(285, 412)[0].abs_diff(shot.pixel(315, 412)[0])
    };
    wait_until("the edge frosted away", || across() < 40);
}

fn hold_until_repeating(keyboard: &Keyboard, window: &Window, (x, y): (i32, i32)) {
    let before = window.keys().len();
    let compositor = keyboard.session.compositor();
    compositor.touch(TouchAction::Down {
        finger: 0,
        x: f64::from(x),
        y: f64::from(y),
    });
    compositor.settle();
    wait_until("backspace started repeating", || {
        window.keys().len() >= before + 3
    });
}

fn tap_second_finger(keyboard: &Keyboard, (x, y): (i32, i32)) {
    let compositor = keyboard.session.compositor();
    compositor.touch(TouchAction::Down {
        finger: 1,
        x: f64::from(x),
        y: f64::from(y),
    });
    compositor.settle();
    compositor.touch(TouchAction::Up { finger: 1 });
    compositor.settle();
}

fn assert_repeat_stopped(window: &Window, context: &str) {
    std::thread::sleep(Duration::from_millis(120));
    let after = window.keys().len();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        window.keys().len(),
        after,
        "backspace kept repeating after {context}"
    );
}

#[test]
fn backspace_repeat_stops_on_resize_and_page_switch() {
    let keyboard = Keyboard::start();
    let editor = Window::open_with_text_field(keyboard.session.compositor(), "editor");
    keyboard.bring_up();

    hold_until_repeating(&keyboard, &editor, keyboard.at(BACKSPACE));
    tap_second_finger(&keyboard, keyboard.tool(RESIZE));
    keyboard.finger_up(0);
    assert_repeat_stopped(&editor, "entering resize");
    keyboard.tap_at(keyboard.last_tool());
    std::thread::sleep(Duration::from_millis(300));

    keyboard.tap_at(keyboard.tool(EMOJI));
    std::thread::sleep(Duration::from_millis(300));
    hold_until_repeating(&keyboard, &editor, keyboard.at((3, 37.0)));
    tap_second_finger(&keyboard, keyboard.at((3, 3.0)));
    keyboard.finger_up(0);
    assert_repeat_stopped(&editor, "tapping ABC from emoji page");
    std::thread::sleep(Duration::from_millis(300));

    keyboard.tap_at(keyboard.tool(EMOJI));
    std::thread::sleep(Duration::from_millis(300));
    hold_until_repeating(&keyboard, &editor, keyboard.at((3, 37.0)));
    tap_second_finger(&keyboard, keyboard.tool(EMOJI));
    keyboard.finger_up(0);
    assert_repeat_stopped(&editor, "toggling emoji toolbar button");
}

#[test]
fn backspace_repeat_stops_when_text_field_loses_focus() {
    let keyboard = Keyboard::start();
    let editor = Window::open_with_text_field(keyboard.session.compositor(), "editor");
    keyboard.bring_up();

    hold_until_repeating(&keyboard, &editor, keyboard.at(BACKSPACE));
    let other = Window::open(keyboard.session.compositor(), "other");
    keyboard.session.compositor().settle();
    assert_repeat_stopped(&other, "text field deactivation");
    keyboard.finger_up(0);
}

#[test]
fn choosing_floating_mode_after_pull_in_clears_pulled_state() {
    let keyboard = Keyboard::start();
    keyboard.pull_in();
    keyboard.choose(Mode::Floating);
    assert_eq!(keyboard.kept().mode_landscape, KeysMode::Floating);
    let surface = keyboard.surface().expect("the keyboard's surface");
    let handle = (
        surface.x + surface.width / 2,
        surface.y + surface.height - FLOATING_MARGIN.2 - BELOW - HANDLE / 2,
    );
    let to = (handle.0 - surface.x - surface.width / 2, handle.1);
    keyboard.swipe(&[(handle, to)]);
    std::thread::sleep(Duration::from_millis(300));
    keyboard.session.compositor().settle();
    assert!(
        keyboard.session.compositor().on_screen_keyboard(None),
        "explicitly chosen floating mode must not dismiss when dragged to an edge"
    );
    let after = keyboard.surface().expect("the keyboard's surface");
    assert!(
        after.x >= 0,
        "floating surface went off left edge: {after:?}"
    );
}

#[test]
fn resized_floating_keys_stay_within_display_bounds() {
    let keyboard =
        Keyboard::start_with(Session::builder().config::<groups::Keyboard>(|keyboard| {
            keyboard.mode_landscape = KeysMode::Floating;
            keyboard.floating_landscape = groups::FloatingKeys {
                left: Some(20),
                bottom: Some(20),
                width: Some(380),
                row: Some(44),
            };
        }));
    let output = &keyboard.session.compositor().outputs()[0];
    let (display_width, display_height) = (output.width, output.height);
    keyboard.bring_up();
    keyboard.tap_at(keyboard.tool(RESIZE));
    std::thread::sleep(Duration::from_millis(300));

    let (x, y, _, keys_height) = keyboard.keys(Mode::Floating);
    let corner = (x + 20, y + keys_height - 20);
    keyboard.swipe(&[(corner, (2, display_height - 2))]);
    std::thread::sleep(Duration::from_millis(300));
    keyboard.session.compositor().settle();

    let during = keyboard.surface().expect("surface while resizing");
    assert!(
        during.x >= 0
            && during.y >= 0
            && during.x + during.width <= display_width
            && during.y + during.height <= display_height,
        "floating surface left display bounds while resizing: {during:?}"
    );

    keyboard.tap_at(keyboard.last_tool());
    wait_until("resized floating layout kept", || {
        keyboard.kept().floating_landscape.left != Some(20)
            || keyboard.kept().floating_landscape.bottom != Some(20)
    });
    let kept = keyboard.kept().floating_landscape;
    assert!(
        kept.left.is_some_and(|left| left >= 0),
        "persisted negative left margin: {kept:?}"
    );
    assert!(
        kept.bottom.is_some_and(|bottom| bottom >= 0),
        "persisted negative bottom margin: {kept:?}"
    );
}

#[test]
fn login_screen_hides_session_tools_and_never_writes_settings() {
    let keyboard = Keyboard::start_for_login_screen(Session::builder());
    let editor = Window::open_with_text_field(keyboard.session.compositor(), "editor");
    keyboard.bring_up();

    keyboard.tap_at(keyboard.tool(2));
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        !keyboard.kept().extra_keys,
        "login screen must not expose or persist extra-keys toggle"
    );

    let (hide_x, hide_y) = keyboard.last_tool();
    keyboard.tap_at((hide_x - TOOL, hide_y));
    std::thread::sleep(Duration::from_millis(200));
    let toggles: groups::Toggles = keyboard.session.config().get();
    assert!(
        !toggles.on_screen_keyboard_pinned,
        "login screen must not expose or persist pin toggle"
    );

    keyboard.tap_at(keyboard.tool(0));
    std::thread::sleep(Duration::from_millis(500));
    let (x, y, _, _) = keyboard.keys(Mode::Docked);
    keyboard.tap_at((x + 24, y + 24));
    wait_until("login screen emoji typed", || {
        editor
            .typed()
            .chars()
            .next()
            .is_some_and(|c| u32::from(c) > 0x2000)
    });
    std::thread::sleep(Duration::from_millis(200));
    let picked: groups::PickedEmoji = keyboard.session.config().get();
    assert!(
        picked.recent.is_empty(),
        "login screen must not persist picked emoji: {:?}",
        picked.recent
    );
}
