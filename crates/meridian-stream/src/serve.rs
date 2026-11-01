//! The PC's end: waits for a paired device with the right password, then sends
//! it a display as it is drawn.

use std::{
    collections::{HashMap, HashSet},
    io,
    net::{SocketAddr, UdpSocket},
    os::fd::AsFd,
    path::PathBuf,
    sync::{
        Arc,
        mpsc::{self, Receiver},
    },
    thread,
    time::{Duration, Instant},
};

use meridian_video::{nal, video::Rate};
use snow::HandshakeState;
use wayland_client::protocol::wl_output::Transform;
use zeroize::Zeroize;

use crate::{
    ServeArgs,
    arrivals::{Arrival, Arrivals, Live},
    encode::{Asked, EncodeError, Encoder, RunError, Took},
    frames::{self, FrameSource, FramesError},
    net::{
        self,
        control::Control,
        identity::{Identity, IdentityError, Paired},
        rate::RateControl,
        recovery::Recovery,
        secure::{self, Channel, SESSION},
        shards::{self, ShardError},
        steer::Steer,
        wire::{self, Message, Report},
    },
    password,
    pointer_look::{self, Seen, Watch},
    sound::{Listener, Sink},
    turn_from,
};

/// Bits a pixel that look right at the start, before the link has been seen.
const START_BITS_A_PIXEL: f64 = 0.1;
const MOST_OVER_START: u64 = 2;
/// What an encoder is made with, before what suits its size is worked out.
const LEAST_START: u64 = 2_000_000;
/// How fast a picture goes out. Fast enough to hardly add to the wait, and
/// well below what bursts on Wi-Fi lose.
const LEAST_PACE: u64 = 200_000_000;
const MOST_PACE: u64 = 800_000_000;
const PACE_OVER_RATE: u64 = 4;
const BURST: usize = 16;

const PASSWORD_TRIES: u8 = 3;
/// Silence after which the other end is taken to be gone.
const SILENCE: Duration = Duration::from_secs(5);
const LOOK_EVERY: Duration = Duration::from_millis(25);
const KNOCK_EVERY: Duration = Duration::from_millis(250);
/// With nothing newer to send, how long the newest picture goes unconfirmed
/// before it is taken to be lost whole, which nothing else would show.
const UNCONFIRMED_FOR: Duration = Duration::from_millis(150);
/// Connections being talked to at once, before the oldest is let go of.
const MOST_PENDING: usize = 4;

