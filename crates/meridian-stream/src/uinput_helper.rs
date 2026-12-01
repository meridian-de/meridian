//! Root helper for virtual gamepads over `/dev/uinput`.
//!
//! Only accepts connections from unsandboxed processes of the active seat
//! user, creates strictly gamepad/joystick virtual devices (no keyboard,
//! pointer, power or touch capabilities), relays only validated gamepad
//! events, and tears the device down when the client disconnects or the user
//! leaves the active seat.

use meridian_stream::{
    uinput_device::{ForceFeedback, build_virtual_device},
    uinput_protocol::{
        self, EVENT_BYTES, ValidatedPad, decode_event, encode_rumble, read_handshake, validate_pad,
        write_reply,
    },
};

use std::{
    collections::{HashMap, HashSet},
    io::{self, Read, Write},
    os::{fd::AsFd, unix::net::UnixStream},
    process::ExitCode,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use evdev::{EventType, InputEvent, uinput::VirtualDevice};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    net::sockopt,
};

const SYNCHRONIZE: u16 = EventType::SYNCHRONIZATION.0;
const KEY: u16 = EventType::KEY.0;
const AXIS: u16 = EventType::ABSOLUTE.0;
const MAX_ACTIVE_PADS: usize = 16;
const MAX_WAITING: usize = 256;
const IDLE_EXIT: Duration = Duration::from_mins(1);
const RUMBLE_TICK: Duration = Duration::from_millis(20);
const SEAT_CHECK_TICK: Duration = Duration::from_secs(1);
/// Bounds socket reads per poll turn so a flooding peer cannot starve seat
/// checks or force-feedback handling.
const MAX_READS_PER_TICK: usize = 64;

fn main() -> ExitCode {
    meridian_log::init();
    let (listener, activated) =
        match meridian_desktop::system::listen_unix(&uinput_protocol::socket_path(), 0o666) {
            Ok(pair) => pair,
            Err(error) => {
                tracing::error!("cannot listen on uinput helper socket: {error}");
                return ExitCode::FAILURE;
            }
        };
    let active = Arc::new(AtomicUsize::new(0));
    loop {
        if activated && active.load(Ordering::Acquire) == 0 {
            let mut fds = [PollFd::new(&listener, PollFlags::IN)];
            let timeout = Timespec {
                tv_sec: IDLE_EXIT.as_secs().cast_signed(),
                tv_nsec: 0,
            };
            match poll(&mut fds, Some(&timeout)) {
                Ok(0) if active.load(Ordering::Acquire) == 0 => return ExitCode::SUCCESS,
                Ok(_) => {}
                Err(rustix::io::Errno::INTR) => continue,
                Err(error) => {
                    tracing::warn!("uinput helper poll failed: {error}");
                    return ExitCode::FAILURE;
                }
            }
        }
        match listener.accept() {
            Ok((stream, _)) => {
                let count = Arc::clone(&active);
                if count.fetch_add(1, Ordering::AcqRel) >= MAX_ACTIVE_PADS {
                    count.fetch_sub(1, Ordering::AcqRel);
                    let mut stream = stream;
                    let _ = write_reply(&mut stream, Err("too many active virtual gamepads"));
                    continue;
                }
                if thread::Builder::new()
                    .name("uinput-pad".to_owned())
                    .spawn(move || {
                        serve_pad(stream);
                        count.fetch_sub(1, Ordering::AcqRel);
                    })
                    .is_err()
                {
                    active.fetch_sub(1, Ordering::AcqRel);
                }
            }
            Err(error) => tracing::warn!("uinput helper accept failed: {error}"),
        }
    }
}

