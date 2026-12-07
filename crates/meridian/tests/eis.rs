#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

use crate::support;
use meridian::config::BackendKind;
use meridian::geometry::Size;

use support::{
    Heard, Session, Solid,
    eis::{Described, Emulator, Granted, Target},
    heard::{Pointing, Touching},
    solid::Running,
    toplevels::{Listed, list},
};

const WIDTH: i32 = 400;
const HEIGHT: i32 = 300;
const BTN_LEFT: u32 = 272;
const BTN_RIGHT: u32 = 273;
const KEY_A: u32 = 30;
const KEY_B: u32 = 48;
const KEY_LEFTSHIFT: u32 = 42;

struct Probe {
    session: Session,
    client: Running,
    surface: (i32, i32),
}

impl Probe {
    fn start() -> Self {
        let session = Session::configured(|config| {
            config.backend = BackendKind::Headless { outputs: 2 };
            config.output_size = Some(Size::from((960, 640)));
        });
        let (client, window) = session.open_window(
            Solid::new("probe", 0x3584E4)
                .size(WIDTH, HEIGHT)
                .hearing_pointer(),
        );
        let mut probe = Self {
            session,
            client,
            surface: (0, 0),
        };
        probe.place(window.id, 100, 100);
        probe
    }

    fn place(&mut self, id: meridian::WindowId, x: i32, y: i32) {
        self.session.move_window(id, x, y);
        self.session.focus(id);
        self.session.settle();
        let window = self.session.window(id);
        self.surface = (window.x, window.y + window.height - HEIGHT);
    }

    fn at(&self, x: i32, y: i32) -> (f32, f32) {
        ((self.surface.0 + x) as f32, (self.surface.1 + y) as f32)
    }

    fn emulator(&self, granted: Granted, targets: &[Target]) -> Emulator {
        Emulator::connect(self.session.connect(), granted, targets)
    }

    /// What the window heard since a mark, once the session settled.
    fn heard_since(&self, mark: usize) -> Vec<Heard> {
        self.session.settle();
        self.client.heard().heard().split_off(mark)
    }

    fn identifier(&self) -> String {
        let lister = list(self.session.connect());
        match lister.heard().wait_for(
            "the probe listed",
            |listed| matches!(listed, Listed::Toplevel { app_id, .. } if app_id == "probe"),
        ) {
            Listed::Toplevel { identifier, .. } => identifier,
            Listed::Closed { .. } | Listed::Finished => unreachable!(),
        }
    }
}

fn pointing(heard: &[Heard]) -> Vec<Pointing> {
    heard
        .iter()
        .filter_map(|heard| match heard {
            Heard::Pointer(pointing) => Some(pointing.clone()),
            _ => None,
        })
        .collect()
}

fn touches(heard: &[Heard]) -> Vec<Touching> {
    let mut ids = Vec::new();
    let mut number = |id: i32| {
        let index = ids.iter().position(|&seen| seen == id).unwrap_or_else(|| {
            ids.push(id);
            ids.len() - 1
        });
        i32::try_from(index).unwrap() + 1
    };
    heard
        .iter()
        .filter_map(|heard| match heard {
            Heard::Touch(touching) => Some(match *touching {
                Touching::Down { id, x, y } => Touching::Down {
                    id: number(id),
                    x,
                    y,
                },
                Touching::Motion { id, x, y } => Touching::Motion {
                    id: number(id),
                    x,
                    y,
                },
                Touching::Up { id } => Touching::Up { id: number(id) },
                Touching::Cancel => Touching::Cancel,
            }),
            _ => None,
        })
        .collect()
}

fn keys(heard: &[Heard]) -> Vec<(u32, bool)> {
    heard
        .iter()
        .filter_map(|heard| match heard {
            Heard::Key { code, pressed } => Some((*code, *pressed)),
            _ => None,
        })
        .collect()
}

fn absolute(devices: &[Described]) -> Vec<Described> {
    devices
        .iter()
        .filter(|device| {
            device
                .capabilities
                .contains(&reis::event::DeviceCapability::PointerAbsolute)
        })
        .cloned()
        .collect()
}

