//! The PC's socket, read on a thread of its own: what the client's hands do goes
//! to the compositor at once, whatever the pictures are up to.

use std::{
    io,
    net::{SocketAddr, UdpSocket},
    os::fd::{AsFd, BorrowedFd, OwnedFd},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU32, AtomicU64, Ordering},
        mpsc::{self, Receiver, SyncSender, TrySendError},
    },
    thread,
    time::Instant,
};

use rustix::{
    event::{EventfdFlags, PollFd, PollFlags, eventfd, poll},
    io::Errno,
    time::Timespec,
};

use crate::{
    emulate::Emulation,
    net::{
        self, Carries,
        input::{self, Input, Receiving},
        secure::Channel,
        wire::{self, PadDescription, Reader},
    },
    pads::Mirrors,
    serve::{ServeError, clock_us, send_sealed},
};

/// Datagrams waiting for the main thread, before more are dropped as the
/// socket's buffer would drop them.
const MAX_WAITING: usize = 4096;
const RUMBLING_LOOKS: Timespec = Timespec {
    tv_sec: 0,
    tv_nsec: 50_000_000,
};

/// What came for the main thread.
pub enum Arrival {
    /// A datagram not of the stream, as it came.
    Raw(Vec<u8>, SocketAddr),
    /// What the stream's client said.
    Plain(Vec<u8>),
    Failed(io::Error),
}

/// The connection being streamed to, which input is taken from.
pub struct Live {
    pub address: SocketAddr,
    pub channel: Arc<Channel>,
    pub output: String,
}

pub struct Arrivals {
    received: Receiver<Arrival>,
    wake: OwnedFd,
    live: Arc<Mutex<Option<Arc<Live>>>>,
    nudge: OwnedFd,
    inputs: Arc<AtomicU32>,
    heard_us: Arc<AtomicU64>,
    pads: Arc<Mutex<Mirrors>>,
}

impl Arrivals {
    /// Starts reading `socket`.
    ///
    /// # Errors
    /// When the socket cannot be shared.
    pub fn start(socket: &UdpSocket) -> Result<Self, io::Error> {
        let flags = EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK;
        let wake = eventfd(0, flags)?;
        let nudge = eventfd(0, flags)?;
        let (sent, received) = mpsc::sync_channel(MAX_WAITING);
        let arrivals = Self {
            received,
            wake,
            live: Arc::default(),
            nudge,
            inputs: Arc::default(),
            heard_us: Arc::default(),
            pads: Arc::default(),
        };
        let socket = socket.try_clone()?;
        let wake = arrivals.wake.try_clone()?;
        let nudge = arrivals.nudge.try_clone()?;
        let live = Arc::clone(&arrivals.live);
        let inputs = Arc::clone(&arrivals.inputs);
        let heard_us = Arc::clone(&arrivals.heard_us);
        let pads = Arc::clone(&arrivals.pads);
        thread::Builder::new()
            .name("arrivals".to_owned())
            .spawn(move || {
                let tid = rustix::thread::gettid().as_raw_nonzero().get();
                meridian_realtime::join(tid);
                Reading {
                    socket,
                    sent,
                    wake,
                    nudge,
                    live,
                    inputs,
                    heard_us,
                    pads,
                    current: None,
                    emulation: None,
                    last_emulation_try: None,
                    receiving: Receiving::default(),
                    scratch: Vec::with_capacity(net::DATAGRAM + 64),
                    pads_waited_on: Vec::new(),
                }
                .run();
                meridian_realtime::leave(tid);
            })?;
        Ok(arrivals)
    }

    /// What to wait on for something to have come.
    pub fn wake(&self) -> &OwnedFd {
        &self.wake
    }

    /// What came since the last call.
    pub fn take(&self) -> Vec<Arrival> {
        let mut drained = [0; 8];
        let _ = rustix::io::read(&self.wake, &mut drained);
        self.received.try_iter().collect()
    }

    /// Starts taking input from `live`, or stops.
    pub fn stream_to(&self, live: Option<Live>) {
        self.heard_us.store(clock_us(), Ordering::Relaxed);
        self.inputs.store(0, Ordering::Relaxed);
        *self.pads.lock().unwrap_or_else(PoisonError::into_inner) = Mirrors::default();
        *self.live.lock().unwrap_or_else(PoisonError::into_inner) = live.map(Arc::new);
        let _ = rustix::io::write(&self.nudge, &1_u64.to_ne_bytes());
    }

    /// Makes a gamepad for one of the client's.
    pub fn add_pad(&self, pad: &PadDescription) {
        self.pads
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .add(pad);
        let _ = rustix::io::write(&self.nudge, &1_u64.to_ne_bytes());
    }

