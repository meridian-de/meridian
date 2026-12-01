//! Gamepads: the client's read as the kernel has them and told to the PC, where
//! the same device is made for games to find, by its name and numbers as much as
//! by its buttons, since that is how they tell what its buttons are for. What a
//! game has it rumble there goes back the other way.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    ffi::OsStr,
    fs,
    io::{self, Read as _, Write as _},
    os::{
        fd::{AsFd, BorrowedFd, OwnedFd},
        unix::net::UnixStream,
    },
    path::{Path, PathBuf},
    sync::{
        Arc, PoisonError,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};

use evdev::{
    Device, EventType, FFEffect, FFEffectCode, FFEffectData, FFEffectKind, FFReplay, FFTrigger,
    InputEvent, uinput::VirtualDevice,
};
use rustix::{
    event::{EventfdFlags, PollFd, PollFlags, eventfd, poll},
    fs::inotify,
    io::Errno,
};

use meridian_stream::{
    uinput_device::{ForceFeedback, build_virtual_device},
    uinput_protocol::{self, is_a_pad, is_a_pads_button},
};

use crate::{
    connect::ToPc,
    hands::Link,
    net::{
        input::Input,
        wire::{MAX_PAD_NAME, Message, PadAxis, PadDescription, Rumble},
    },
};

const INPUT_DIRECTORY: &str = "/dev/input";
const SYNCHRONIZE: u16 = EventType::SYNCHRONIZATION.0;
const KEY: u16 = EventType::KEY.0;
const AXIS: u16 = EventType::ABSOLUTE.0;
const MAX_WAITING: usize = 256;
const RUMBLE_AGAIN_AFTER: Duration = Duration::from_millis(100);
/// How many ms a gamepad goes on with a rumble it was told of. Told again before
/// then it goes on longer; with the network gone, it stops by itself.
const RUMBLE_LASTS: u16 = 500;
const MAX_RUMBLES_WAITING: usize = 32;
/// How many times an end to rumbling is said after the first.
const STOPS_AGAIN: u8 = 2;
/// Bounds unsent helper event bytes during backpressure before tearing down a
/// wedged connection (8,192 eight-byte frames).
const MAX_HELPER_OUT_BYTES: usize = 64 * 1024;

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
        rumble: device
            .supported_ff()
            .is_some_and(|effects| effects.contains(FFEffectCode::FF_RUMBLE)),
    })
}

/// What the PC said of rumbling, on its way to the thread following the gamepads.
pub struct RumbleTold {
    sent: SyncSender<Rumble>,
    resend: Arc<AtomicBool>,
    wake: OwnedFd,
}

impl RumbleTold {
    pub fn tell(&self, rumble: Rumble) {
        // More than this waiting is more than a gamepad can follow, and what is
        // dropped is said again.
        let _ = self.sent.try_send(rumble);
        let _ = rustix::io::write(&self.wake, &1_u64.to_ne_bytes());
    }

    /// Re-announces all open gamepads to the PC after a reconnect.
    pub fn resend(&self) {
        self.resend.store(true, Ordering::Release);
        let _ = rustix::io::write(&self.wake, &1_u64.to_ne_bytes());
    }
}

/// Follows the gamepads on a thread of its own, for as long as there is a
/// connection. A device that cannot be opened here just is not told of.
///
/// # Errors
/// When the thread cannot be started.
pub fn follow(link: Link, taken: Arc<AtomicBool>, said: ToPc) -> io::Result<RumbleTold> {
    let wake = eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK)?;
    let (sent, rumbles) = mpsc::sync_channel(MAX_RUMBLES_WAITING);
    let resend = Arc::new(AtomicBool::new(false));
    let told = RumbleTold {
        sent,
        resend: Arc::clone(&resend),
        wake: wake.try_clone()?,
    };
    thread::Builder::new()
        .name("gamepads".to_owned())
        .spawn(move || {
            let mut following = Following {
                link,
                taken,
                said,
                open: HashMap::new(),
                next: 0,
                rumbles,
                resend,
                wake,
                rumbling: Rumbling::default(),
            };
            if let Err(error) = following.run() {
                tracing::warn!("gamepads here stay here: {error}");
            }
        })?;
    Ok(told)
}