#[test]
fn without_targets_one_absolute_device_covers_every_output() {
    let probe = Probe::start();
    let mut emulator = probe.emulator(Granted::Pointer | Granted::Keyboard, &[]);
    let devices = absolute(&emulator.devices());
    assert_eq!(devices.len(), 1, "{devices:?}");
    let mut regions: Vec<_> = devices[0]
        .regions
        .iter()
        .map(|(offset, size, _)| (*offset, *size))
        .collect();
    regions.sort_unstable();
    let mut outputs: Vec<_> = probe
        .session
        .outputs()
        .iter()
        .map(|output| {
            (
                (output.x.unsigned_abs(), output.y.unsigned_abs()),
                (output.width.unsigned_abs(), output.height.unsigned_abs()),
            )
        })
        .collect();
    outputs.sort_unstable();
    assert_eq!(regions, outputs);

    let mark = probe.client.heard().mark();
    let (x, y) = probe.at(50, 14);
    assert!(emulator.move_to(x, y, None));
    assert!(pointing(&probe.heard_since(mark)).contains(&Pointing::Motion(50.0, 14.0)));
}

#[test]
fn motion_buttons_keys_text_and_scrolling_arrive() {
    let probe = Probe::start();
    let mut emulator = probe.emulator(Granted::Pointer | Granted::Keyboard, &[]);
    let mark = probe.client.heard().mark();
    let (x, y) = probe.at(50, 14);
    assert!(emulator.move_to(x, y, None));
    assert!(emulator.move_by(10.0, 5.0));
    assert!(emulator.click(BTN_LEFT));
    assert!(emulator.tap(KEY_A));
    assert!(emulator.keysym(0x41));
    assert!(emulator.text("hi"));
    assert!(emulator.scroll(0.0, 10.0));
    assert!(emulator.scroll_discrete(0, 120));
    let heard = probe.heard_since(mark);

    let pointed = pointing(&heard);
    let expected = [
        Pointing::Motion(60.0, 19.0),
        Pointing::Button {
            button: BTN_LEFT,
            pressed: true,
        },
        Pointing::Button {
            button: BTN_LEFT,
            pressed: false,
        },
        Pointing::Axis {
            vertical: true,
            value: 10.0,
        },
        Pointing::AxisStop { vertical: true },
        Pointing::Axis120 {
            vertical: true,
            value: 120,
        },
    ];
    let mut remaining = pointed.iter();
    for wanted in &expected {
        assert!(
            remaining.any(|pointing| pointing == wanted),
            "{wanted:?} missing or out of order in {pointed:?}"
        );
    }

    let keys = keys(&heard);
    let expected = [
        (KEY_A, true),
        (KEY_A, false),
        // A capital A: shift around the key.
        (KEY_LEFTSHIFT, true),
        (KEY_A, true),
        (KEY_LEFTSHIFT, false),
    ];
    let mut remaining = keys.iter();
    for wanted in &expected {
        assert!(
            remaining.any(|key| key == wanted),
            "{wanted:?} missing or out of order in {keys:?}"
        );
    }
    assert!(
        probe.client.heard().typed().ends_with("aAhi"),
        "{}",
        probe.client.heard().typed()
    );
}

#[test]
fn a_motion_that_is_no_number_leaves_the_pointer_where_it_is() {
    let probe = Probe::start();
    let mut emulator = probe.emulator(Granted::Pointer, &[]);
    let mark = probe.client.heard().mark();
    let (x, y) = probe.at(50, 14);
    assert!(emulator.move_to(x, y, None));
    assert!(emulator.move_by(f32::NAN, 5.0));
    assert!(emulator.move_by(f32::INFINITY, 0.0));
    assert!(emulator.move_by(10.0, 5.0));
    let pointed = pointing(&probe.heard_since(mark));
    assert!(
        pointed.contains(&Pointing::Motion(60.0, 19.0)),
        "{pointed:?}"
    );
}