#[derive(Debug, thiserror::Error)]
pub enum ServeError {
    #[error("cannot talk on the network: {0}")]
    Socket(#[from] io::Error),
    #[error(transparent)]
    Identity(#[from] IdentityError),
    #[error(transparent)]
    Secure(#[from] snow::Error),
    #[error(transparent)]
    Frames(#[from] FramesError),
    #[error(transparent)]
    Encode(#[from] EncodeError),
    #[error(transparent)]
    Shards(#[from] ShardError),
    #[error(transparent)]
    Run(#[from] RunError),
}

/// This machine's clock, as a stream's pictures say when they were told and
/// sent.
pub fn clock_us() -> u64 {
    let now = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    now.tv_sec.cast_unsigned() * 1_000_000 + now.tv_nsec.cast_unsigned() / 1000
}

enum Pending {
    /// The second message of the handshake, in case it was lost.
    Greeting(Box<HandshakeState>, Vec<u8>),
    Talking(Box<Talking>),
}

struct Talking {
    channel: Channel,
    control: Control,
    tries_left: u8,
    checking: Option<Receiver<bool>>,
    turn: Option<Transform>,
    heard: Instant,
}

struct Active {
    address: SocketAddr,
    channel: Arc<Channel>,
    control: Control,
    source: FrameSource,
    encoder: Option<Encoder>,
    turn: Transform,
    recovery: Recovery,
    rate: RateControl,
    kept_frame: Option<(u32, usize, Duration)>,
    accepted: bool,
    ended: Option<String>,
    last_sent: Option<(u32, Instant)>,
    good: Option<u32>,
    looks_seen: Receiver<Seen>,
    _looks: Option<Watch>,
    _sink: Option<Sink>,
    looks_told: HashSet<u64>,
    look: Option<u64>,
    held: bool,
}

struct Server<'a> {
    cli: &'a ServeArgs,
    socket: Arc<UdpSocket>,
    identity: Identity,
    pending: HashMap<SocketAddr, Pending>,
    active: Option<Active>,
    log: Option<io::BufWriter<std::fs::File>>,
    arrivals: Arrivals,
    random: u64,
    last_knock: Option<Instant>,
}

pub(crate) fn send_sealed(
    socket: &UdpSocket,
    to: SocketAddr,
    channel: &Channel,
    plain: &[u8],
    out: &mut Vec<u8>,
) -> Result<(), ServeError> {
    out.clear();
    out.push(wire::SEALED);
    channel.seal(plain, out)?;
    send_datagram(socket, to, out)
}

fn send_datagram(socket: &UdpSocket, to: SocketAddr, datagram: &[u8]) -> Result<(), ServeError> {
    loop {
        match socket.send_to(datagram, to) {
            Ok(_) => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_micros(100));
            }
            // A port nobody is on just then, or a network going away: the
            // silence is what ends a session.
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::ConnectionRefused
                        | io::ErrorKind::HostUnreachable
                        | io::ErrorKind::NetworkUnreachable
                        | io::ErrorKind::NetworkDown
                ) || error.raw_os_error() == Some(libc::ENOBUFS) =>
            {
                tracing::debug!("cannot send to {to}: {error}");
                return Ok(());
            }
            Err(error) => return Err(error.into()),
        }
    }
}

fn start_rate(picture: (u32, u32), pictures: u32) -> u64 {
    let pixels = f64::from(picture.0) * f64::from(picture.1) * f64::from(pictures);
    (pixels * START_BITS_A_PIXEL) as u64
}

impl Server<'_> {
    fn heard(&mut self, datagram: &[u8], from: SocketAddr) -> Result<(), ServeError> {
        match datagram {
            [wire::HANDSHAKE, 0, message @ ..] => self.first_message(message, from),
            [wire::HANDSHAKE, 2, message @ ..] => self.third_message(message, from),
            [wire::SEALED, sealed @ ..] => {
                self.sealed(sealed, from);
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn first_message(&mut self, message: &[u8], from: SocketAddr) -> Result<(), ServeError> {
        if let Some(Pending::Greeting(_, second)) = self.pending.get(&from) {
            return send_datagram(&self.socket, from, second);
        }
        if self.pending.len() >= MOST_PENDING {
            let oldest = self.pending.keys().next().copied();
            if let Some(oldest) = oldest {
                self.pending.remove(&oldest);
            }
        }
        let mut noise = secure::handshake(SESSION, &self.identity.private, None, false)?;
        let mut read = vec![0; secure::NOISE_MESSAGE];
        if noise.read_message(message, &mut read).is_err() {
            return Ok(());
        }
        let mut second = vec![wire::HANDSHAKE, 1];
        second.resize(2 + secure::NOISE_MESSAGE, 0);
        let written = noise.write_message(&[], &mut second[2..])?;
        second.truncate(2 + written);
        send_datagram(&self.socket, from, &second)?;
        self.pending
            .insert(from, Pending::Greeting(Box::new(noise), second));
        Ok(())
    }

    fn third_message(&mut self, message: &[u8], from: SocketAddr) -> Result<(), ServeError> {
        if !matches!(self.pending.get(&from), Some(Pending::Greeting(..))) {
            return Ok(());
        }
        let Some(Pending::Greeting(mut noise, _)) = self.pending.remove(&from) else {
            return Ok(());
        };
        let mut read = vec![0; secure::NOISE_MESSAGE];
        if noise.read_message(message, &mut read).is_err() {
            return Ok(());
        }
        let known = noise
            .get_remote_static()
            .is_some_and(|key| self.identity.knows(Paired::Devices, key));
        let mut talking = Talking {
            channel: Channel::new(*noise)?,
            control: Control::default(),
            tries_left: PASSWORD_TRIES,
            checking: None,
            turn: None,
            heard: Instant::now(),
        };
        if known {
            tracing::info!("a paired device came from {from}");
        } else {
            tracing::info!("a device that was not paired came from {from}");
            talking.control.send(&Message::Bye(
                "this device is not paired with the PC".to_owned(),
            ));
            talking.tries_left = 0;
        }
        self.pending
            .insert(from, Pending::Talking(Box::new(talking)));
        Ok(())
    }

    fn sealed(&mut self, sealed: &[u8], from: SocketAddr) {
        let mut plain = [0; net::DATAGRAM];
        if let Some(Pending::Talking(talking)) = self.pending.get_mut(&from)
            && let Some(read) = talking.channel.open(sealed, &mut plain)
        {
            talking.heard = Instant::now();
            if let Some(message) = talking.control.heard(&plain[..read]) {
                Self::to_talking(talking, message, self.cli.pam_service.as_deref());
            }
            plain.zeroize();
        }
    }

    fn plain(&mut self, plain: &[u8]) {
        let Some(active) = &mut self.active else {
            return;
        };
        match plain.first() {
            Some(&wire::REPORT) => {
                if let Some(report) = Report::read(plain) {
                    active.report(&report);
                }
            }
            Some(&wire::CONTROL) => {
                if let Some(Message::Bye(why)) = active.control.heard(plain) {
                    active.ended = Some(why);
                }
            }
            Some(&wire::STEER) => {
                if let Some(steer) = Steer::read(plain) {
                    active.source.steer(steer.period_ns, steer.shift_ns);
                }
            }
            _ => {}
        }
    }

    fn to_talking(talking: &mut Talking, message: Message, service: Option<&str>) {
        match message {
            Message::Hello {
                version,
                codecs,
                turn,
            } => {
                if talking.tries_left == 0 {
                    return;
                }
                if version != wire::VERSION || codecs & wire::CODEC_H265 == 0 {
                    talking.tries_left = 0;
                    talking.control.send(&Message::Bye(
                        "the two machines do not speak the same version".to_owned(),
                    ));
                    return;
                }
                talking.turn = turn_from(&turn.to_string()).ok();
                talking.control.send(&Message::AskPassword);
            }
            Message::Password(given) => {
                if talking.checking.is_none() && talking.tries_left > 0 && talking.turn.is_some() {
                    let service = service.unwrap_or(password::SERVICE).to_owned();
                    talking.checking = Some(password::check(service, given));
                }
            }
            Message::Bye(_) => talking.tries_left = 0,
            _ => {}
        }
    }

    fn check_passwords(&mut self) -> Result<(), ServeError> {
        let mut right = None;
        for (address, pending) in &mut self.pending {
            let Pending::Talking(talking) = pending else {
                continue;
            };
            let Some(answer) = talking
                .checking
                .as_ref()
                .and_then(|got| got.try_recv().ok())
            else {
                continue;
            };
            talking.checking = None;
            if answer {
                right = Some(*address);
                break;
            }
            talking.tries_left = talking.tries_left.saturating_sub(1);
            tracing::info!(
                "a wrong password from {address}, {} left",
                talking.tries_left
            );
            talking.control.send(&if talking.tries_left == 0 {
                Message::Bye("too many wrong passwords".to_owned())
            } else {
                Message::WrongPassword {
                    left: talking.tries_left,
                }
            });
        }
        if let Some(address) = right
            && let Some(Pending::Talking(talking)) = self.pending.remove(&address)
        {
            self.take_over(address, *talking)?;
        }
        Ok(())
    }

    fn take_over(&mut self, address: SocketAddr, talking: Talking) -> Result<(), ServeError> {
        if let Some(mut old) = self.active.take() {
            tracing::info!("{address} takes the stream over from {}", old.address);
            old.control.send(&Message::Bye(
                "another device took the stream over".to_owned(),
            ));
            if let Some(word) = old.control.due(Instant::now()) {
                let mut out = Vec::new();
                send_sealed(&self.socket, old.address, &old.channel, &word, &mut out)?;
            }
        }
        let source = FrameSource::open(&self.cli.output)?;
        let now = Instant::now();
        let channel = Arc::new(talking.channel);
        self.arrivals.stream_to(Some(Live {
            address,
            channel: Arc::clone(&channel),
            output: self.cli.output.clone(),
        }));
        let (seen, looks_seen) = mpsc::channel();
        let looks = pointer_look::watch(&self.cli.output, seen, self.arrivals.wake().try_clone()?)
            .inspect_err(|error| tracing::warn!("the pointer's look is not told: {error}"))
            .ok();
        let sink = Sink::start(Listener {
            socket: Arc::clone(&self.socket),
            address,
            channel: Arc::clone(&channel),
        })
        .inspect_err(|error| tracing::warn!("the PC's sound stays on the PC: {error}"))
        .ok();
        self.active = Some(Active {
            address,
            channel,
            control: talking.control,
            source,
            encoder: None,
            turn: talking.turn.unwrap_or(Transform::Normal),
            recovery: Recovery::default(),
            rate: RateControl::new(1, 1, now),
            kept_frame: None,
            accepted: false,
            ended: None,
            last_sent: None,
            good: None,
            looks_seen,
            _looks: looks,
            _sink: sink,
            looks_told: HashSet::new(),
            look: None,
            held: false,
        });
        Ok(())
    }

    fn say_what_is_due(&mut self) -> Result<(), ServeError> {
        let now = Instant::now();
        let mut out = Vec::new();
        let mut gone = Vec::new();
        for (address, pending) in &mut self.pending {
            let Pending::Talking(talking) = pending else {
                continue;
            };
            if let Some(word) = talking.control.due(now) {
                send_sealed(&self.socket, *address, &talking.channel, &word, &mut out)?;
            }
            let said_all = talking.tries_left == 0 && talking.control.is_settled();
            if said_all || now.duration_since(talking.heard) > SILENCE {
                gone.push(*address);
            }
        }
        for address in gone {
            self.pending.remove(&address);
        }
        if let Some(active) = &mut self.active
            && let Some(word) = active.control.due(now)
        {
            send_sealed(
                &self.socket,
                active.address,
                &active.channel,
                &word,
                &mut out,
            )?;
        }
        Ok(())
    }

    /// Knocks on the client's address, for a PC it could not otherwise reach.
    fn knock(&mut self) -> Result<(), ServeError> {
        let Some(to) = self.cli.knock else {
            return Ok(());
        };
        let due = self
            .last_knock
            .is_none_or(|last| last.elapsed() >= KNOCK_EVERY);
        if due && self.active.is_none() && !self.pending.contains_key(&to) {
            send_datagram(&self.socket, to, &[wire::KNOCK])?;
            self.last_knock = Some(Instant::now());
        }
        Ok(())
    }

    fn loses_one(&mut self) -> bool {
        // Xorshift: nothing here has to be unpredictable.
        let mut x = self.random;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.random = x;
        (x % 10_000) < u64::from(self.cli.lose_hundredths)
    }

    fn send_picture(
        &mut self,
        number: u32,
        refers_to: Option<u32>,
        took: &Took,
        (told_us, after_input): (u64, u32),
    ) -> Result<(usize, Duration), ServeError> {
        let Some(active) = &self.active else {
            return Ok((0, Duration::ZERO));
        };
        let overhead = active.rate.overhead();
        let bits = active.rate.bits();
        let pace = self
            .cli
            .pace
            .unwrap_or_else(|| (bits * PACE_OVER_RATE).clamp(LEAST_PACE, MOST_PACE));
        let cut = shards::cut(&took.stream, overhead)?;
        let counts = shards::counts(took.stream.len(), overhead);
        let headers = shards::headers(
            number,
            refers_to,
            took.stream.len(),
            told_us,
            after_input,
            counts,
        );
        let started = Instant::now();
        let mut sent_bytes: u64 = 0;
        let mut plain = Vec::with_capacity(net::DATAGRAM);
        let mut out = Vec::with_capacity(net::DATAGRAM + 64);
        for (at, (mut header, shard)) in headers.zip(&cut).enumerate() {
            if at % BURST == 0 {
                let due = Duration::from_secs_f64(sent_bytes as f64 * 8.0 / pace as f64);
                if let Some(left) = due.checked_sub(started.elapsed()) {
                    thread::sleep(left);
                }
            }
            if self.loses_one() {
                continue;
            }
            let Some(active) = &mut self.active else {
                break;
            };
            header.sent_us = clock_us();
            plain.clear();
            header.write(&mut plain);
            plain.extend_from_slice(shard);
            send_sealed(
                &self.socket,
                active.address,
                &active.channel,
                &plain,
                &mut out,
            )?;
            sent_bytes += out.len() as u64;
        }
        Ok((cut.len(), started.elapsed()))
    }

    fn stream_step(&mut self) -> Result<(), ServeError> {
        let rate = self.cli.rate;
        let bits = self.cli.bits;
        let Some(active) = &mut self.active else {
            return Ok(());
        };
        let after_input = self.arrivals.inputs();
        active.take_events(rate, bits)?;
        active.tell_pointer();
        let mut frames = active.source.take_frames();
        let newest = frames.pop();
        for older in frames {
            active.source.release(older.serial);
        }
        let Some(encoder) = &mut active.encoder else {
            if let Some(frame) = newest {
                active.source.release(frame.serial);
            }
            return Ok(());
        };
        if newest.is_none()
            && let Some((number, sent)) = active.last_sent
            && active.good.is_none_or(|good| good < number)
            && sent.elapsed() >= UNCONFIRMED_FOR
        {
            active.recovery.report(&Report {
                lost: Some(number),
                ..Report::default()
            });
        }
        let plan = active.recovery.plan();
        let (took, told_us) = if let Some(mut frame) = newest {
            let told_us = clock_us() - frame.told.elapsed().as_micros() as u64;
            let fence = frame.fence.take();
            let held = active
                .kept_frame
                .replace((frame.serial, frame.image, frame.shown));
            let source = &active.source;
            let took = encoder.encode(frame.image, fence, frame.shown, Some(&plan), || {
                if let Some((serial, ..)) = held {
                    source.release(serial);
                }
            })?;
            (took, told_us)
        } else if active.recovery.needs_a_picture()
            && let Some((_, image, shown)) = active.kept_frame
        {
            let told_us = clock_us();
            let took = encoder.encode(image, None, shown, Some(&plan), || {})?;
            (took, told_us)
        } else {
            return Ok(());
        };
        let (number, refers_to) = active.recovery.encoded(&plan, took.order);
        active.last_sent = Some((number, Instant::now()));
        let bits = active.rate.bits();
        let (shards, sending) =
            self.send_picture(number, refers_to, &took, (told_us, after_input))?;
        if let Some(log) = &mut self.log {
            use std::io::Write;
            writeln!(
                log,
                "picture n={number} key={} refers={} bytes={} shards={shards} encoded={:.3} sending={:.3} bits={bits}",
                u8::from(took.key),
                refers_to.map_or_else(|| "-".to_owned(), |to| to.to_string()),
                took.stream.len(),
                (clock_us() - told_us) as f64 / 1000.0 - sending.as_secs_f64() * 1000.0,
                sending.as_secs_f64() * 1000.0,
            )
            .and_then(|()| log.flush())?;
        }
        Ok(())
    }

    fn end_if_over(&mut self) {
        let over = self.active.as_ref().and_then(|active| {
            let quiet_us = clock_us().saturating_sub(self.arrivals.heard_us());
            active.ended.clone().or_else(|| {
                (quiet_us > SILENCE.as_micros() as u64).then(|| "nothing heard".to_owned())
            })
        });
        if let Some(why) = over {
            tracing::info!("the stream is over: {why}");
            self.active = None;
            self.arrivals.stream_to(None);
        }
    }

    fn wait(&mut self) -> Result<(), ServeError> {
        if let Some(active) = &mut self.active {
            active
                .source
                .wait(self.arrivals.wake().as_fd(), Some(LOOK_EVERY))?;
            return Ok(());
        }
        let mut fds = [rustix::event::PollFd::new(
            self.arrivals.wake(),
            rustix::event::PollFlags::IN,
        )];
        let timeout = rustix::time::Timespec {
            tv_sec: 0,
            tv_nsec: i64::from(LOOK_EVERY.subsec_nanos()),
        };
        match rustix::event::poll(&mut fds, Some(&timeout)) {
            Ok(_) | Err(rustix::io::Errno::INTR) => Ok(()),
            Err(error) => Err(io::Error::from(error).into()),
        }
    }

    fn take_arrivals(&mut self) -> Result<(), ServeError> {
        for arrival in self.arrivals.take() {
            match arrival {
                Arrival::Raw(datagram, from) => self.heard(&datagram, from)?,
                Arrival::Plain(plain) => self.plain(&plain),
                Arrival::Failed(error) => return Err(error.into()),
            }
        }
        Ok(())
    }
}

impl Active {
    fn take_events(&mut self, rate: u32, bits: Option<u64>) -> Result<(), ServeError> {
        for event in self.source.take_events() {
            match event {
                frames::Event::Images => self.start_encoding(rate, bits)?,
                frames::Event::Reset => {
                    self.encoder = None;
                    self.recovery = Recovery::default();
                    self.kept_frame = None;
                }
                frames::Event::Stopped => self.ended = Some("the display went away".to_owned()),
                frames::Event::PointerHeld(held) => {
                    if self.held != held {
                        self.held = held;
                        self.control.send(&Message::PointerHeld(held));
                    }
                }
            }
        }
        Ok(())
    }

    fn tell_pointer(&mut self) {
        if !self.accepted {
            return;
        }
        for seen in self.looks_seen.try_iter() {
            match seen {
                Seen::Looks(look) => {
                    let id = look.id();
                    if self.looks_told.insert(id) {
                        for message in look.messages() {
                            self.control.send(&message);
                        }
                    }
                    self.look = Some(id);
                }
                Seen::Shown => {
                    if let Some(look) = self.look {
                        self.control.send(&Message::ShowShape(look));
                    }
                }
                Seen::Hidden => self.control.send(&Message::HideShape),
            }
        }
    }

    fn start_encoding(&mut self, rate: u32, bits: Option<u64>) -> Result<(), ServeError> {
        let device = self.source.device()?;
        let asked = Asked {
            pictures: rate,
            turn: self.turn,
            rate: Rate::Bits(LEAST_START),
            kept: 3,
        };
        let mut encoder = Encoder::new(device, self.source.images(), asked)?;
        if encoder.codec() != nal::Codec::H265 {
            let why = "this GPU encodes only what the other machine does not decode".to_owned();
            self.control.send(&Message::Bye(why.clone()));
            self.ended = Some(why);
            return Ok(());
        }
        let picture = encoder.picture();
        let start = bits.unwrap_or_else(|| start_rate(picture, rate));
        self.rate = RateControl::new(start, start * MOST_OVER_START, Instant::now());
        encoder.set_rate(start);
        tracing::info!("sending {picture:?} from {start} bits a second");
        self.encoder = Some(encoder);
        if !self.accepted {
            self.accepted = true;
            self.control.send(&Message::Accepted {
                codec: wire::CODEC_H265,
                width: picture.0,
                height: picture.1,
                rate,
            });
        }
        Ok(())
    }

    fn report(&mut self, report: &Report) {
        let now = Instant::now();
        self.good = report.good.max(self.good);
        if self.recovery.report(report) {
            self.rate.lost_a_picture(now);
        }
        if self.rate.report(report, now)
            && let Some(encoder) = &mut self.encoder
        {
            encoder.set_rate(self.rate.bits());
        }
    }
}

fn opened_log(path: Option<&PathBuf>) -> Result<Option<io::BufWriter<std::fs::File>>, ServeError> {
    use std::os::unix::fs::OpenOptionsExt;
    path.map(|path| {
        std::fs::File::options()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)
            .map(io::BufWriter::new)
            .map_err(ServeError::Socket)
    })
    .transpose()
}

/// Serves until killed.
///
/// # Errors
/// When the port cannot be had, or the GPU fails.
pub fn run(cli: &ServeArgs) -> Result<(), ServeError> {
    let socket = UdpSocket::bind(("0.0.0.0", cli.port))?;
    socket.set_nonblocking(true)?;
    net::tune(&socket);
    tracing::info!("waiting on port {}", cli.port);
    let arrivals = Arrivals::start(&socket)?;
    let mut server = Server {
        cli,
        socket: Arc::new(socket),
        arrivals,
        identity: Identity::load()?,
        pending: HashMap::new(),
        active: None,
        log: opened_log(cli.log.as_ref())?,
        random: clock_us() | 1,
        last_knock: None,
    };
    loop {
        server.wait()?;
        server.take_arrivals()?;
        server.check_passwords()?;
        server.say_what_is_due()?;
        server.stream_step()?;
        server.end_if_over();
        server.knock()?;
    }
}