fn serve_pad(mut stream: UnixStream) {
    if let Err(error) = stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .and_then(|()| stream.set_write_timeout(Some(Duration::from_secs(5))))
    {
        tracing::warn!("uinput helper could not set socket timeouts: {error}");
        return;
    }
    let Ok(cred) = sockopt::socket_peercred(stream.as_fd()) else {
        let _ = write_reply(&mut stream, Err("cannot identify peer"));
        return;
    };
    let pid = cred.pid.as_raw_nonzero().get().cast_unsigned();
    let uid = cred.uid.as_raw();
    if !meridian_desktop::access::allow_seat_peer(pid, uid) {
        let _ = write_reply(
            &mut stream,
            Err("caller is not an unsandboxed active seat session"),
        );
        return;
    }
    let config = match read_handshake(&mut stream) {
        Ok(config) => config,
        Err(error) => {
            let _ = write_reply(&mut stream, Err(&error.to_string()));
            return;
        }
    };
    let pad = match validate_pad(&config) {
        Ok(pad) => pad,
        Err(error) => {
            let _ = write_reply(&mut stream, Err(&error.to_string()));
            return;
        }
    };
    let mut session = match PadSession::new(pad) {
        Ok(session) => session,
        Err(error) => {
            let _ = write_reply(&mut stream, Err(&error.to_string()));
            return;
        }
    };
    if write_reply(&mut stream, Ok(())).is_err() {
        return;
    }
    if stream.set_nonblocking(true).is_err() {
        return;
    }
    session.run(&mut stream, pid, uid);
    session.release_all();
}

struct PadSession {
    device: VirtualDevice,
    allowed_keys: HashSet<u16>,
    allowed_axes: HashSet<u16>,
    resting: HashMap<u16, i32>,
    waiting: Vec<InputEvent>,
    pressed: HashSet<u16>,
    moved: HashSet<u16>,
    ff: ForceFeedback,
    last_rumble: (u16, u16),
}

impl PadSession {
    fn new(pad: ValidatedPad) -> io::Result<Self> {
        let device = build_virtual_device(
            pad.name.as_bytes(),
            pad.ids,
            &pad.keys,
            &pad.axes,
            pad.rumble,
        )?;
        let resting = pad
            .axes
            .iter()
            .map(|axis| (axis.code, axis.value))
            .collect();
        Ok(Self {
            device,
            allowed_keys: pad.key_set,
            allowed_axes: pad.axis_set,
            resting,
            waiting: Vec::new(),
            pressed: HashSet::new(),
            moved: HashSet::new(),
            ff: ForceFeedback::default(),
            last_rumble: (0, 0),
        })
    }

    fn run(&mut self, stream: &mut UnixStream, pid: u32, uid: u32) {
        let mut frames = FrameBuffer::default();
        let mut last_seat_check = Instant::now();
        loop {
            let Some((stream_ready, uinput_ready)) = self.poll_ready(stream) else {
                return;
            };
            if last_seat_check.elapsed() >= SEAT_CHECK_TICK {
                last_seat_check = Instant::now();
                if !meridian_desktop::access::allow_seat_peer(pid, uid) {
                    return;
                }
            }
            if stream_ready && !self.drain_stream(stream, &mut frames) {
                return;
            }
            let now = Instant::now();
            if uinput_ready && self.ff.handle(&mut self.device, now).is_err() {
                return;
            }
            if !self.send_rumble(stream, now) {
                return;
            }
        }
    }

    fn poll_ready(&self, stream: &UnixStream) -> Option<(bool, bool)> {
        let tick = if self.ff.is_playing() {
            RUMBLE_TICK
        } else {
            SEAT_CHECK_TICK
        };
        let timeout = Timespec {
            tv_sec: tick.as_secs().cast_signed(),
            tv_nsec: tick.subsec_nanos().into(),
        };
        loop {
            let mut fds = [
                PollFd::new(stream, PollFlags::IN),
                PollFd::new(&self.device, PollFlags::IN),
            ];
            match poll(&mut fds, Some(&timeout)) {
                Ok(_) => return Some((!fds[0].revents().is_empty(), !fds[1].revents().is_empty())),
                Err(rustix::io::Errno::INTR) => {}
                Err(error) => {
                    tracing::warn!("uinput helper session poll failed: {error}");
                    return None;
                }
            }
        }
    }