#[test]
fn a_window_target_is_a_region_the_size_of_its_surface() {
    let probe = Probe::start();
    let identifier = probe.identifier();
    let mut emulator = probe.emulator(Granted::Pointer, &[Target::Toplevel(&identifier, "window")]);
    let devices = absolute(&emulator.devices());
    assert_eq!(devices.len(), 1, "{devices:?}");
    assert_eq!(
        devices[0].regions,
        [(
            (0, 0),
            (WIDTH.unsigned_abs(), HEIGHT.unsigned_abs()),
            Some("window".to_owned())
        )]
    );
    let mark = probe.client.heard().mark();
    assert!(emulator.move_to(20.0, 30.0, Some("window")));
    assert!(pointing(&probe.heard_since(mark)).contains(&Pointing::Motion(20.0, 30.0)));
}

#[test]
fn an_output_target_is_a_region_of_its_own() {
    let mut probe = Probe::start();
    let mut outputs = probe.session.outputs();
    outputs.sort_by_key(|output| output.x);
    let right = outputs[1].clone();
    let id = probe.session.windows()[0].id;
    probe.place(id, right.x + 100, 100);
    let mut emulator = probe.emulator(Granted::Pointer, &[Target::Output(&right.name, "screen")]);
    let devices = absolute(&emulator.devices());
    assert_eq!(
        devices[0].regions,
        [(
            (0, 0),
            (right.width.unsigned_abs(), right.height.unsigned_abs()),
            Some("screen".to_owned())
        )]
    );
    let mark = probe.client.heard().mark();
    assert!(emulator.move_to(150.0, 160.0, Some("screen")));
    let (x, y) = (probe.surface.0 - right.x, probe.surface.1 - right.y);
    let wanted = Pointing::Motion(f64::from(150 - x), f64::from(160 - y));
    assert!(pointing(&probe.heard_since(mark)).contains(&wanted));
}

#[test]
fn a_pointer_only_session_has_no_keyboard() {
    let probe = Probe::start();
    let mut emulator = probe.emulator(Granted::Pointer, &[]);
    assert!(emulator.devices().iter().all(|device| {
        !device
            .capabilities
            .contains(&reis::event::DeviceCapability::Keyboard)
    }));
    let mark = probe.client.heard().mark();
    assert!(!emulator.tap(KEY_A));
    assert!(keys(&probe.heard_since(mark)).is_empty());
}

#[test]
fn the_keyboard_comes_with_the_keymap_keys_go_through() {
    let probe = Probe::start();
    let emulator = probe.emulator(Granted::Keyboard, &[]);
    let devices = emulator.devices();
    let keyboard = devices
        .iter()
        .find(|device| {
            device
                .capabilities
                .contains(&reis::event::DeviceCapability::Keyboard)
        })
        .expect("a keyboard");
    assert!(keyboard.keymap);
}

#[test]
fn ctrl_alt_function_keys_go_to_the_window_rather_than_switching_terminals() {
    const KEY_LEFTCTRL: u32 = 29;
    const KEY_LEFTALT: u32 = 56;
    const KEY_F2: u32 = 60;
    let probe = Probe::start();
    let mut emulator = probe.emulator(Granted::Keyboard, &[]);
    let mark = probe.client.heard().mark();
    assert!(emulator.chord(&[KEY_LEFTCTRL, KEY_LEFTALT, KEY_F2]));
    assert!(keys(&probe.heard_since(mark)).contains(&(KEY_F2, true)));
}

#[test]
fn a_key_still_held_when_the_session_ends_is_let_go() {
    let probe = Probe::start();
    let mut emulator = probe.emulator(Granted::Keyboard, &[]);
    let mark = probe.client.heard().mark();
    assert!(emulator.key(KEY_LEFTSHIFT, true));
    drop(emulator);
    probe
        .client
        .heard()
        .wait_since(mark, "the key let go", |heard| {
            *heard
                == Heard::Key {
                    code: KEY_LEFTSHIFT,
                    pressed: false,
                }
        });
    assert_eq!(
        keys(&probe.heard_since(mark)),
        [(KEY_LEFTSHIFT, true), (KEY_LEFTSHIFT, false)]
    );
}

