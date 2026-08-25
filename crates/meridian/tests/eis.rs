mod support;

use meridian::config::BackendKind;
use smithay::utils::Size;

use support::{
    Heard, Session, Solid,
    eis::{Described, Emulator, Granted, Target},
    heard::Pointing,
    solid::Running,
    toplevels::{Listed, list},
};

const WIDTH: i32 = 400;
const HEIGHT: i32 = 300;
const BTN_LEFT: u32 = 272;
const KEY_A: u32 = 30;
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
            Listed::Closed { .. } => unreachable!(),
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