    fn drain_stream(&mut self, stream: &mut UnixStream, frames: &mut FrameBuffer) -> bool {
        let mut buf = [0u8; 512];
        for _ in 0..MAX_READS_PER_TICK {
            match stream.read(&mut buf) {
                Ok(0) => return false,
                Ok(n) => {
                    if !frames.push(&buf[..n], |kind, code, value| {
                        self.apply_event(kind, code, value)
                    }) {
                        return false;
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return true,
                Err(error) => {
                    tracing::debug!("uinput helper client read failed: {error}");
                    return false;
                }
            }
        }
        true
    }

    fn send_rumble(&mut self, stream: &mut UnixStream, now: Instant) -> bool {
        let rumble = self.ff.rumble_now(now);
        if rumble == self.last_rumble {
            return true;
        }
        let packet = encode_rumble(rumble.0, rumble.1);
        match stream.write(&packet) {
            Ok(n) if n == packet.len() => {
                self.last_rumble = rumble;
                true
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => true,
            Ok(_) => false,
            Err(error) => {
                tracing::debug!("uinput helper rumble write failed: {error}");
                false
            }
        }
    }

    fn apply_event(&mut self, kind: u16, code: u16, value: i32) -> bool {
        match kind {
            SYNCHRONIZE if code == 0 => {
                let batch = std::mem::take(&mut self.waiting);
                if !batch.is_empty()
                    && let Err(error) = self.device.emit(&batch)
                {
                    tracing::warn!("uinput device emit failed: {error}");
                    return false;
                }
            }
            _ if self.waiting.len() >= MAX_WAITING => {}
            KEY if self.allowed_keys.contains(&code) => {
                if value == 0 {
                    self.pressed.remove(&code);
                } else {
                    self.pressed.insert(code);
                }
                self.waiting.push(InputEvent::new(kind, code, value));
            }
            AXIS if self.allowed_axes.contains(&code) => {
                self.moved.insert(code);
                self.waiting.push(InputEvent::new(kind, code, value));
            }
            _ => {}
        }
        true
    }

    fn release_all(&mut self) {
        self.waiting.clear();
        for code in std::mem::take(&mut self.pressed) {
            self.waiting.push(InputEvent::new(KEY, code, 0));
        }
        for code in std::mem::take(&mut self.moved) {
            let resting = self.resting.get(&code).copied().unwrap_or(0);
            self.waiting.push(InputEvent::new(AXIS, code, resting));
        }
        let batch = std::mem::take(&mut self.waiting);
        if !batch.is_empty()
            && let Err(error) = self.device.emit(&batch)
        {
            tracing::warn!("uinput device release failed: {error}");
        }
    }
}

#[derive(Default)]
struct FrameBuffer {
    tail: [u8; EVENT_BYTES],
    len: usize,
}

impl FrameBuffer {
    fn push(&mut self, mut slice: &[u8], mut on_event: impl FnMut(u16, u16, i32) -> bool) -> bool {
        if self.len > 0 {
            let take = (EVENT_BYTES - self.len).min(slice.len());
            self.tail[self.len..self.len + take].copy_from_slice(&slice[..take]);
            self.len += take;
            slice = &slice[take..];
            if self.len == EVENT_BYTES {
                self.len = 0;
                let (kind, code, value) = decode_event(self.tail);
                if !on_event(kind, code, value) {
                    return false;
                }
            }
        }
        let chunks = slice.chunks_exact(EVENT_BYTES);
        let rem = chunks.remainder();
        for chunk in chunks {
            let packet: [u8; EVENT_BYTES] = chunk.try_into().expect("8-byte chunk");
            let (kind, code, value) = decode_event(packet);
            if !on_event(kind, code, value) {
                return false;
            }
        }
        if !rem.is_empty() {
            self.tail[..rem.len()].copy_from_slice(rem);
            self.len = rem.len();
        }
        true
    }
}
