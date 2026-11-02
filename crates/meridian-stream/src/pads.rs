//! Gamepads: the client's read as the kernel has them and told to the PC, where
//! the same device is made for games to find, by its name and numbers as much as
//! by its buttons, since that is how they tell what its buttons are for.

use std::{
    collections::{HashMap, HashSet},
    ffi::OsStr,
    fs, io,
    os::fd::{AsFd, BorrowedFd},
    path::{Path, PathBuf},
    sync::{
        Arc, PoisonError,
        atomic::{AtomicBool, Ordering},
        mpsc::Sender,
    },
    thread,
};

use evdev::{
    AbsInfo, AbsoluteAxisCode, AttributeSet, BusType, Device, EventType, InputEvent, InputId,
    KeyCode, UinputAbsSetup, uinput::VirtualDevice,
};
use rustix::{
    event::{PollFd, PollFlags, poll},
    fs::inotify,
    io::Errno,
};

use crate::{
    hands::Link,
    net::{
        input::Input,
        wire::{MOST_PAD_NAME, Message, PadAxis, PadDescription},
    },
};

const INPUT_DIRECTORY: &str = "/dev/input";
const SYNCHRONIZE: u16 = EventType::SYNCHRONIZATION.0;
const KEY: u16 = EventType::KEY.0;
const AXIS: u16 = EventType::ABSOLUTE.0;
const MOST_WAITING: usize = 256;

fn is_a_pad(keys: &[u16], axes: &[u16]) -> bool {
    let has_key = |code: KeyCode| keys.contains(&code.0);
    let moves =
        axes.contains(&AbsoluteAxisCode::ABS_X.0) || axes.contains(&AbsoluteAxisCode::ABS_RX.0);
    let touched = has_key(KeyCode::BTN_TOUCH) || has_key(KeyCode::BTN_TOOL_FINGER);
    let gamepad = has_key(KeyCode::BTN_SOUTH) || has_key(KeyCode::BTN_TRIGGER);
    moves && gamepad && !touched
}

fn is_a_pads_button(code: u16) -> bool {
    matches!(code, 0x100..=0x109 | 0x120..=0x13f | 0x220..=0x223 | 0x2c0..=0x2e7)
}

fn describe(number: u8, device: &Device) -> Option<PadDescription> {
    let keys: Vec<u16> = device.supported_keys()?.iter().map(|key| key.0).collect();
    let states = device.get_absinfo().ok()?;
    let axes: Vec<PadAxis> = states
        .map(|(code, info)| PadAxis {
            code: code.0,
            value: info.value(),
            minimum: info.minimum(),
            maximum: info.maximum(),
            fuzz: info.fuzz(),
            flat: info.flat(),
            resolution: info.resolution(),
        })
        .collect();
    let codes: Vec<u16> = axes.iter().map(|axis| axis.code).collect();
    if !is_a_pad(&keys, &codes) {
        return None;
    }
    let id = device.input_id();
    Some(PadDescription {
        pad: number,
        name: device.name().unwrap_or("Gamepad").to_owned(),
        ids: (id.bus_type().0, id.vendor(), id.product(), id.version()),
        keys,
        axes,
    })
}

/// Follows the gamepads on a thread of its own, for as long as there is a
/// connection. A device that cannot be opened here just is not told of.
///
/// # Errors
/// When the thread cannot be started.
pub fn follow(link: Link, taken: Arc<AtomicBool>, said: Sender<Message>) -> io::Result<()> {
    thread::Builder::new()
        .name("gamepads".to_owned())
        .spawn(move || {
            let mut following = Following {
                link,
                taken,
                said,
                open: HashMap::new(),
                next: 0,
            };
            if let Err(error) = following.run() {
                tracing::warn!("gamepads here stay here: {error}");
            }
        })?;
    Ok(())
}

struct Following {
    link: Link,
    taken: Arc<AtomicBool>,
    said: Sender<Message>,
    open: HashMap<u8, (PathBuf, Device)>,
    next: u8,
}