#[derive(Default)]
struct Rumbling {
    effects: HashMap<u8, FFEffect>,
}

impl Rumbling {
    fn apply(&mut self, device: &mut Device, rumble: Rumble) -> io::Result<()> {
        if rumble.strong == 0 && rumble.weak == 0 {
            if let Some(effect) = self.effects.get_mut(&rumble.pad) {
                effect.stop()?;
            }
            return Ok(());
        }
        let data = FFEffectData {
            direction: 0,
            trigger: FFTrigger::default(),
            replay: FFReplay {
                length: RUMBLE_LASTS,
                delay: 0,
            },
            kind: FFEffectKind::Rumble {
                strong_magnitude: rumble.strong,
                weak_magnitude: rumble.weak,
            },
        };
        if let Some(effect) = self.effects.get_mut(&rumble.pad) {
            effect.update(data)?;
            effect.play(1)
        } else {
            let mut effect = device.upload_ff_effect(data)?;
            effect.play(1)?;
            self.effects.insert(rumble.pad, effect);
            Ok(())
        }
    }
}

struct Following {
    link: Link,
    taken: Arc<AtomicBool>,
    said: ToPc,
    open: HashMap<u8, (PathBuf, Device, PadDescription)>,
    next: u8,
    rumbles: Receiver<Rumble>,
    resend: Arc<AtomicBool>,
    wake: OwnedFd,
    rumbling: Rumbling,
}

impl Following {
    fn look_at(&mut self, path: &Path) {
        let is_event_node = path
            .file_name()
            .and_then(OsStr::to_str)
            .is_some_and(|name| name.starts_with("event"));
        if !is_event_node || self.open.values().any(|(open, ..)| open == path) {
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
            let _ = self.said.send(Message::PadAdded(description.clone()));
            self.open
                .insert(number, (path.to_owned(), device, description));
        }
    }