    pub fn remove_pad(&self, pad: u8) {
        self.pads
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(pad);
        let _ = rustix::io::write(&self.nudge, &1_u64.to_ne_bytes());
    }

    pub fn inputs(&self) -> u32 {
        self.inputs.load(Ordering::Relaxed)
    }

    /// When the stream's client was last heard of, on this machine's clock.
    pub fn heard_us(&self) -> u64 {
        self.heard_us.load(Ordering::Relaxed)
    }
}

struct ReadyPad {
    pad: u8,
    readable: bool,
    writable: bool,
}

struct WaitReady {
    socket: bool,
    emulation: bool,
    pads: Vec<ReadyPad>,
}

struct Reading {
    pads: Arc<Mutex<Mirrors>>,
    socket: UdpSocket,
    sent: SyncSender<Arrival>,
    wake: OwnedFd,
    nudge: OwnedFd,
    live: Arc<Mutex<Option<Arc<Live>>>>,
    inputs: Arc<AtomicU32>,
    heard_us: Arc<AtomicU64>,
    current: Option<Arc<Live>>,
    emulation: Option<Emulation>,
    last_emulation_try: Option<Instant>,
    receiving: Receiving,
    scratch: Vec<u8>,
    pads_waited_on: Vec<(u8, OwnedFd)>,
}

impl Reading {
    fn run(&mut self) {
        if let Err(error) = self.read_until_failed() {
            self.pass_on(Arrival::Failed(error));
        }
    }

    fn pass_on(&self, arrival: Arrival) {
        match self.sent.try_send(arrival) {
            Ok(()) => {
                let _ = rustix::io::write(&self.wake, &1_u64.to_ne_bytes());
            }
            Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => {
                tracing::debug!("a datagram dropped: too many waiting");
            }
        }
    }

    fn read_until_failed(&mut self) -> io::Result<()> {
        let mut datagram = [0; 2048];
        loop {
            let ready = self.wait()?;
            self.follow_live();
            if ready.emulation
                && let Some(emulation) = &mut self.emulation
                && let Err(error) = emulation.heard()
            {
                tracing::warn!("input connection to the compositor broke, reconnecting: {error}");
                self.emulation = None;
                self.last_emulation_try = Some(Instant::now());
                if let Some(live) = &self.current {
                    self.emulation = Emulation::new(&live.output)
                        .inspect_err(|error| tracing::warn!("input cannot reach the PC: {error}"))
                        .ok();
                }
            }
            self.follow_rumbling(&ready.pads);
            if !ready.socket {
                continue;
            }
            loop {
                match self.socket.recv_from(&mut datagram) {
                    Ok((length, from)) => self.heard(&datagram[..length], from),
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                    Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {}
                    Err(error) => return Err(error),
                }
            }
        }
    }

    fn wait(&self) -> io::Result<WaitReady> {
        let emulation = self.emulation.as_ref().map(Emulation::fd);
        let emulation_fd: Option<BorrowedFd<'_>> = emulation.as_ref().map(AsFd::as_fd);
        let (rumbling, write_flags) = {
            let pads = self.pads.lock().unwrap_or_else(PoisonError::into_inner);
            let write_flags: Vec<bool> = self
                .pads_waited_on
                .iter()
                .map(|(pad, _)| pads.wants_write(*pad))
                .collect();
            (pads.rumbling(), write_flags)
        };
        let mut fds = vec![
            PollFd::new(&self.socket, PollFlags::IN),
            PollFd::new(&self.nudge, PollFlags::IN),
        ];
        if let Some(emulation) = emulation_fd {
            fds.push(PollFd::from_borrowed_fd(emulation, PollFlags::IN));
        }
        let first_pad = fds.len();
        fds.extend(
            self.pads_waited_on
                .iter()
                .zip(write_flags)
                .map(|((_, fd), wants_write)| {
                    let events = if wants_write {
                        PollFlags::IN | PollFlags::OUT
                    } else {
                        PollFlags::IN
                    };
                    PollFd::new(fd, events)
                }),
        );
        let timeout = rumbling.then_some(&RUMBLING_LOOKS);
        loop {
            match poll(&mut fds, timeout) {
                Ok(_) => break,
                Err(Errno::INTR) => {}
                Err(error) => return Err(error.into()),
            }
        }
        let emulation = emulation_fd.is_some() && !fds[2].revents().is_empty();
        let pads = self
            .pads_waited_on
            .iter()
            .zip(&fds[first_pad..])
            .filter_map(|((pad, _), fd)| {
                let revents = fd.revents();
                if revents.is_empty() {
                    return None;
                }
                Some(ReadyPad {
                    pad: *pad,
                    readable: revents.intersects(PollFlags::IN | PollFlags::HUP | PollFlags::ERR),
                    writable: revents.contains(PollFlags::OUT),
                })
            })
            .collect();
        Ok(WaitReady {
            socket: !fds[0].revents().is_empty(),
            emulation,
            pads,
        })
    }