impl Following {
    fn look_at(&mut self, path: &Path) {
        let is_event_node = path
            .file_name()
            .and_then(OsStr::to_str)
            .is_some_and(|name| name.starts_with("event"));
        if !is_event_node || self.open.values().any(|(open, _)| open == path) {
            return;
        }
        let Ok(device) = Device::open(path) else {
            return;
        };
        if let Some(description) = describe(self.next, &device)
            && device.set_nonblocking(true).is_ok()
        {
            tracing::info!("telling the PC of {}", description.name);
            let number = self.next;
            self.next = self.next.wrapping_add(1);
            let _ = self.said.send(Message::PadAdded(description));
            self.open.insert(number, (path.to_owned(), device));
        }
    }

    fn read(&mut self, number: u8) {
        let Some((_, device)) = self.open.get_mut(&number) else {
            return;
        };
        let events: Result<Vec<InputEvent>, io::Error> =
            device.fetch_events().map(Iterator::collect);
        match events {
            Ok(events) => {
                if !self.taken.load(Ordering::Relaxed) {
                    return;
                }
                let inputs = events
                    .iter()
                    .filter(|event| matches!(event.event_type().0, SYNCHRONIZE | KEY | AXIS))
                    .map(|event| Input::Pad {
                        pad: number,
                        kind: event.event_type().0,
                        code: event.code(),
                        value: event.value(),
                    });
                {
                    let mut sending = self
                        .link
                        .sending
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    for input in inputs {
                        sending.push(input);
                    }
                }
                self.link.say_unheard();
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(error) => {
                tracing::info!("a gamepad went: {error}");
                self.open.remove(&number);
                let _ = self.said.send(Message::PadGone(number));
            }
        }
    }

    fn run(&mut self) -> Result<(), Errno> {
        let watching =
            inotify::init(inotify::CreateFlags::CLOEXEC | inotify::CreateFlags::NONBLOCK)?;
        inotify::add_watch(
            &watching,
            INPUT_DIRECTORY,
            // Created before udev has given anyone leave to read it.
            inotify::WatchFlags::CREATE | inotify::WatchFlags::ATTRIB,
        )?;
        if let Ok(entries) = fs::read_dir(INPUT_DIRECTORY) {
            for entry in entries.flatten() {
                self.look_at(&entry.path());
            }
        }
        let mut names = [std::mem::MaybeUninit::uninit(); 4096];
        loop {
            let numbers: Vec<u8> = self.open.keys().copied().collect();
            let mut fds = vec![PollFd::new(&watching, PollFlags::IN)];
            let borrowed: Vec<BorrowedFd<'_>> = numbers
                .iter()
                .filter_map(|number| self.open.get(number))
                .map(|(_, device)| device.as_fd())
                .collect();
            fds.extend(
                borrowed
                    .iter()
                    .map(|fd| PollFd::from_borrowed_fd(*fd, PollFlags::IN)),
            );
            match poll(&mut fds, None) {
                Ok(_) | Err(Errno::INTR) => {}
                Err(error) => return Err(error),
            }
            let ready: Vec<u8> = numbers
                .iter()
                .zip(fds.iter().skip(1))
                .filter(|(_, fd)| !fd.revents().is_empty())
                .map(|(number, _)| *number)
                .collect();
            let directory_changed = !fds[0].revents().is_empty();
            drop(fds);
            for number in ready {
                self.read(number);
            }
            if directory_changed {
                let mut reader = inotify::Reader::new(&watching, &mut names);
                while let Ok(event) = reader.next() {
                    if let Some(name) = event.file_name().and_then(|name| name.to_str().ok()) {
                        self.look_at(&Path::new(INPUT_DIRECTORY).join(name));
                    }
                }
            }
        }
    }
}

struct Mirror {
    device: VirtualDevice,
    /// Told since the last report, which the device gets together.
    waiting: Vec<InputEvent>,
    pressed: HashSet<u16>,
    resting: HashMap<u16, i32>,
    moved: HashSet<u16>,
}

impl Mirror {
    fn made(description: &PadDescription) -> io::Result<Self> {
        let codes: Vec<u16> = description
            .keys
            .iter()
            .copied()
            .filter(|code| is_a_pads_button(*code))
            .collect();
        let axes: Vec<u16> = description.axes.iter().map(|axis| axis.code).collect();
        if !is_a_pad(&description.keys, &axes) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} is no gamepad", description.name),
            ));
        }
        let keys: AttributeSet<KeyCode> = codes.iter().map(|key| KeyCode(*key)).collect();
        let (bus, vendor, product, version) = description.ids;
        let mut builder = VirtualDevice::builder()?
            .name(&description.name.as_bytes()[..description.name.len().min(MOST_PAD_NAME)])
            .input_id(InputId::new(BusType(bus), vendor, product, version))
            .with_keys(&keys)?;
        for axis in &description.axes {
            builder = builder.with_absolute_axis(&UinputAbsSetup::new(
                AbsoluteAxisCode(axis.code),
                AbsInfo::new(
                    axis.value,
                    axis.minimum,
                    axis.maximum,
                    axis.fuzz,
                    axis.flat,
                    axis.resolution,
                ),
            ))?;
        }
        Ok(Self {
            device: builder.build()?,
            waiting: Vec::new(),
            pressed: HashSet::new(),
            resting: description
                .axes
                .iter()
                .map(|axis| (axis.code, axis.value))
                .collect(),
            moved: HashSet::new(),
        })
    }

    fn event(&mut self, kind: u16, code: u16, value: i32) {
        match kind {
            SYNCHRONIZE => self.report(),
            // Nobody is owed an end to a report that never ends.
            _ if self.waiting.len() >= MOST_WAITING => {}
            KEY => {
                if value == 0 {
                    self.pressed.remove(&code);
                } else {
                    self.pressed.insert(code);
                }
                self.waiting.push(InputEvent::new(kind, code, value));
            }
            AXIS => {
                self.moved.insert(code);
                self.waiting.push(InputEvent::new(kind, code, value));
            }
            _ => {}
        }
    }

    fn report(&mut self) {
        let waiting = std::mem::take(&mut self.waiting);
        if let Err(error) = self.device.emit(&waiting) {
            tracing::warn!("a gamepad on the PC could not be told: {error}");
        }
    }

    fn let_go(&mut self) {
        self.waiting.clear();
        for code in std::mem::take(&mut self.pressed) {
            self.waiting.push(InputEvent::new(KEY, code, 0));
        }
        for code in std::mem::take(&mut self.moved) {
            let resting = self.resting.get(&code).copied().unwrap_or(0);
            self.waiting.push(InputEvent::new(AXIS, code, resting));
        }
        self.report();
    }
}