    fn read(&mut self, number: u8) {
        let Some((_, device, _)) = self.open.get_mut(&number) else {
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
                self.rumbling.effects.remove(&number);
                self.open.remove(&number);
                let _ = self.said.send(Message::PadGone(number));
            }
        }
    }

    fn rumble(&mut self) {
        let mut drained = [0; 8];
        let _ = rustix::io::read(&self.wake, &mut drained);
        if self.resend.swap(false, Ordering::AcqRel) {
            for (_, _, description) in self.open.values() {
                let _ = self.said.send(Message::PadAdded(description.clone()));
            }
        }
        for rumble in self.rumbles.try_iter() {
            if let Some((_, device, _)) = self.open.get_mut(&rumble.pad)
                && let Err(error) = self.rumbling.apply(device, rumble)
            {
                tracing::debug!("a gamepad did not rumble: {error}");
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
            let mut fds = vec![
                PollFd::new(&watching, PollFlags::IN),
                PollFd::new(&self.wake, PollFlags::IN),
            ];
            let borrowed: Vec<BorrowedFd<'_>> = numbers
                .iter()
                .filter_map(|number| self.open.get(number))
                .map(|(_, device, _)| device.as_fd())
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
                .zip(fds.iter().skip(2))
                .filter(|(_, fd)| !fd.revents().is_empty())
                .map(|(number, _)| *number)
                .collect();
            let directory_changed = !fds[0].revents().is_empty();
            let told_to_rumble = !fds[1].revents().is_empty();
            drop(fds);
            if told_to_rumble {
                self.rumble();
            }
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

enum PadBackend {
    Helper {
        stream: UnixStream,
        rumble_buf: Vec<u8>,
        rumble: (u16, u16),
        out_buf: VecDeque<u8>,
    },
    Direct(VirtualDevice),
}

impl AsFd for PadBackend {
    fn as_fd(&self) -> BorrowedFd<'_> {
        match self {
            Self::Helper { stream, .. } => stream.as_fd(),
            Self::Direct(device) => device.as_fd(),
        }
    }
}

#[cfg(test)]
impl PadBackend {
    fn direct_mut(&mut self) -> &mut VirtualDevice {
        match self {
            Self::Direct(device) => device,
            Self::Helper { .. } => panic!("expected direct uinput device in test"),
        }
    }
}

struct Mirror {
    device: PadBackend,
    /// Told since the last report, which the device gets together.
    waiting: Vec<InputEvent>,
    pressed: HashSet<u16>,
    resting: HashMap<u16, i32>,
    moved: HashSet<u16>,
    ff: ForceFeedback,
    told_rumble: (u16, u16),
    told_rumble_at: Option<Instant>,
    stops_left: u8,
}

impl Mirror {
    fn connect_helper(description: &PadDescription) -> io::Result<PadBackend> {
        let mut stream = UnixStream::connect(uinput_protocol::socket_path())?;
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
        let config = uinput_protocol::PadConfig {
            name: description.name.clone(),
            ids: description.ids,
            keys: description.keys.clone(),
            axes: description
                .axes
                .iter()
                .map(|axis| uinput_protocol::AxisConfig {
                    code: axis.code,
                    value: axis.value,
                    minimum: axis.minimum,
                    maximum: axis.maximum,
                    fuzz: axis.fuzz,
                    flat: axis.flat,
                    resolution: axis.resolution,
                })
                .collect(),
            rumble: description.rumble,
        };
        uinput_protocol::write_handshake(&mut stream, &config)?;
        uinput_protocol::read_reply(&mut stream)?;
        stream.set_nonblocking(true)?;
        Ok(PadBackend::Helper {
            stream,
            rumble_buf: Vec::new(),
            rumble: (0, 0),
            out_buf: VecDeque::new(),
        })
    }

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
        let backend = match Self::connect_helper(description) {
            Ok(backend) => backend,
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            Err(_) => {
                let axis_configs: Vec<uinput_protocol::AxisConfig> = description
                    .axes
                    .iter()
                    .map(|axis| uinput_protocol::AxisConfig {
                        code: axis.code,
                        value: axis.value,
                        minimum: axis.minimum,
                        maximum: axis.maximum,
                        fuzz: axis.fuzz,
                        flat: axis.flat,
                        resolution: axis.resolution,
                    })
                    .collect();
                let name = &description.name.as_bytes()[..description.name.len().min(MAX_PAD_NAME)];
                let device = build_virtual_device(
                    name,
                    description.ids,
                    &codes,
                    &axis_configs,
                    description.rumble,
                )?;
                PadBackend::Direct(device)
            }
        };
        Ok(Self {
            device: backend,
            waiting: Vec::new(),
            pressed: HashSet::new(),
            resting: description
                .axes
                .iter()
                .map(|axis| (axis.code, axis.value))
                .collect(),
            moved: HashSet::new(),
            ff: ForceFeedback::default(),
            told_rumble: (0, 0),
            told_rumble_at: None,
            stops_left: 0,
        })
    }

    /// Takes in what a game asked of the device. A game asking waits for the
    /// answer, so this is not to wait for anything else.
    fn heard(&mut self, now: Instant) -> io::Result<()> {
        let device = match &mut self.device {
            PadBackend::Helper {
                stream,
                rumble_buf,
                rumble,
                ..
            } => {
                let mut buf = [0u8; 64];
                loop {
                    match stream.read(&mut buf) {
                        Ok(0) => {
                            return Err(io::Error::new(
                                io::ErrorKind::UnexpectedEof,
                                "uinput helper closed the connection",
                            ));
                        }
                        Ok(n) => rumble_buf.extend_from_slice(&buf[..n]),
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                        Err(error) => return Err(error),
                    }
                }
                let complete = rumble_buf.len() / uinput_protocol::RUMBLE_BYTES;
                let drained: Vec<u8> = rumble_buf
                    .drain(..complete * uinput_protocol::RUMBLE_BYTES)
                    .collect();
                for chunk in drained.chunks_exact(uinput_protocol::RUMBLE_BYTES) {
                    let packet: [u8; uinput_protocol::RUMBLE_BYTES] =
                        chunk.try_into().expect("4-byte rumble");
                    *rumble = uinput_protocol::decode_rumble(packet);
                }
                return Ok(());
            }
            PadBackend::Direct(device) => device,
        };
        self.ff.handle(device, now)
    }

    fn rumble_now(&mut self, now: Instant) -> (u16, u16) {
        if let PadBackend::Helper { rumble, .. } = &self.device {
            return *rumble;
        }
        self.ff.rumble_now(now)
    }

    /// What is to be said of rumbling at `now`, if anything: a change, or how it
    /// stands again since it can be lost on the way.
    fn rumble_to_tell(&mut self, now: Instant) -> Option<(u16, u16)> {
        let rumble = self.rumble_now(now);
        let quiet = rumble == (0, 0);
        let changed = rumble != self.told_rumble;
        let due = self
            .told_rumble_at
            .is_some_and(|at| now.duration_since(at) >= RUMBLE_AGAIN_AFTER);
        if !changed && (!due || (quiet && self.stops_left == 0)) {
            return None;
        }
        if changed {
            self.stops_left = STOPS_AGAIN;
        } else if quiet {
            self.stops_left -= 1;
        }
        self.told_rumble = rumble;
        self.told_rumble_at = Some(now);
        Some(rumble)
    }

    fn event(&mut self, kind: u16, code: u16, value: i32) -> io::Result<()> {
        match kind {
            SYNCHRONIZE => return self.report(),
            // Nobody is owed an end to a report that never ends.
            _ if self.waiting.len() >= MAX_WAITING => {}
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
        Ok(())
    }

    fn report(&mut self) -> io::Result<()> {
        let waiting = std::mem::take(&mut self.waiting);
        match &mut self.device {
            PadBackend::Helper {
                stream, out_buf, ..
            } => {
                if waiting.is_empty() {
                    return flush_helper_out(stream, out_buf);
                }
                flush_helper_out(stream, out_buf)?;
                let needed = (waiting.len() + 1) * uinput_protocol::EVENT_BYTES;
                if out_buf.len() + needed > MAX_HELPER_OUT_BYTES {
                    return Err(io::Error::new(
                        io::ErrorKind::WouldBlock,
                        "uinput helper send queue full",
                    ));
                }
                for event in &waiting {
                    out_buf.extend(uinput_protocol::encode_event(
                        event.event_type().0,
                        event.code(),
                        event.value(),
                    ));
                }
                out_buf.extend(uinput_protocol::encode_event(SYNCHRONIZE, 0, 0));
                flush_helper_out(stream, out_buf)
            }
            PadBackend::Direct(device) => {
                if let Err(error) = device.emit(&waiting) {
                    tracing::warn!("a gamepad on the PC could not be told: {error}");
                }
                Ok(())
            }
        }
    }

    fn flush_out(&mut self) -> io::Result<()> {
        match &mut self.device {
            PadBackend::Helper {
                stream, out_buf, ..
            } => flush_helper_out(stream, out_buf),
            PadBackend::Direct(_) => Ok(()),
        }
    }

    fn wants_write(&self) -> bool {
        matches!(&self.device, PadBackend::Helper { out_buf, .. } if !out_buf.is_empty())
    }

    fn is_helper(&self) -> bool {
        matches!(self.device, PadBackend::Helper { .. })
    }

    fn let_go(&mut self) -> io::Result<()> {
        self.waiting.clear();
        self.ff.stop_all();
        for code in std::mem::take(&mut self.pressed) {
            self.waiting.push(InputEvent::new(KEY, code, 0));
        }
        for code in std::mem::take(&mut self.moved) {
            let resting = self.resting.get(&code).copied().unwrap_or(0);
            self.waiting.push(InputEvent::new(AXIS, code, resting));
        }
        self.report()
    }
}

fn flush_helper_out(stream: &mut UnixStream, out_buf: &mut VecDeque<u8>) -> io::Result<()> {
    while !out_buf.is_empty() {
        let (front, _) = out_buf.as_slices();
        match stream.write(front) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "uinput helper socket closed during write",
                ));
            }
            Ok(written) => {
                out_buf.drain(..written);
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
            Err(error) => return Err(error),
        }
    }
    Ok(())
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

    pub fn event(&mut self, pad: u8, kind: u16, code: u16, value: i32) -> bool {
        if let Some(mirror) = self.pads.get_mut(&pad)
            && let Err(error) = mirror.event(kind, code, value)
        {
            tracing::warn!("a gamepad on the PC could not be told: {error}");
            if mirror.is_helper() {
                self.pads.remove(&pad);
                return true;
            }
        }
        false
    }

    pub fn let_go(&mut self) -> bool {
        let mut dead = Vec::new();
        for (&pad, mirror) in &mut self.pads {
            if let Err(error) = mirror.let_go() {
                tracing::warn!("a gamepad on the PC could not be told: {error}");
                if mirror.is_helper() {
                    dead.push(pad);
                }
            }
        }
        for pad in &dead {
            self.pads.remove(pad);
        }
        !dead.is_empty()
    }

    /// What to wait on for a game to have asked something of each gamepad. The
    /// copies hold the devices open, so they are to be let go of when one goes.
    pub fn waiting_on(&self) -> Vec<(u8, OwnedFd)> {
        self.pads
            .iter()
            .filter_map(|(pad, mirror)| {
                let fd = match &mirror.device {
                    PadBackend::Helper { stream, .. } => {
                        stream.as_fd().try_clone_to_owned().ok()?
                    }
                    PadBackend::Direct(device) => device.as_fd().try_clone_to_owned().ok()?,
                };
                Some((*pad, fd))
            })
            .collect()
    }

    pub fn wants_write(&self, pad: u8) -> bool {
        self.pads.get(&pad).is_some_and(Mirror::wants_write)
    }

    /// Drains queued helper writes once the socket is writable; returns `true`
    /// when the pad was torn down.
    pub fn flush_out(&mut self, pad: u8) -> bool {
        if let Some(mirror) = self.pads.get_mut(&pad)
            && let Err(error) = mirror.flush_out()
        {
            tracing::warn!("a gamepad on the PC could not be told: {error}");
            self.pads.remove(&pad);
            return true;
        }
        false
    }

    /// A game asked something of this gamepad; returns `true` when the pad was
    /// torn down and its fd must be dropped from the poll set.
    pub fn heard(&mut self, pad: u8, now: Instant) -> bool {
        if let Some(mirror) = self.pads.get_mut(&pad)
            && let Err(error) = mirror.heard(now)
        {
            tracing::warn!("a game's rumble was not taken up: {error}");
            if mirror.is_helper() {
                self.pads.remove(&pad);
                return true;
            }
        }
        false
    }

    /// What is to be said of rumbling at `now`.
    pub fn rumbles(&mut self, now: Instant) -> Vec<Rumble> {
        self.pads
            .iter_mut()
            .filter_map(|(pad, mirror)| {
                let (strong, weak) = mirror.rumble_to_tell(now)?;
                Some(Rumble {
                    pad: *pad,
                    strong,
                    weak,
                })
            })
            .collect()
    }

    /// Whether anything about rumbling will be due without a game asking.
    pub fn rumbling(&self) -> bool {
        self.pads.values().any(|mirror| {
            mirror.ff.is_playing()
                || mirror.stops_left > 0
                || matches!(mirror.device, PadBackend::Helper { rumble, .. } if rumble != (0, 0))
        })
    }
}