#[test]
fn a_shared_window_resized_gets_a_region_of_its_new_size() {
    let probe = Probe::start();
    let identifier = probe.identifier();
    let mut emulator = probe.emulator(Granted::Pointer, &[Target::Toplevel(&identifier, "window")]);
    let id = probe.session.windows()[0].id;
    let before = probe.session.window(id);
    probe.session.request(meridian::control::Request::Resize {
        window: id,
        width: before.width + 100,
        height: before.height + 50,
    });
    probe.session.settle();
    let wanted = ((WIDTH + 100).unsigned_abs(), (HEIGHT + 50).unsigned_abs());
    support::wait_until(
        || {
            emulator.settle();
            absolute(&emulator.devices()).first().is_some_and(|device| {
                device
                    .regions
                    .first()
                    .is_some_and(|region| region.1 == wanted)
            })
        },
        "a region of the new size",
    );
}

impl Probe {
    fn fingers(&self, targets: &[Target]) -> Emulator {
        self.emulator(Granted::Touchscreen, targets)
    }

    fn titlebar(&self, dx: i32) -> (f32, f32) {
        let window = &self.session.windows()[0];
        let titlebar = window.height - HEIGHT;
        (
            (window.x + window.width / 2 + dx) as f32,
            (window.y + titlebar / 2) as f32,
        )
    }
}

#[test]
fn a_touch_session_has_touch_and_nothing_else() {
    let probe = Probe::start();
    let fingers = probe.fingers(&[]);
    let devices = fingers.devices();
    assert_eq!(devices.len(), 1, "{devices:?}");
    assert_eq!(
        devices[0].capabilities,
        [reis::event::DeviceCapability::Touch]
    );
    let pointer = probe.emulator(Granted::Pointer, &[]);
    assert!(pointer.devices().iter().all(|device| {
        !device
            .capabilities
            .contains(&reis::event::DeviceCapability::Touch)
    }));
}

#[test]
fn a_finger_in_a_window_target() {
    let probe = Probe::start();
    let identifier = probe.identifier();
    let mut fingers = probe.fingers(&[Target::Toplevel(&identifier, "window")]);
    let mark = probe.client.heard().mark();
    assert!(fingers.touch_down(1, 20.0, 30.0, Some("window")));
    assert!(fingers.touch_move(1, 40.0, 50.0));
    assert!(fingers.touch_up(1));
    assert_eq!(
        touches(&probe.heard_since(mark)),
        [
            Touching::Down {
                id: 1,
                x: 20.0,
                y: 30.0
            },
            Touching::Motion {
                id: 1,
                x: 40.0,
                y: 50.0
            },
            Touching::Up { id: 1 },
        ]
    );
}

#[test]
fn two_fingers_over_the_layout() {
    let probe = Probe::start();
    let mut fingers = probe.fingers(&[]);
    let mark = probe.client.heard().mark();
    let ((x1, y1), (x2, y2)) = (probe.at(50, 54), probe.at(150, 74));
    assert!(fingers.touch_down(7, x1, y1, None));
    assert!(fingers.touch_down(9, x2, y2, None));
    assert!(fingers.touch_move(9, x2 + 10.0, y2 + 10.0));
    assert!(fingers.touch_up(7));
    assert!(fingers.touch_up(9));
    assert_eq!(
        touches(&probe.heard_since(mark)),
        [
            Touching::Down {
                id: 1,
                x: 50.0,
                y: 54.0
            },
            Touching::Down {
                id: 2,
                x: 150.0,
                y: 74.0
            },
            Touching::Motion {
                id: 2,
                x: 160.0,
                y: 84.0
            },
            Touching::Up { id: 1 },
            Touching::Up { id: 2 },
        ]
    );
}