/// The gamepads made on the PC for the stream's client.
#[derive(Default)]
pub struct Mirrors {
    pads: HashMap<u8, Mirror>,
    told_of_failing: bool,
}

impl Mirrors {
    pub fn add(&mut self, description: &PadDescription) {
        match Mirror::made(description) {
            Ok(mirror) => {
                tracing::info!("{} is on the PC now", description.name);
                self.pads.insert(description.pad, mirror);
            }
            Err(error) if !self.told_of_failing => {
                self.told_of_failing = true;
                tracing::warn!(
                    "no gamepads can be made on this PC, which needs leave to use /dev/uinput: {error}"
                );
            }
            Err(_) => {}
        }
    }

    pub fn remove(&mut self, pad: u8) {
        self.pads.remove(&pad);
    }

    pub fn event(&mut self, pad: u8, kind: u16, code: u16, value: i32) {
        if let Some(mirror) = self.pads.get_mut(&pad) {
            mirror.event(kind, code, value);
        }
    }

    pub fn let_go(&mut self) {
        for mirror in self.pads.values_mut() {
            mirror.let_go();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STICK: [u16; 2] = [AbsoluteAxisCode::ABS_X.0, AbsoluteAxisCode::ABS_Y.0];

    #[test]
    fn a_keyboard_key_or_mouse_button_is_no_pads_button() {
        assert!(is_a_pads_button(KeyCode::BTN_SOUTH.0));
        assert!(is_a_pads_button(KeyCode::BTN_TRIGGER.0));
        assert!(is_a_pads_button(KeyCode::BTN_DPAD_UP.0));
        assert!(!is_a_pads_button(KeyCode::KEY_A.0));
        assert!(!is_a_pads_button(KeyCode::BTN_LEFT.0));
        assert!(!is_a_pads_button(KeyCode::BTN_TOUCH.0));
    }

    #[test]
    fn a_gamepad_is_one() {
        assert!(is_a_pad(&[KeyCode::BTN_SOUTH.0], &STICK));
    }

    #[test]
    fn a_joystick_is_one() {
        assert!(is_a_pad(&[KeyCode::BTN_TRIGGER.0], &STICK));
    }

    #[test]
    fn a_keyboard_is_none() {
        assert!(!is_a_pad(&[KeyCode::KEY_A.0], &[]));
    }

    #[test]
    fn a_touchscreen_is_none() {
        assert!(!is_a_pad(
            &[KeyCode::BTN_TOUCH.0, KeyCode::BTN_SOUTH.0],
            &STICK
        ));
    }

    fn pad_with(name: &str, keys: &[KeyCode]) -> PadDescription {
        PadDescription {
            pad: 0,
            name: name.to_owned(),
            ids: (3, 1, 2, 3),
            keys: keys.iter().map(|key| key.0).collect(),
            axes: vec![PadAxis {
                code: AbsoluteAxisCode::ABS_X.0,
                value: 0,
                minimum: -1,
                maximum: 1,
                fuzz: 0,
                flat: 0,
                resolution: 0,
            }],
        }
    }

    #[test]
    fn what_says_it_is_a_keyboard_is_not_made() {
        let refused = Mirror::made(&pad_with("keys", &[KeyCode::KEY_A]))
            .err()
            .unwrap();
        assert_eq!(refused.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn a_mirror_has_only_a_pads_buttons_and_a_name_that_fits() {
        let long = "x".repeat(200);
        let Ok(mut mirror) = Mirror::made(&pad_with(
            &long,
            &[KeyCode::BTN_SOUTH, KeyCode::KEY_A, KeyCode::BTN_LEFT],
        )) else {
            return;
        };
        let node = mirror
            .device
            .enumerate_dev_nodes_blocking()
            .unwrap()
            .next()
            .unwrap()
            .unwrap();
        let seen = evdev::Device::open(node).unwrap();
        assert_eq!(seen.name().map(str::len), Some(MOST_PAD_NAME));
        let keys: Vec<KeyCode> = seen.supported_keys().unwrap().iter().collect();
        assert_eq!(keys, [KeyCode::BTN_SOUTH]);
    }

    #[test]
    fn a_mirror_presses_what_it_is_told_and_lets_go() {
        let description = PadDescription {
            pad: 3,
            name: "mirrored pad".to_owned(),
            ids: (3, 0x045e, 0x028e, 0x110),
            keys: vec![KeyCode::BTN_SOUTH.0],
            axes: vec![PadAxis {
                code: AbsoluteAxisCode::ABS_X.0,
                value: 0,
                minimum: -32768,
                maximum: 32767,
                fuzz: 16,
                flat: 128,
                resolution: 0,
            }],
        };
        let Ok(mut mirror) = Mirror::made(&description) else {
            return;
        };
        let node = mirror
            .device
            .enumerate_dev_nodes_blocking()
            .unwrap()
            .next()
            .unwrap()
            .unwrap();
        let seen = evdev::Device::open(node).unwrap();
        assert_eq!(seen.name(), Some("mirrored pad"));
        assert_eq!(seen.input_id().vendor(), 0x045e);
        assert!(is_a_pad(
            &seen
                .supported_keys()
                .unwrap()
                .iter()
                .map(|key| key.0)
                .collect::<Vec<_>>(),
            &seen
                .supported_absolute_axes()
                .unwrap()
                .iter()
                .map(|axis| axis.0)
                .collect::<Vec<_>>(),
        ));
        std::thread::sleep(std::time::Duration::from_millis(100));
        mirror.event(KEY, KeyCode::BTN_SOUTH.0, 1);
        mirror.event(AXIS, AbsoluteAxisCode::ABS_X.0, 12000);
        mirror.event(SYNCHRONIZE, 0, 0);
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(seen.get_key_state().unwrap().contains(KeyCode::BTN_SOUTH));
        let axis = |seen: &evdev::Device| seen.get_abs_state().unwrap()[0].value;
        assert_eq!(axis(&seen), 12000);
        mirror.let_go();
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(!seen.get_key_state().unwrap().contains(KeyCode::BTN_SOUTH));
        assert_eq!(axis(&seen), 0);
    }

    #[test]
    fn something_with_only_buttons_is_none() {
        assert!(!is_a_pad(&[KeyCode::BTN_SOUTH.0], &[]));
    }
}