    fn follow_rumbling(&mut self, ready: &[ReadyPad]) {
        let now = Instant::now();
        let (rumbles, updated_waited) = {
            let mut pads = self.pads.lock().unwrap_or_else(PoisonError::into_inner);
            let mut changed = false;
            for item in ready {
                if item.writable {
                    changed |= pads.flush_out(item.pad);
                }
                if item.readable {
                    changed |= pads.heard(item.pad, now);
                }
            }
            let updated_waited = changed.then(|| pads.waiting_on());
            (pads.rumbles(now), updated_waited)
        };
        if let Some(waited) = updated_waited {
            self.pads_waited_on = waited;
        }
        let Some(live) = self.current.clone() else {
            return;
        };
        for rumble in rumbles {
            if let Err(error) = send_sealed(
                &self.socket,
                live.address,
                &live.channel,
                &rumble.to_bytes(),
                &mut self.scratch,
                Carries::Urgent,
            ) {
                tracing::debug!("cannot tell the client of a rumble: {error}");
            }
        }
    }

    fn follow_live(&mut self) {
        let mut drained = [0; 8];
        let _ = rustix::io::read(&self.nudge, &mut drained);
        self.pads_waited_on = self
            .pads
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .waiting_on();
        let live = self
            .live
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let same = match (&live, &self.current) {
            (Some(new), Some(old)) => Arc::ptr_eq(new, old),
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        self.emulation = None;
        self.receiving = Receiving::default();
        self.emulation = live.as_ref().and_then(|live| {
            Emulation::new(&live.output)
                .inspect_err(|error| tracing::warn!("input cannot reach the PC: {error}"))
                .ok()
        });
        self.current = live;
    }

    fn heard(&mut self, datagram: &[u8], from: SocketAddr) {
        let mut plain = [0; net::DATAGRAM];
        if let Some(live) = self.current.clone()
            && live.address == from
            && let [wire::SEALED, sealed @ ..] = datagram
            && let Some(read) = live.channel.open(sealed, &mut plain)
        {
            self.heard_us.store(clock_us(), Ordering::Relaxed);
            let plain = &plain[..read];
            let answered = match plain.first() {
                Some(&wire::INPUT) => self.input(plain, &live),
                Some(&wire::PING) => self.ping(plain, &live),
                _ => {
                    self.pass_on(Arrival::Plain(plain.to_vec()));
                    Ok(())
                }
            };
            if let Err(error) = answered {
                tracing::debug!("cannot answer the client: {error}");
            }
            return;
        }
        self.pass_on(Arrival::Raw(datagram.to_vec(), from));
    }

    fn input(&mut self, plain: &[u8], live: &Live) -> Result<(), ServeError> {
        let Some((new, through)) = self.receiving.take(plain) else {
            return Ok(());
        };
        tracing::debug!(?new, "input from the client");
        let mut pads_changed = false;
        for input in &new {
            match *input {
                Input::Pad {
                    pad,
                    kind,
                    code,
                    value,
                } => {
                    pads_changed |= self
                        .pads
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .event(pad, kind, code, value);
                }
                Input::LetGo => {
                    pads_changed |= self
                        .pads
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .let_go();
                }
                _ => {}
            }
        }
        if pads_changed {
            self.pads_waited_on = self
                .pads
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .waiting_on();
        }
        if self.emulation.is_none()
            && self
                .last_emulation_try
                .is_none_or(|at| at.elapsed() >= std::time::Duration::from_secs(1))
        {
            self.last_emulation_try = Some(Instant::now());
            self.emulation = Emulation::new(&live.output)
                .inspect_err(|error| tracing::warn!("input cannot reach the PC: {error}"))
                .ok();
        }
        if let Some(emulation) = &mut self.emulation {
            emulation.apply(&new);
        }
        let Some(through) = through else {
            return Ok(());
        };
        self.inputs.store(through + 1, Ordering::Relaxed);
        let heard = input::heard_datagram(through, clock_us());
        send_sealed(
            &self.socket,
            live.address,
            &live.channel,
            &heard,
            &mut self.scratch,
            Carries::Urgent,
        )
    }

    fn ping(&mut self, plain: &[u8], live: &Live) -> Result<(), ServeError> {
        let Some(sent) = Reader(&plain[1..]).u64() else {
            return Ok(());
        };
        let mut pong = vec![wire::PONG];
        pong.extend_from_slice(&sent.to_le_bytes());
        pong.extend_from_slice(&clock_us().to_le_bytes());
        send_sealed(
            &self.socket,
            live.address,
            &live.channel,
            &pong,
            &mut self.scratch,
            Carries::Urgent,
        )
    }
}