#[test]
fn a_finger_dragged_out_of_the_window_stays_with_it() {
    let probe = Probe::start();
    let mut fingers = probe.fingers(&[]);
    let mark = probe.client.heard().mark();
    let ((x, y), (to_x, to_y)) = (probe.at(50, 54), probe.at(600, 454));
    assert!(fingers.touch_down(1, x, y, None));
    assert!(fingers.touch_move(1, to_x, to_y));
    assert!(fingers.touch_up(1));
    assert_eq!(
        touches(&probe.heard_since(mark)),
        [
            Touching::Down {
                id: 1,
                x: 50.0,
                y: 54.0
            },
            Touching::Motion {
                id: 1,
                x: 600.0,
                y: 454.0
            },
            Touching::Up { id: 1 },
        ]
    );
}

fn assert_cancelled(touches: &[Touching]) {
    assert_eq!(
        touches.first(),
        Some(&Touching::Down {
            id: 1,
            x: 50.0,
            y: 54.0
        }),
        "{touches:?}"
    );
    assert_eq!(touches.last(), Some(&Touching::Cancel), "{touches:?}");
    assert!(
        !touches
            .iter()
            .any(|touching| matches!(touching, Touching::Up { .. })),
        "{touches:?}"
    );
}

#[test]
fn a_cancelled_finger_and_one_left_down_are_cancelled() {
    let probe = Probe::start();
    let (x, y) = probe.at(50, 54);

    let mut fingers = probe.fingers(&[]);
    let mark = probe.client.heard().mark();
    assert!(fingers.touch_down(1, x, y, None));
    assert!(fingers.touch_cancel(1));
    probe
        .client
        .heard()
        .wait_since(mark, "the finger cancelled", |heard| {
            *heard == Heard::Touch(Touching::Cancel)
        });
    assert_cancelled(&touches(&probe.heard_since(mark)));
    drop(fingers);

    let mut fingers = probe.fingers(&[]);
    let mark = probe.client.heard().mark();
    assert!(fingers.touch_down(1, x, y, None));
    drop(fingers);
    probe
        .client
        .heard()
        .wait_since(mark, "the finger cancelled", |heard| {
            *heard == Heard::Touch(Touching::Cancel)
        });
    assert_cancelled(&touches(&probe.heard_since(mark)));
}

#[test]
fn dragging_the_titlebar_moves_the_window() {
    let probe = Probe::start();
    let before = probe.session.windows()[0].clone();
    let (x, y) = probe.titlebar(0);
    let mut fingers = probe.fingers(&[]);
    assert!(fingers.touch_down(1, x, y, None));
    assert!(fingers.touch_move(1, x + 50.0, y + 30.0));
    assert!(fingers.touch_move(1, x + 200.0, y + 100.0));
    assert!(fingers.touch_up(1));
    probe.session.settle();
    let after = probe.session.window(before.id);
    assert_eq!((after.x - before.x, after.y - before.y), (200, 100));
}

#[test]
fn a_double_tap_on_the_titlebar_maximizes() {
    let probe = Probe::start();
    let (x, y) = probe.titlebar(-60);
    let mut fingers = probe.fingers(&[]);
    for _ in 0..2 {
        assert!(fingers.touch_down(1, x, y, None));
        assert!(fingers.touch_up(1));
    }
    probe.session.settle();
    // Over all the screen, as maximizing tiles windows while they tile at
    // the edges, with room around it.
    let window = &probe.session.windows()[0];
    assert_eq!(
        (window.x, window.y, window.width, window.height),
        (8, 8, 960 - 16, 640 - 16)
    );
}

#[test]
fn a_tap_on_the_close_button_closes() {
    let probe = Probe::start();
    let window = probe.session.windows()[0].clone();
    let titlebar = window.height - HEIGHT;
    let (x, y) = (
        window.x + window.width - titlebar / 2,
        window.y + titlebar / 2,
    );
    let mut fingers = probe.fingers(&[]);
    assert!(fingers.touch_down(1, x as f32, y as f32, None));
    assert!(fingers.touch_up(1));
    probe.session.wait_count(0);
}