#[cfg(test)]
mod tests {
    use evdev::{AbsoluteAxisCode, KeyCode};
    use meridian_stream::uinput_device::Effect;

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
            rumble: true,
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
            .direct_mut()
            .enumerate_dev_nodes_blocking()
            .unwrap()
            .next()
            .unwrap()
            .unwrap();
        let seen = evdev::Device::open(node).unwrap();
        assert_eq!(seen.name().map(str::len), Some(MAX_PAD_NAME));
        let keys: Vec<KeyCode> = seen.supported_keys().unwrap().iter().collect();
        assert_eq!(keys, [KeyCode::BTN_SOUTH]);
    }

    #[test]
    fn a_rumble_is_told_again_then_stops_by_itself_when_told_no_more() {
        let Ok(mut mirror) = Mirror::made(&pad_with("rumbling", &[KeyCode::BTN_SOUTH])) else {
            return;
        };
        let node = mirror
            .device
            .direct_mut()
            .enumerate_dev_nodes_blocking()
            .unwrap()
            .next()
            .unwrap()
            .unwrap();
        let mut device = evdev::Device::open(node).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        let client = std::thread::spawn(move || {
            let mut rumbling = Rumbling::default();
            let told = Rumble {
                pad: 0,
                strong: 40_000,
                weak: 1000,
            };
            rumbling.apply(&mut device, told).unwrap();
            let lasts = Duration::from_millis(u64::from(RUMBLE_LASTS));
            std::thread::sleep(lasts + RUMBLE_AGAIN_AFTER * 6);
        });
        let mut said = Vec::new();
        // The client leaving takes its effect away, which it waits to have answered.
        while !client.is_finished() {
            let mut ready = [PollFd::new(&mirror.device, PollFlags::IN)];
            let timeout = rustix::time::Timespec {
                tv_sec: 0,
                tv_nsec: 20_000_000,
            };
            poll(&mut ready, Some(&timeout)).unwrap();
            let readable = !ready[0].revents().is_empty();
            let now = Instant::now();
            if readable {
                mirror.heard(now).unwrap();
            }
            said.extend(mirror.rumble_to_tell(now));
        }
        client.join().unwrap();
        assert_eq!(said.first(), Some(&(40_000, 1000)), "{said:?}");
        let rumbling = said.iter().filter(|told| **told != (0, 0)).count();
        assert!(rumbling > 2, "{said:?}");
        assert_eq!(
            said.iter().filter(|told| **told == (0, 0)).count(),
            3,
            "{said:?}"
        );
        assert_eq!(said.last(), Some(&(0, 0)));
        assert!(!mirror.ff.has_effects(), "the client's effect is erased");
    }

    #[test]
    fn an_effect_waits_rumbles_and_is_over_after_as_many_times_as_asked() {
        let effect = Effect {
            strong: 1,
            weak: 1,
            delay: Duration::from_millis(10),
            length: Duration::from_millis(20),
        };
        let at = Duration::from_millis;
        assert!(!effect.sounding(at(5)));
        assert!(effect.sounding(at(15)));
        assert!(!effect.sounding(at(35)), "waiting again");
        assert!(effect.sounding(at(45)));
        assert!(!effect.over(at(59), 2));
        assert!(effect.over(at(60), 2));
        let until_stopped = Effect {
            length: Duration::ZERO,
            ..effect
        };
        assert!(!until_stopped.sounding(at(5)));
        assert!(until_stopped.sounding(at(100_000)));
        assert!(!until_stopped.over(at(100_000), 1));
    }

    #[test]
    fn what_rumbling_says_comes_back_as_it_went() {
        let rumble = Rumble {
            pad: 2,
            strong: 500,
            weak: 7,
        };
        assert_eq!(Rumble::read(&rumble.to_bytes()), Some(rumble));
        assert_eq!(Rumble::read(&rumble.to_bytes()[..5]), None);
    }

    #[test]
    fn a_mirror_presses_what_it_is_told_and_lets_go() {
        let description = PadDescription {
            pad: 3,
            name: "mirrored pad".to_owned(),
            ids: (3, 0x045e, 0x028e, 0x110),
            rumble: false,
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
            .direct_mut()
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
        mirror.event(KEY, KeyCode::BTN_SOUTH.0, 1).unwrap();
        mirror
            .event(AXIS, AbsoluteAxisCode::ABS_X.0, 12000)
            .unwrap();
        mirror.event(SYNCHRONIZE, 0, 0).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(seen.get_key_state().unwrap().contains(KeyCode::BTN_SOUTH));
        let axis = |seen: &evdev::Device| seen.get_abs_state().unwrap()[0].value;
        assert_eq!(axis(&seen), 12000);
        mirror.let_go().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(!seen.get_key_state().unwrap().contains(KeyCode::BTN_SOUTH));
        assert_eq!(axis(&seen), 0);
    }

    #[test]
    fn something_with_only_buttons_is_none() {
        assert!(!is_a_pad(&[KeyCode::BTN_SOUTH.0], &[]));
    }

    fn helper_mirror(stream: UnixStream) -> Mirror {
        stream.set_nonblocking(true).unwrap();
        Mirror {
            device: PadBackend::Helper {
                stream,
                rumble_buf: Vec::new(),
                rumble: (0, 0),
                out_buf: VecDeque::new(),
            },
            waiting: Vec::new(),
            pressed: HashSet::new(),
            resting: HashMap::new(),
            moved: HashSet::new(),
            ff: ForceFeedback::default(),
            told_rumble: (0, 0),
            told_rumble_at: None,
            stops_left: 0,
        }
    }

    #[test]
    fn helper_socket_eof_tears_down_pad_and_unregisters_fd() {
        let (client, helper) = UnixStream::pair().unwrap();
        let mut mirrors = Mirrors::default();
        mirrors.pads.insert(1, helper_mirror(client));
        assert_eq!(mirrors.waiting_on().len(), 1);

        drop(helper);
        assert!(mirrors.heard(1, Instant::now()));
        assert!(mirrors.waiting_on().is_empty());
        assert!(!mirrors.heard(1, Instant::now()));
    }

    #[test]
    fn helper_socket_backpressure_keeps_frames_aligned_and_drains_on_writable() {
        let (client, mut helper) = UnixStream::pair().unwrap();
        let _ = rustix::net::sockopt::set_socket_send_buffer_size(&client, 4096);
        let _ = rustix::net::sockopt::set_socket_recv_buffer_size(&helper, 4096);
        helper.set_nonblocking(true).unwrap();

        let mut mirrors = Mirrors::default();
        mirrors.pads.insert(2, helper_mirror(client));

        // Send complete 2-frame reports until the kernel buffer pushes back.
        let mut sent_reports = 0_i32;
        while !mirrors.wants_write(2) && sent_reports < 50_000 {
            assert!(!mirrors.event(2, KEY, KeyCode::BTN_SOUTH.0, sent_reports));
            assert!(!mirrors.event(2, SYNCHRONIZE, 0, 0));
            sent_reports += 1;
        }
        assert!(mirrors.wants_write(2), "expected socket backpressure");
        // Queue one more report while backpressured so partial writes span frames.
        assert!(!mirrors.event(2, KEY, KeyCode::BTN_SOUTH.0, sent_reports));
        assert!(!mirrors.event(2, SYNCHRONIZE, 0, 0));
        sent_reports += 1;

        let mut received = Vec::new();
        let mut chunk = [0u8; 4096];
        for _ in 0..1000 {
            loop {
                match helper.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => received.extend_from_slice(&chunk[..n]),
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                    Err(error) => panic!("helper read failed: {error}"),
                }
            }
            if mirrors.wants_write(2) {
                assert!(!mirrors.flush_out(2));
            } else if received.len() == (sent_reports as usize) * 2 * uinput_protocol::EVENT_BYTES {
                break;
            }
        }

        assert!(!mirrors.wants_write(2));
        assert_eq!(
            received.len(),
            (sent_reports as usize) * 2 * uinput_protocol::EVENT_BYTES
        );
        for (index, pair) in received
            .chunks_exact(2 * uinput_protocol::EVENT_BYTES)
            .enumerate()
        {
            let first: [u8; uinput_protocol::EVENT_BYTES] =
                pair[..uinput_protocol::EVENT_BYTES].try_into().unwrap();
            let sync: [u8; uinput_protocol::EVENT_BYTES] =
                pair[uinput_protocol::EVENT_BYTES..].try_into().unwrap();
            assert_eq!(
                uinput_protocol::decode_event(first),
                (KEY, KeyCode::BTN_SOUTH.0, i32::try_from(index).unwrap())
            );
            assert_eq!(uinput_protocol::decode_event(sync), (SYNCHRONIZE, 0, 0));
        }
    }

    #[test]
    fn helper_socket_send_overflow_tears_down_pad() {
        let (client, _helper) = UnixStream::pair().unwrap();
        let _ = rustix::net::sockopt::set_socket_send_buffer_size(&client, 4096);
        let mut mirrors = Mirrors::default();
        mirrors.pads.insert(3, helper_mirror(client));

        let mut torn_down = false;
        for i in 0..100_000 {
            let _ = mirrors.event(3, KEY, KeyCode::BTN_SOUTH.0, i);
            if mirrors.event(3, SYNCHRONIZE, 0, 0) {
                torn_down = true;
                break;
            }
        }
        assert!(
            torn_down,
            "wedged helper pad must tear down when queue fills"
        );
        assert!(mirrors.waiting_on().is_empty());
    }
}