#[test]
fn overflowing_and_out_of_range_evdev_keycodes_are_ignored() {
    let probe = Probe::start();
    let mut emulator = probe.emulator(Granted::Keyboard, &[]);
    let mark = probe.client.heard().mark();
    for code in [u32::MAX, u32::MAX - 7, 0x300] {
        assert!(emulator.key(code, true));
        assert!(emulator.key(code, false));
    }
    assert!(emulator.tap(KEY_A));
    let pressed = keys(&probe.heard_since(mark));
    assert!(pressed.contains(&(KEY_A, true)), "{pressed:?}");
    assert!(pressed.contains(&(KEY_A, false)), "{pressed:?}");
    assert!(
        pressed
            .iter()
            .all(|&(code, _)| ![u32::MAX, u32::MAX - 7, 0x300].contains(&code)),
        "{pressed:?}"
    );
}

#[test]
fn held_buttons_are_capped_per_device() {
    let probe = Probe::start();
    let mut emulator = probe.emulator(Granted::Pointer, &[]);
    let (x, y) = probe.at(50, 14);
    assert!(emulator.move_to(x, y, None));

    let mut events: Vec<(u32, bool)> = (0x120..0x140).map(|button| (button, true)).collect();
    events.push((BTN_RIGHT, true));
    events.push((0x120, false));
    events.push((BTN_LEFT, true));
    events.push((BTN_LEFT, false));
    let mark = probe.client.heard().mark();
    assert!(emulator.button_sequence(&events));
    let heard = pointing(&probe.heard_since(mark));
    assert!(
        !heard.contains(&Pointing::Button {
            button: BTN_RIGHT,
            pressed: true,
        }),
        "33rd held button must be ignored: {heard:?}"
    );
    assert!(
        heard.contains(&Pointing::Button {
            button: BTN_LEFT,
            pressed: true,
        }),
        "releasing a held button must free a slot: {heard:?}"
    );
}

fn unshifted_keysyms() -> Vec<u32> {
    let mut syms: Vec<u32> = (b'c'..=b'z').map(u32::from).collect();
    syms.extend((b'0'..=b'9').map(u32::from));
    syms.extend(
        [
            b'-', b'=', b'[', b']', b'\\', b';', b'\'', b'`', b',', b'.', b'/',
        ]
        .into_iter()
        .map(u32::from),
    );
    syms.extend(0xffbe..=0xffc9);
    syms.extend([0xff50, 0xff51, 0xff52, 0xff53, 0xff54, 0xff55, 0xff57]);
    assert_eq!(syms.len(), 64);
    syms
}

#[test]
fn held_keys_and_keysyms_are_capped_per_device() {
    let probe = Probe::start();
    let mut emulator = probe.emulator(Granted::Keyboard, &[]);

    let mut key_events: Vec<(u32, bool)> = (0x200..0x240).map(|code| (code, true)).collect();
    key_events.push((KEY_B, true));
    key_events.push((0x200, false));
    key_events.push((KEY_A, true));
    key_events.push((KEY_A, false));
    let mark = probe.client.heard().mark();
    assert!(emulator.key_sequence(&key_events));
    let heard = keys(&probe.heard_since(mark));
    assert!(
        !heard.contains(&(KEY_B, true)),
        "65th held key must be ignored: {heard:?}"
    );
    assert!(
        heard.contains(&(KEY_A, true)),
        "releasing a held key must free a slot: {heard:?}"
    );

    let held_syms = unshifted_keysyms();
    let mut sym_events: Vec<(u32, bool)> = held_syms.iter().map(|&sym| (sym, true)).collect();
    sym_events.push((u32::from(b'b'), true));
    sym_events.push((held_syms[0], false));
    sym_events.push((u32::from(b'a'), true));
    sym_events.push((u32::from(b'a'), false));
    let mark = probe.client.heard().mark();
    assert!(emulator.keysym_sequence(&sym_events));
    let heard = keys(&probe.heard_since(mark));
    assert!(
        !heard.contains(&(KEY_B, true)),
        "65th held keysym must be ignored: {heard:?}"
    );
    assert!(
        heard.contains(&(KEY_A, true)),
        "releasing a held keysym must free a slot: {heard:?}"
    );
}
