//! The PC's end: waits for a paired device with the right password, then sends
//! it a display as it is drawn.

use std::{
    collections::{HashMap, HashSet},
    io,
    net::{SocketAddr, UdpSocket},
    os::fd::{AsFd, OwnedFd},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread,
    time::{Duration, Instant},
};

use meridian_paired::List;
use meridian_video::{nal, place::Range, video::Rate};
use meridian_watchdog::Heart;
use snow::HandshakeState;
use wayland_client::protocol::wl_output::Transform;
use zeroize::Zeroize;

use crate::{
    ServeArgs,
    arrivals::{Arrival, Arrivals, Live},
    at_pc, degrees,
    display_brightness::DisplayBrightness,
    encode::{Asked, EncodeError, Encoder, RunError, Took},
    frames::{self, Frame, FrameSource, FramesError},
    net::{
        self, Carries,
        control::Control,
        identity::{Identity, IdentityError},
        rate::RateControl,
        recovery::{Plan, Recovery},
        secure::{self, Channel, SESSION},
        shards::{self, ShardError},
        steer::Steer,
        wire::{self, Level, Message, Quality, Repair, Report, WantedDisplay},
    },
    password,
    picture_sending::{Picture, PictureSending},
    pointer_look::{self, Seen, Watch},
    refinement::Refinement,
    sound::{Listener, Sink},
    turn_from_degrees,
};

/// Bits a pixel that look right at the start, before the link has been seen.
const START_BITS_A_PIXEL: f64 = 0.1;
const MAX_OVER_START: u64 = 2;
/// What an encoder is made with, before what suits its size is worked out.
const MIN_START: u64 = 2_000_000;
/// How fast a picture goes out. Fast enough to hardly add to the wait, and
/// well below what bursts on Wi-Fi lose.
const MIN_PACE: u64 = 200_000_000;
const MAX_PACE: u64 = 800_000_000;
const PACE_OVER_RATE: u64 = 4;

const PASSWORD_TRIES: u8 = 3;
/// Silence after which the other end is taken to be gone.
const SILENCE: Duration = Duration::from_secs(5);
const LOOK_EVERY: Duration = Duration::from_millis(25);
const KNOCK_EVERY: Duration = Duration::from_millis(250);
/// With nothing newer to send, how long the newest picture goes unconfirmed
/// before it is taken to be lost whole, which nothing else would show.
const UNCONFIRMED_FOR: Duration = Duration::from_millis(150);
/// Connections being talked to at once, before the oldest is let go of.
const MAX_PENDING: usize = 4;
/// Answering a greeting costs key agreement on the thread sending pictures, and
/// anyone can greet: more than this in a second wait for the next.
const MAX_GREETINGS_A_SECOND: u32 = 32;
const PICTURES_TRIED: u8 = 5;
/// Pixels a picture with nothing in it takes a byte for: about a coding block.
const EMPTY_PICTURE_PIXELS: u32 = 64 * 64;
/// How often the display refreshes while the client does not show the stream
/// and wants no preview of it: as seldom as windows out of sight draw.
const RESTING_PERIOD_NS: u32 = 1_000_000_000;
/// How long an ending stream waits for its last control message (`Bye`) to be
/// heard before dropping.
const GOODBYE_PATIENCE: Duration = Duration::from_millis(250);
// Pacing interval between retries while a non-blocking UDP send buffer drains.
const SEND_RETRY_WAIT: Duration = Duration::from_micros(100);
// Caps video shard retries (0.5 ms total) before dropping under congestion.
const PICTURE_SEND_RETRIES: usize = 5;
// Caps urgent control and handshake retries (10 ms total) before dropping.
const URGENT_SEND_RETRIES: usize = 100;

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
    Greeting(Box<HandshakeState>, Vec<u8>, Instant),
    Talking(Box<Talking>),
    Refusing(Box<Refusing>),
}

impl Pending {
    fn evictable(&self) -> bool {
        match self {
            Self::Greeting(..) | Self::Refusing(..) => true,
            Self::Talking(talking) => talking.tries_left == 0,
        }
    }
}

struct Refusing {
    channel: Channel,
    control: Control,
    heard: Instant,
}

impl Refusing {
    fn new(channel: Channel, why: String, heard: Instant) -> Self {
        let mut control = Control::default();
        control.send(&Message::Bye(why));
        Self {
            channel,
            control,
            heard,
        }
    }
}

fn evictable_pending(pending: &HashMap<SocketAddr, Pending>) -> Option<SocketAddr> {
    pending
        .iter()
        .find(|(_, entry)| entry.evictable())
        .map(|(address, _)| *address)
}

struct Talking {
    channel: Channel,
    control: Control,
    tries_left: u8,
    checking: Option<Receiver<bool>>,
    key: Vec<u8>,
    asking: Option<Receiver<bool>>,
    device: String,
    codecs: u32,
    turn: Option<Transform>,
    wanted: Option<WantedDisplay>,
    quality: Quality,
    heard: Instant,
}

struct Active {
    address: SocketAddr,
    shard_bytes: usize,
    channel: Arc<Channel>,
    control: Control,
    source: FrameSource,
    encoder: Option<Encoder>,
    codecs: u32,
    turn: Transform,
    pictures_a_second: u32,
    millihertz: u32,
    sharper: bool,
    hidden: Option<u32>,
    sound_away: Arc<AtomicBool>,
    to_try: u8,
    last_trial: Option<Instant>,
    trial_key_sent: bool,
    recovery: Recovery,
    rate: RateControl,
    told_bits: u64,
    refinement: Refinement,
    kept_frame: Option<(u32, usize, Duration, Option<OwnedFd>)>,
    /// A frame arrived while the stream was paused (`hidden == Some(0)`), so
    /// `kept_frame` is ahead of what the client last saw.
    dirty_while_hidden: bool,
    accepted: bool,
    ended: Option<(String, Instant)>,
    last_sent: Option<(u32, Instant)>,
    good: Option<u32>,
    looks_seen: Receiver<Seen>,
    _looks: Option<Watch>,
    sink: Option<Sink>,
    levels: Receiver<Level>,
    brightness: Option<DisplayBrightness>,
    brightness_set: Sender<f32>,
    brightnesses: Receiver<f32>,
    _awake: Option<OwnedFd>,
    looks_told: HashSet<u64>,
    look: Option<u64>,
    held: bool,
}

struct Encoded {
    took: Took,
    plan: Plan,
    told_us: u64,
    encode_us: u32,
    refines: bool,
}

struct PickedEncode {
    picture: Result<(Took, u64), EncodeError>,
    refines: bool,
}

struct GreetingsLately {
    since: Instant,
    answered: u32,
}

impl GreetingsLately {
    fn one_more(&mut self, now: Instant) -> bool {
        if now.duration_since(self.since) >= Duration::from_secs(1) {
            self.since = now;
            self.answered = 0;
        }
        self.answered += 1;
        self.answered <= MAX_GREETINGS_A_SECOND
    }
}

struct Server<'a> {
    cli: &'a ServeArgs,
    socket: Arc<UdpSocket>,
    identity: Identity,
    pending: HashMap<SocketAddr, Pending>,
    guesses: password::Guesses,
    greetings: GreetingsLately,
    active: Option<Active>,
    pictures: PictureSending,
    arrivals: Arrivals,
    last_knock: Option<Instant>,
    reports: Option<io::BufWriter<std::fs::File>>,
}

pub(crate) fn send_sealed(
    socket: &UdpSocket,
    to: SocketAddr,
    channel: &Channel,
    plain: &[u8],
    out: &mut Vec<u8>,
    carries: Carries,
) -> Result<(), ServeError> {
    out.clear();
    out.push(wire::SEALED);
    channel.seal(plain, out)?;
    send_datagram(socket, to, out, carries)
}

fn send_datagram(
    socket: &UdpSocket,
    to: SocketAddr,
    datagram: &[u8],
    carries: Carries,
) -> Result<(), ServeError> {
    send_with_retries(to, carries, SEND_RETRY_WAIT, || {
        net::send_to(socket, to, datagram, carries)
    })
}

fn send_with_retries(
    to: SocketAddr,
    carries: Carries,
    retry_wait: Duration,
    mut try_send: impl FnMut() -> io::Result<usize>,
) -> Result<(), ServeError> {
    let max_retries = match carries {
        Carries::Pictures => PICTURE_SEND_RETRIES,
        Carries::Urgent => URGENT_SEND_RETRIES,
    };
    let mut retries = 0usize;
    loop {
        match try_send() {
            Ok(_) => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                if retries >= max_retries {
                    tracing::debug!("dropping saturated {carries:?} datagram to {to}: {error}");
                    return Ok(());
                }
                retries += 1;
                if !retry_wait.is_zero() {
                    thread::sleep(retry_wait);
                }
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

fn encodable(wanted: WantedDisplay, largest: Option<(u32, u32)>) -> WantedDisplay {
    let Some((most_wide, most_high)) = largest else {
        return wanted;
    };
    let fits = |(width, height)| width <= most_wide && height <= most_high;
    let (width, height) = (wanted.width, wanted.height);
    if fits((width, height)) || fits((height, width)) || width == 0 || height == 0 {
        return wanted;
    }
    let (over, under) =
        if u64::from(width) * u64::from(most_high) > u64::from(height) * u64::from(most_wide) {
            (most_wide, width)
        } else {
            (most_high, height)
        };
    let shrunk = |side: u32| {
        u32::try_from(u64::from(side) * u64::from(over) / u64::from(under)).unwrap_or(side)
    };
    let fitted = WantedDisplay {
        width: shrunk(width) & !1,
        height: shrunk(height) & !1,
        scale: u16::try_from(shrunk(u32::from(wanted.scale))).unwrap_or(wanted.scale),
        ..wanted
    };
    tracing::info!(
        "the GPU encodes nothing as large as {width}x{height}: the display is {}x{}",
        fitted.width,
        fitted.height
    );
    fitted
}

fn pictures_of(wanted: &WantedDisplay) -> u32 {
    wanted.millihertz.div_ceil(1000).clamp(1, 240)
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
        if let Some(Pending::Greeting(_, second, _)) = self.pending.get(&from) {
            return send_datagram(&self.socket, from, second, Carries::Urgent);
        }
        let now = Instant::now();
        if !self.greetings.one_more(now) {
            return Ok(());
        }
        // Anyone can greet, and nobody can push out a paired device still authenticating.
        if self.pending.len() >= MAX_PENDING {
            match evictable_pending(&self.pending) {
                Some(evicted) => {
                    self.pending.remove(&evicted);
                }
                None => return Ok(()),
            }
        }
        let mut noise = secure::handshake(SESSION, &self.identity.private, None, false)?;
        let mut read = vec![0; secure::NOISE_MESSAGE];
        // No larger answer than what asked for it, so that nobody gets it sent
        // to someone else for less than it costs them.
        if message.len() < secure::MIN_GREETING || noise.read_message(message, &mut read).is_err() {
            return Ok(());
        }
        let mut second = vec![wire::HANDSHAKE, 1];
        second.resize(2 + secure::NOISE_MESSAGE, 0);
        let written = noise.write_message(&[], &mut second[2..])?;
        second.truncate(2 + written);
        send_datagram(&self.socket, from, &second, Carries::Urgent)?;
        self.pending
            .insert(from, Pending::Greeting(Box::new(noise), second, now));
        Ok(())
    }

    fn third_message(&mut self, message: &[u8], from: SocketAddr) -> Result<(), ServeError> {
        if !matches!(self.pending.get(&from), Some(Pending::Greeting(..))) {
            return Ok(());
        }
        let Some(Pending::Greeting(mut noise, _, _)) = self.pending.remove(&from) else {
            return Ok(());
        };
        let mut read = vec![0; secure::NOISE_MESSAGE];
        if noise.read_message(message, &mut read).is_err() {
            return Ok(());
        }
        let Some(key) = noise.get_remote_static().map(<[u8]>::to_vec) else {
            tracing::warn!("handshake from {from} lacked remote static key");
            return Ok(());
        };
        let channel = Channel::new(*noise)?;
        let now = Instant::now();
        let Some(device) = self.identity.name_of(List::Devices, &key) else {
            tracing::info!("a device that was not paired came from {from}");
            let refusing = Refusing::new(
                channel,
                "this device is not paired with the PC".to_owned(),
                now,
            );
            self.pending
                .insert(from, Pending::Refusing(Box::new(refusing)));
            return Ok(());
        };
        if !self.guesses.may_try(&key, now) {
            tracing::info!("{device} has to wait to try again");
            let refusing = Refusing::new(channel, "too many wrong passwords".to_owned(), now);
            self.pending
                .insert(from, Pending::Refusing(Box::new(refusing)));
            return Ok(());
        }
        tracing::info!("a paired device came from {from}");
        let talking = Talking {
            channel,
            control: Control::default(),
            tries_left: PASSWORD_TRIES,
            checking: None,
            key,
            asking: None,
            device,
            codecs: wire::CODEC_H265,
            turn: None,
            wanted: None,
            quality: Quality::Automatic,
            heard: now,
        };
        self.pending
            .insert(from, Pending::Talking(Box::new(talking)));
        Ok(())
    }

    fn sealed(&mut self, sealed: &[u8], from: SocketAddr) {
        let mut plain = [0; net::DATAGRAM];
        match self.pending.get_mut(&from) {
            Some(Pending::Talking(talking)) => {
                if let Some(read) = talking.channel.open(sealed, &mut plain) {
                    talking.heard = Instant::now();
                    if let Some(message) = talking.control.heard(&plain[..read]) {
                        Self::to_talking(talking, message, self.cli.pam_service.as_deref());
                    }
                    plain.zeroize();
                }
            }
            Some(Pending::Refusing(refusing)) => {
                if let Some(read) = refusing.channel.open(sealed, &mut plain) {
                    refusing.heard = Instant::now();
                    let _ = refusing.control.heard(&plain[..read]);
                    plain.zeroize();
                }
            }
            _ => {}
        }
    }

    fn plain(&mut self, plain: &[u8]) {
        let Some(active) = &mut self.active else {
            return;
        };
        match plain.first() {
            Some(&wire::REPORT) => {
                if let Some(report) = Report::read(plain) {
                    if let Some(log) = &mut self.reports
                        && let Err(error) = write_report(log, &report)
                    {
                        tracing::warn!("the log of reports stops: {error}");
                        self.reports = None;
                    }
                    active.report(&report);
                }
            }
            Some(&wire::REPAIR) => {
                if let Some(repair) = Repair::read(plain) {
                    self.pictures.repair(repair);
                }
            }
            Some(&wire::CONTROL) => match active.control.heard(plain) {
                Some(Message::Bye(why)) => active.ended = Some((why, Instant::now())),
                Some(Message::Fit(wanted)) => {
                    active.pictures_a_second =
                        self.cli.rate.unwrap_or_else(|| pictures_of(&wanted));
                    active.millihertz = wanted.millihertz;
                    let device = active.source.device().ok();
                    let wanted = encodable(
                        wanted,
                        device.and_then(|dev| Encoder::largest(dev, active.codecs)),
                    );
                    active.source.fit(&wanted);
                }
                Some(Message::TryPictures) => {
                    active.to_try = PICTURES_TRIED;
                    active.last_trial = None;
                    active.trial_key_sent = false;
                }
                Some(Message::Quality(quality)) => {
                    let sharper = quality != Quality::Faster;
                    if active.sharper != sharper {
                        active.sharper = sharper;
                        active.encode_again(self.cli.bits);
                    }
                }
                Some(Message::Hidden(millihertz)) => active.hide(millihertz),
                Some(Message::Shown) => active.show(),
                Some(Message::PadAdded(pad)) => self.arrivals.add_pad(&pad),
                Some(Message::PadGone(pad)) => self.arrivals.remove_pad(pad),
                Some(Message::Volume(level)) => {
                    if let Some(sink) = &active.sink {
                        sink.set_level(level);
                    }
                }
                Some(Message::Brightness(level)) => match &active.brightness {
                    Some(brightness) => brightness.tell(level),
                    None => {
                        active.brightness = self
                            .arrivals
                            .wake()
                            .try_clone()
                            .and_then(|wake| {
                                DisplayBrightness::start(
                                    active.source.display().to_owned(),
                                    level,
                                    active.brightness_set.clone(),
                                    wake,
                                )
                            })
                            .inspect_err(|error| {
                                tracing::warn!(
                                    "the PC cannot set the client's brightness: {error}"
                                );
                            })
                            .ok();
                    }
                },
                _ => {}
            },
            Some(&wire::STEER) if active.hidden.is_none() => {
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
                wanted,
                quality,
            } => {
                if talking.tries_left == 0 {
                    return;
                }
                if version != wire::VERSION || codecs & (wire::CODEC_H265 | wire::CODEC_H264) == 0 {
                    talking.tries_left = 0;
                    talking.control.send(&Message::Bye(
                        "the two machines do not speak the same version".to_owned(),
                    ));
                    return;
                }
                talking.codecs = codecs;
                talking.turn = turn_from_degrees(turn);
                talking.wanted = Some(wanted);
                talking.quality = quality;
                talking.control.send(&Message::AskPassword);
            }
            Message::Password(given) => {
                if talking.checking.is_none()
                    && talking.asking.is_none()
                    && talking.tries_left > 0
                    && talking.turn.is_some()
                {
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
            if let Some(allowed) = talking.asking.as_ref().and_then(|got| got.try_recv().ok()) {
                talking.asking = None;
                if allowed {
                    right = Some(*address);
                    break;
                }
                tracing::info!("{} at {address} was not allowed in", talking.device);
                talking.tries_left = 0;
                talking
                    .control
                    .send(&Message::Bye("nobody at the PC allowed this".to_owned()));
                continue;
            }
            let Some(answer) = talking
                .checking
                .as_ref()
                .and_then(|got| got.try_recv().ok())
            else {
                continue;
            };
            talking.checking = None;
            let now = Instant::now();
            // Tried on another connection meanwhile, it may be too late for this one.
            let answer = answer && self.guesses.may_try(&talking.key, now);
            if answer {
                self.guesses.right(&talking.key);
            }
            if answer && at_pc::confirm_connections() {
                tracing::info!("asking at the PC about {} at {address}", talking.device);
                talking.asking = Some(at_pc::ask_to_allow(talking.device.clone()));
                talking.control.send(&Message::AskingAtPc);
                continue;
            }
            if answer {
                right = Some(*address);
                break;
            }
            talking.tries_left = self
                .guesses
                .wrong(&talking.key, now)
                .min(u32::from(talking.tries_left).saturating_sub(1))
                .try_into()
                .unwrap_or(0);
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
                let (mut out, socket, urgent) = (Vec::new(), &self.socket, Carries::Urgent);
                send_sealed(socket, old.address, &old.channel, &word, &mut out, urgent)?;
            }
        }
        self.pictures.clear_kept();
        let wanted = talking.wanted.unwrap_or(WantedDisplay {
            width: 1920,
            height: 1080,
            millihertz: 60_000,
            scale: 120,
        });
        let turn = talking.turn.unwrap_or(Transform::Normal);
        let codecs = talking.codecs;
        let source = match self.source_for(address, &wanted, turn, codecs) {
            Ok(source) => source,
            Err(why) => {
                self.refuse(address, talking, why.to_string());
                return Ok(());
            }
        };
        let channel = Arc::new(talking.channel);
        let display = source.display().to_owned();
        let now = Instant::now();
        self.arrivals.stream_to(Some(Live {
            address,
            channel: Arc::clone(&channel),
            output: display.clone(),
        }));
        let (seen, looks_seen) = mpsc::channel();
        let looks = pointer_look::watch(&display, seen, self.arrivals.wake().try_clone()?)
            .inspect_err(|error| tracing::warn!("the pointer's look is not told: {error}"))
            .ok();
        let (levels_told, levels) = mpsc::channel();
        let sound_away = Arc::new(AtomicBool::new(false));
        let sink = Sink::start(
            Listener {
                socket: Arc::clone(&self.socket),
                address,
                channel: Arc::clone(&channel),
                away: Arc::clone(&sound_away),
            },
            levels_told,
            self.arrivals.wake().try_clone()?,
        )
        .inspect_err(|error| tracing::warn!("the PC's sound stays on the PC: {error}"))
        .ok();
        let (brightness_set, brightnesses) = mpsc::channel();
        let awake = at_pc::keep_awake()
            .inspect_err(|error| tracing::warn!("the PC may sleep under the stream: {error}"))
            .ok();
        let datagram = net::datagram_to(address);
        if datagram < net::DATAGRAM {
            tracing::info!("datagrams to {address} carry {datagram} bytes, as the way there does");
        }
        self.active = Some(Active {
            address,
            shard_bytes: shards::shard_bytes(datagram),
            channel,
            control: talking.control,
            source,
            encoder: None,
            codecs,
            turn,
            pictures_a_second: self.cli.rate.unwrap_or_else(|| pictures_of(&wanted)),
            millihertz: wanted.millihertz,
            sharper: talking.quality != Quality::Faster,
            hidden: None,
            sound_away,
            to_try: 0,
            last_trial: None,
            trial_key_sent: false,
            recovery: Recovery::default(),
            rate: RateControl::new(1, 1, Duration::from_secs(1), shards::SHARD_BYTES, now),
            told_bits: 0,
            refinement: Refinement::default(),
            kept_frame: None,
            dirty_while_hidden: false,
            accepted: false,
            ended: None,
            last_sent: None,
            good: None,
            looks_seen,
            _looks: looks,
            sink,
            levels,
            brightness: None,
            brightness_set,
            brightnesses,
            _awake: awake,
            looks_told: HashSet::new(),
            look: None,
            held: false,
        });
        Ok(())
    }

    fn source_for(
        &self,
        address: SocketAddr,
        wanted: &WantedDisplay,
        turn: Transform,
        codecs: u32,
    ) -> Result<FrameSource, SourceError> {
        let source = if let Some(named) = &self.cli.output {
            FrameSource::open(named)
        } else {
            let device = FrameSource::gpu_of_session().ok();
            let wanted = encodable(
                *wanted,
                device.and_then(|dev| Encoder::largest(dev, codecs)),
            );
            // Found out now: the monitors have gone dark once the session moves.
            if let Err(error) = can_encode(&wanted, turn, codecs) {
                tracing::warn!("cannot encode for {address}: {error}");
                return Err(SourceError::Encode(error));
            }
            FrameSource::take_session(&wanted)
        };
        source.map_err(|error| {
            tracing::warn!("no display for {address}: {error}");
            SourceError::Display(error)
        })
    }

    fn refuse(&mut self, address: SocketAddr, talking: Talking, why: String) {
        let mut control = talking.control;
        control.send(&Message::Bye(why));
        let refusing = Refusing {
            channel: talking.channel,
            control,
            heard: talking.heard,
        };
        self.pending
            .insert(address, Pending::Refusing(Box::new(refusing)));
    }

    fn say_what_is_due(&mut self) -> Result<(), ServeError> {
        let now = Instant::now();
        let mut out = Vec::new();
        prune_and_send_pending(&mut self.pending, &self.socket, now, &mut out)?;
        if let Some(active) = &mut self.active
            && let Some(word) = active.control.due(now)
        {
            send_sealed(
                &self.socket,
                active.address,
                &active.channel,
                &word,
                &mut out,
                Carries::Urgent,
            )?;
        }
        Ok(())
    }

    /// Knocks on the client's address, for a PC it could not otherwise reach.
    fn knock(&mut self) -> Result<(), ServeError> {
        let Some(to) = self.cli.knock.map(|to| net::peer_addr(&self.socket, to)) else {
            return Ok(());
        };
        let due = self
            .last_knock
            .is_none_or(|last| last.elapsed() >= KNOCK_EVERY);
        if due && self.active.is_none() && !self.pending.contains_key(&to) {
            send_datagram(&self.socket, to, &[wire::KNOCK], Carries::Urgent)?;
            self.last_knock = Some(Instant::now());
        }
        Ok(())
    }

    fn stream_step(&mut self) {
        let bits = self.cli.bits;
        let Some(active) = &mut self.active else {
            return;
        };
        if active.ended.is_some() {
            return;
        }
        let after_input = self.arrivals.inputs();
        // A GPU that cannot do this ends this stream, and the next may be fine.
        if let Err(error) = active.take_events(bits) {
            tracing::warn!("cannot encode for {}: {error}", active.address);
            active
                .control
                .send(&Message::Bye(format!("the PC cannot encode this: {error}")));
            active.ended = Some((error.to_string(), Instant::now()));
            return;
        }
        if active.ended.is_some() {
            return;
        }
        active.tell_pointer();
        active.tell_levels();
        let mut frames = active.source.take_frames();
        let newest = frames.pop();
        for older in frames {
            active.source.release(older.serial);
        }
        let Some(Encoded {
            took,
            plan,
            told_us,
            encode_us,
            refines,
        }) = active.encode_due(newest)
        else {
            return;
        };
        if active.to_try > 0 {
            active.to_try -= 1;
            active.last_trial = Some(Instant::now());
            active.control.send(&Message::EncodeTook(encode_us));
        }
        let (number, refers_to) = active.recovery.encoded(&plan, took.order);
        active.last_sent = Some((number, Instant::now()));
        let bits = active.rate.bits();
        let picture = Picture {
            address: active.address,
            channel: Arc::clone(&active.channel),
            number,
            refers_to,
            refines,
            quantizer: took.quantizer,
            key: took.key,
            stream: took.stream,
            told_us,
            after_input,
            overhead: active.rate.overhead(),
            shard_bytes: active.shard_bytes,
            pace: self
                .cli
                .pace
                .unwrap_or_else(|| (bits * PACE_OVER_RATE).clamp(MIN_PACE, MAX_PACE)),
            bits,
            told: active.told_bits,
        };
        self.pictures.send(picture);
    }

    fn end_if_over(&mut self) {
        let now = Instant::now();
        let over = self.active.as_ref().and_then(|active| {
            if let Some((why, since)) = &active.ended {
                let done =
                    active.control.is_settled() || now.duration_since(*since) >= GOODBYE_PATIENCE;
                return done.then(|| why.clone());
            }
            let quiet_us = clock_us().saturating_sub(self.arrivals.heard_us());
            (quiet_us > SILENCE.as_micros() as u64).then(|| "nothing heard".to_owned())
        });
        if let Some(why) = over {
            tracing::info!("the stream is over: {why}");
            self.active = None;
            self.arrivals.stream_to(None);
            self.pictures.clear_kept();
        }
    }

    fn wait(&mut self, watchdog: Option<Duration>) -> Result<(), ServeError> {
        if let Some(active) = &mut self.active {
            let now = Instant::now();
            let mut within = active.refinement.next().map_or(LOOK_EVERY, |next| {
                next.saturating_duration_since(now).min(LOOK_EVERY)
            });
            if active.to_try > 0 {
                let period = Duration::from_secs(1) / active.pictures_a_second.max(1);
                within = within.min(period);
            }
            if let Some(due) = active.control.due_at(now) {
                within = within.min(due.saturating_duration_since(now));
            }
            active
                .source
                .wait(self.arrivals.wake().as_fd(), Some(within))?;
            return Ok(());
        }
        let knock_in = self.cli.knock.map(|_| {
            self.last_knock.map_or(Duration::ZERO, |last| {
                KNOCK_EVERY.saturating_sub(last.elapsed())
            })
        });
        let timeout = idle_wait_timeout(!self.pending.is_empty(), knock_in, watchdog).map(|wait| {
            rustix::time::Timespec {
                tv_sec: i64::try_from(wait.as_secs()).unwrap_or(i64::MAX),
                tv_nsec: i64::from(wait.subsec_nanos()),
            }
        });
        let mut fds = [rustix::event::PollFd::new(
            self.arrivals.wake(),
            rustix::event::PollFlags::IN,
        )];
        match rustix::event::poll(&mut fds, timeout.as_ref()) {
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
    fn take_events(&mut self, bits: Option<u64>) -> Result<(), ServeError> {
        for event in self.source.take_events() {
            match event {
                frames::Event::Images => self.start_encoding(bits)?,
                frames::Event::Reset => {
                    self.encoder = None;
                    self.recovery.start_over();
                    self.kept_frame = None;
                    self.dirty_while_hidden = false;
                }
                frames::Event::Stopped => {
                    let why = "stopped on the PC".to_owned();
                    self.control.send(&Message::Bye(why.clone()));
                    self.ended = Some((why, Instant::now()));
                }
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

    fn stash_hidden(&mut self, newest: Option<Frame>) {
        if let Some(mut frame) = newest {
            let fence = frame.fence.take();
            if let Some((serial, ..)) =
                self.kept_frame
                    .replace((frame.serial, frame.image, frame.shown, fence))
            {
                self.source.release(serial);
            }
            self.dirty_while_hidden = true;
        }
    }

    fn report_unconfirmed_loss(&mut self) {
        if let Some((number, sent)) = self.last_sent
            && self.good.is_none_or(|good| good < number)
            && sent.elapsed() >= UNCONFIRMED_FOR
        {
            self.recovery.report(&Report {
                lost: Some(number),
                ..Report::default()
            });
        }
    }

    fn encode_kept(
        &mut self,
        plan: &Plan,
        changed_at: Option<(Instant, Duration)>,
        refines: bool,
    ) -> Option<Result<(Took, u64), EncodeError>> {
        let encoder = self.encoder.as_mut()?;
        let (_, image, shown, fence) = self.kept_frame.as_mut()?;
        let fence = fence.take();
        if let Some((at, period)) = changed_at {
            self.refinement.changed(at, period, self.pictures_a_second);
        }
        let told_us = clock_us();
        let took = encoder.encode(*image, fence, *shown, Some(plan), || {});
        if refines {
            self.refinement.refined(Instant::now());
        }
        Some(took.map(|took| (took, told_us)))
    }

    fn pick_encode(
        &mut self,
        newest: Option<Frame>,
        plan: &mut Plan,
        now: Instant,
        period: Duration,
    ) -> Option<PickedEncode> {
        if let Some(mut frame) = newest {
            let encoder = self.encoder.as_mut()?;
            self.dirty_while_hidden = false;
            let told_us = clock_us() - frame.told.elapsed().as_micros() as u64;
            let fence = frame.fence.take();
            let held = self
                .kept_frame
                .replace((frame.serial, frame.image, frame.shown, None));
            let source = &self.source;
            let took = encoder.encode(frame.image, fence, frame.shown, Some(plan), || {
                if let Some((serial, ..)) = held {
                    source.release(serial);
                }
            });
            self.refinement
                .changed(frame.told, period, self.pictures_a_second);
            return Some(PickedEncode {
                picture: took.map(|took| (took, told_us)),
                refines: false,
            });
        }
        if self.dirty_while_hidden && self.kept_frame.is_some() {
            self.dirty_while_hidden = false;
            return self
                .encode_kept(plan, Some((now, period)), false)
                .map(|picture| PickedEncode {
                    picture,
                    refines: false,
                });
        }
        if self.recovery.needs_a_picture() && self.kept_frame.is_some() {
            // Gone around from an older picture, it may come out coarser.
            return self
                .encode_kept(plan, Some((now, period)), false)
                .map(|picture| PickedEncode {
                    picture,
                    refines: false,
                });
        }
        if self.to_try > 0
            && self
                .last_trial
                .is_none_or(|at| now.duration_since(at) >= period)
            && self.kept_frame.is_some()
        {
            if !self.trial_key_sent {
                *plan = Recovery::plan_on_its_own();
                self.trial_key_sent = true;
            }
            return self
                .encode_kept(plan, Some((now, period)), false)
                .map(|picture| PickedEncode {
                    picture,
                    refines: false,
                });
        }
        if self.hidden.is_none() && self.refinement.is_due(now) && self.kept_frame.is_some() {
            return self
                .encode_kept(plan, None, true)
                .map(|picture| PickedEncode {
                    picture,
                    refines: true,
                });
        }
        None
    }

    fn fail_encoding(&mut self, error: &EncodeError) {
        // A GPU failing ends this stream, said why, and the next starts on a
        // fresh encoder.
        tracing::warn!("cannot encode for {}: {error}", self.address);
        let why = format!("the PC cannot encode: {error}");
        self.control.send(&Message::Bye(why.clone()));
        self.ended = Some((why, Instant::now()));
        self.encoder = None;
    }

    fn encode_due(&mut self, newest: Option<Frame>) -> Option<Encoded> {
        if self.hidden == Some(0) {
            self.stash_hidden(newest);
            return None;
        }
        if self.encoder.is_none() {
            if let Some(frame) = newest {
                self.source.release(frame.serial);
            }
            return None;
        }
        if newest.is_none() {
            self.report_unconfirmed_loss();
        }
        let mut plan = self.recovery.plan();
        let now = Instant::now();
        let period = Duration::from_secs(1) / self.pictures_a_second.max(1);
        let started = Instant::now();
        let PickedEncode { picture, refines } = self.pick_encode(newest, &mut plan, now, period)?;
        let (took, told_us) = match picture {
            Ok(picture) => picture,
            Err(error) => {
                self.fail_encoding(&error);
                return None;
            }
        };
        let encoder = self.encoder.as_ref()?;
        let (width, height) = encoder.picture();
        // From when the frame was drawn, as a refinement waits for nothing.
        let from = took.fenced.map_or(started, |fenced| fenced.max(started));
        let encode_took = took.encoded.saturating_duration_since(from);
        self.refinement.coded(
            took.quantizer,
            encoder.finest_quantizer(),
            took.stream.len(),
            (width * height / EMPTY_PICTURE_PIXELS) as usize + 64,
            encode_took,
        );
        Some(Encoded {
            took,
            plan,
            told_us,
            encode_us: u32::try_from(encode_took.as_micros()).unwrap_or(u32::MAX),
            refines,
        })
    }

    fn tell_levels(&mut self) {
        for level in self.levels.try_iter() {
            self.control.send(&Message::Volume(level));
        }
        for level in self.brightnesses.try_iter() {
            self.control.send(&Message::Brightness(level));
        }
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

    fn start_encoding(&mut self, bits: Option<u64>) -> Result<(), ServeError> {
        let rate = self.pictures_a_second;
        let device = self.source.device()?;
        let asked = Asked {
            codecs: self.codecs,
            pictures: rate,
            turn: self.turn,
            rate: Rate::Bits(MIN_START),
            kept: 3,
            range: Range::Limited,
            sharper: self.sharper,
        };
        let mut encoder = match Encoder::new(device, self.source.images(), asked) {
            // The client's window is turned for the first pictures; later ones
            // keep to that.
            Err(error) if !self.accepted && self.turn != Transform::Normal => {
                tracing::info!(
                    "pictures go in the display's rows, as they cannot be coded turned for the \
                     client's panel: {error}"
                );
                self.turn = Transform::Normal;
                Encoder::new(
                    device,
                    self.source.images(),
                    Asked {
                        turn: Transform::Normal,
                        ..asked
                    },
                )?
            }
            made => made?,
        };
        let codec_bit = match encoder.codec() {
            nal::Codec::H265 => wire::CODEC_H265,
            nal::Codec::H264 => wire::CODEC_H264,
        };
        if self.codecs & codec_bit == 0 {
            let why = "this machine encodes only what the other machine does not decode".to_owned();
            self.control.send(&Message::Bye(why.clone()));
            self.ended = Some((why, Instant::now()));
            return Ok(());
        }
        let picture = encoder.picture();
        let start = bits.unwrap_or_else(|| start_rate(picture, rate));
        self.rate = RateControl::new(
            start,
            start * MAX_OVER_START,
            Duration::from_secs(1) / rate.max(1),
            self.shard_bytes,
            Instant::now(),
        );
        encoder.set_rate(start);
        self.told_bits = start;
        self.refinement = Refinement::default();
        tracing::info!("sending {picture:?} from {start} bits a second");
        let encoder_qualities = encoder.has_qualities();
        self.encoder = Some(encoder);
        self.accepted = true;
        self.control.send(&Message::Accepted(wire::Accepted {
            codec: codec_bit,
            width: picture.0,
            height: picture.1,
            rate,
            turn: degrees(self.turn),
            qualities: encoder_qualities,
        }));
        Ok(())
    }

    fn encode_again(&mut self, bits: Option<u64>) {
        self.encoder = None;
        self.recovery.start_over();
        if let Err(error) = self.start_encoding(bits) {
            tracing::warn!("cannot encode for {}: {error}", self.address);
            let why = format!("the PC cannot encode: {error}");
            self.control.send(&Message::Bye(why.clone()));
            self.ended = Some((why, Instant::now()));
        }
    }

    fn hide(&mut self, millihertz: u32) {
        self.hidden = Some(millihertz);
        self.sound_away.store(true, Ordering::Relaxed);
        let period_ns = if millihertz == 0 {
            RESTING_PERIOD_NS
        } else {
            u32::try_from(1_000_000_000_000 / u64::from(millihertz))
                .unwrap_or(RESTING_PERIOD_NS)
                .min(RESTING_PERIOD_NS)
        };
        self.source.steer(period_ns, 0);
    }

    fn show(&mut self) {
        self.hidden = None;
        self.sound_away.store(false, Ordering::Relaxed);
        let period_ns = u32::try_from(1_000_000_000_000 / u64::from(self.millihertz.max(1000)))
            .unwrap_or(RESTING_PERIOD_NS);
        self.source.steer(period_ns, 0);
    }

    fn report(&mut self, report: &Report) {
        let now = Instant::now();
        self.good = report.good.max(self.good);
        if self.recovery.report(report) {
            self.rate.lost_a_picture(now);
        }
        self.rate.report(report, now);
        if let Some(bits) = self.rate.tell_encoder(now)
            && let Some(encoder) = &mut self.encoder
        {
            encoder.set_rate(bits);
            self.told_bits = bits;
        }
    }
}

fn write_report(log: &mut impl io::Write, report: &Report) -> io::Result<()> {
    let arrival = report.arrival.unwrap_or_default();
    writeln!(
        log,
        "report at={} good={} got={} lost={} repaired={} given_up={} sent={} came={} n={} first_sent={} first_came={} last_came={} bytes={}",
        clock_us(),
        report
            .good
            .map_or_else(|| "-".to_owned(), |good| good.to_string()),
        report.shards_got,
        report.shards_lost,
        report.shards_repaired,
        report.shards_given_up,
        report.sent_us,
        report.came_us,
        arrival.number,
        arrival.first_sent_us,
        arrival.first_came_us,
        arrival.last_came_us,
        arrival.bytes,
    )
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

fn can_encode(wanted: &WantedDisplay, turn: Transform, codecs: u32) -> Result<(), EncodeFailure> {
    let device = FrameSource::gpu_of_session()?;
    let size = (wanted.width, wanted.height);
    let pictures = pictures_of(wanted);
    Encoder::check(device, size, turn, pictures, codecs)
        .or_else(|error| match turn {
            Transform::Normal => Err(error),
            _ => {
                Encoder::check(device, size, Transform::Normal, pictures, codecs).map_err(|_| error)
            }
        })
        .map_err(EncodeFailure::from)
}

#[derive(Debug, thiserror::Error)]
enum SourceError {
    #[error("the PC cannot encode this: {0}")]
    Encode(EncodeFailure),
    #[error("the PC has no display for this: {0}")]
    Display(FramesError),
}

#[derive(Debug, thiserror::Error)]
enum EncodeFailure {
    #[error(transparent)]
    Frames(#[from] FramesError),
    #[error(transparent)]
    Encode(#[from] EncodeError),
}

/// Serves until killed.
///
/// # Errors
/// When the port cannot be had, or the GPU fails.
pub fn run(cli: &ServeArgs) -> Result<(), ServeError> {
    let socket = net::bind_udp(cli.port, cli.knock)?;
    socket.set_nonblocking(true)?;
    net::tune(&socket, net::Carries::Pictures);
    tracing::info!("waiting on port {}", cli.port);
    let arrivals = Arrivals::start(&socket)?;
    let socket = Arc::new(socket);
    let pictures = PictureSending::start(
        Arc::clone(&socket),
        cli.lose_hundredths,
        opened_log(cli.log.as_ref())?,
    )?;
    let mut heart = Heart::start();
    let mut realtime = false;
    let mut server = Server {
        cli,
        socket,
        arrivals,
        identity: Identity::load()?,
        pending: HashMap::new(),
        guesses: password::Guesses::default(),
        active: None,
        pictures,
        last_knock: None,
        reports: opened_log(
            cli.log
                .as_ref()
                .map(|log| log.with_added_extension("reports"))
                .as_ref(),
        )?,
        greetings: GreetingsLately {
            since: Instant::now(),
            answered: 0,
        },
    };
    loop {
        heart.beat();
        server.wait(heart.until_beat())?;
        server.take_arrivals()?;
        server.check_passwords()?;
        server.say_what_is_due()?;
        server.stream_step();
        server.end_if_over();
        server.knock()?;
        if server.active.is_some() {
            if !realtime {
                // Priority 1 stays below the compositor (2) and audio (20).
                meridian_realtime::start(None, 1);
                realtime = true;
            }
            meridian_realtime::keep();
        } else if realtime {
            meridian_realtime::stop();
            realtime = false;
        }
    }
}

fn prune_and_send_pending(
    pending: &mut HashMap<SocketAddr, Pending>,
    socket: &UdpSocket,
    now: Instant,
    out: &mut Vec<u8>,
) -> Result<(), ServeError> {
    let mut gone = Vec::new();
    for (address, entry) in pending.iter_mut() {
        let (channel, control, heard, closing) = match entry {
            Pending::Greeting(_, _, heard) => {
                if now.duration_since(*heard) > SILENCE {
                    gone.push(*address);
                }
                continue;
            }
            Pending::Talking(talking) => (
                &talking.channel,
                &mut talking.control,
                talking.heard,
                talking.tries_left == 0,
            ),
            Pending::Refusing(refusing) => (
                &refusing.channel,
                &mut refusing.control,
                refusing.heard,
                true,
            ),
        };
        if let Some(word) = control.due(now) {
            send_sealed(socket, *address, channel, &word, out, Carries::Urgent)?;
        }
        let said_all = closing && control.is_settled();
        if said_all || now.duration_since(heard) > SILENCE {
            gone.push(*address);
        }
    }
    for address in gone {
        pending.remove(&address);
    }
    Ok(())
}

fn idle_wait_timeout(
    has_pending: bool,
    knock_in: Option<Duration>,
    watchdog: Option<Duration>,
) -> Option<Duration> {
    let mut timeout = match (knock_in, watchdog) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    };
    if has_pending {
        timeout = Some(timeout.map_or(LOOK_EVERY, |current| current.min(LOOK_EVERY)));
    }
    timeout
}

#[cfg(test)]
mod tests {
    use super::*;

    fn display(width: u32, height: u32) -> WantedDisplay {
        WantedDisplay {
            width,
            height,
            millihertz: 60_000,
            scale: 240,
        }
    }

    #[test]
    fn a_display_the_gpu_encodes_one_way_up_or_the_other_is_kept() {
        for size in [(2880, 1800), (1800, 2880), (4096, 2176)] {
            let wanted = display(size.0, size.1);
            assert_eq!(encodable(wanted, Some((4096, 2176))), wanted);
        }
        assert_eq!(encodable(display(7680, 4320), None), display(7680, 4320));
    }

    #[test]
    fn a_display_too_large_to_encode_shrinks_to_what_is_not_keeping_its_shape() {
        let fitted = encodable(display(3840, 2400), Some((4096, 2176)));
        assert_eq!((fitted.width, fitted.height), (3480, 2176));
        assert_eq!(fitted.scale, 217);
        assert_eq!(fitted.millihertz, 60_000);
        let fitted = encodable(display(8192, 2160), Some((4096, 2176)));
        assert_eq!((fitted.width, fitted.height), (4096, 1080));
    }

    fn server_channel() -> Channel {
        let client_key = secure::new_key().unwrap();
        let server_key = secure::new_key().unwrap();
        let mut client = secure::handshake(SESSION, &client_key, None, true).unwrap();
        let mut server = secure::handshake(SESSION, &server_key, None, false).unwrap();
        let mut buf = vec![0; secure::NOISE_MESSAGE];
        let mut out = vec![0; secure::NOISE_MESSAGE];
        let n = client.write_message(&[], &mut buf).unwrap();
        server.read_message(&buf[..n], &mut out).unwrap();
        let n = server.write_message(&[], &mut buf).unwrap();
        client.read_message(&buf[..n], &mut out).unwrap();
        let n = client.write_message(&[], &mut buf).unwrap();
        server.read_message(&buf[..n], &mut out).unwrap();
        Channel::new(server).unwrap()
    }

    fn talking_with_tries(tries_left: u8) -> Pending {
        Pending::Talking(Box::new(Talking {
            channel: server_channel(),
            control: Control::default(),
            tries_left,
            checking: None,
            key: Vec::new(),
            asking: None,
            device: String::new(),
            codecs: wire::CODEC_H265,
            turn: None,
            wanted: None,
            quality: Quality::Automatic,
            heard: Instant::now(),
        }))
    }

    #[test]
    fn refused_talking_entries_can_be_evicted_when_pending_is_full() {
        let mut pending = HashMap::new();
        for port in 1..=3 {
            let addr: SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
            pending.insert(addr, talking_with_tries(PASSWORD_TRIES));
        }
        assert_eq!(evictable_pending(&pending), None);

        let refused: SocketAddr = "127.0.0.1:4".parse().unwrap();
        pending.insert(refused, talking_with_tries(0));
        assert_eq!(evictable_pending(&pending), Some(refused));

        pending.remove(&refused);
        let unpaired: SocketAddr = "127.0.0.1:5".parse().unwrap();
        pending.insert(
            unpaired,
            Pending::Refusing(Box::new(Refusing::new(
                server_channel(),
                "unpaired".to_owned(),
                Instant::now(),
            ))),
        );
        assert_eq!(evictable_pending(&pending), Some(unpaired));
    }

    #[test]
    fn idle_server_sleeps_indefinitely_without_pending_knock_or_watchdog() {
        assert_eq!(idle_wait_timeout(false, None, None), None);
        assert_eq!(
            idle_wait_timeout(false, None, Some(Duration::from_secs(15))),
            Some(Duration::from_secs(15))
        );
        assert_eq!(
            idle_wait_timeout(
                false,
                Some(Duration::from_millis(200)),
                Some(Duration::from_secs(15))
            ),
            Some(Duration::from_millis(200))
        );
        assert_eq!(
            idle_wait_timeout(true, None, Some(Duration::from_secs(15))),
            Some(LOOK_EVERY)
        );
    }

    #[test]
    fn sustained_would_block_drops_within_bounded_retries() {
        const CAP: usize = 500;
        let peer: SocketAddr = "127.0.0.1:9000".parse().expect("valid test address");

        let mut picture_attempts = 0usize;
        let picture_res = send_with_retries(peer, Carries::Pictures, Duration::ZERO, || {
            picture_attempts += 1;
            if picture_attempts > CAP {
                return Err(io::Error::other("exceeded bounded retry cap"));
            }
            Err(io::Error::from(io::ErrorKind::WouldBlock))
        });
        assert!(
            picture_res.is_ok(),
            "saturated picture shard should drop cleanly, got {picture_res:?}"
        );
        assert!(
            picture_attempts <= 16,
            "picture shards should drop quickly under congestion, tried {picture_attempts} times"
        );

        let mut urgent_attempts = 0usize;
        let urgent_res = send_with_retries(peer, Carries::Urgent, Duration::ZERO, || {
            urgent_attempts += 1;
            if urgent_attempts > CAP {
                return Err(io::Error::other("exceeded bounded retry cap"));
            }
            Err(io::Error::from(io::ErrorKind::WouldBlock))
        });
        assert!(
            urgent_res.is_ok(),
            "saturated urgent datagram should stop retrying cleanly, got {urgent_res:?}"
        );
        assert!(
            urgent_attempts > picture_attempts && urgent_attempts < CAP,
            "urgent datagrams should pace longer than pictures while staying bounded (got {urgent_attempts})"
        );
        assert_eq!(picture_attempts, PICTURE_SEND_RETRIES + 1);
        assert_eq!(urgent_attempts, URGENT_SEND_RETRIES + 1);
    }

    #[test]
    fn transient_would_block_recovers_and_fatal_errors_propagate() {
        let peer: SocketAddr = "127.0.0.1:9000".parse().expect("valid test address");
        let mut transient_attempts = 0usize;
        send_with_retries(peer, Carries::Pictures, Duration::ZERO, || {
            transient_attempts += 1;
            if transient_attempts < 3 {
                Err(io::Error::from(io::ErrorKind::WouldBlock))
            } else {
                Ok(64)
            }
        })
        .expect("transient WouldBlock succeeds on retry");
        assert_eq!(transient_attempts, 3);

        let mut fatal_attempts = 0usize;
        let fatal = send_with_retries(peer, Carries::Urgent, Duration::ZERO, || {
            fatal_attempts += 1;
            Err(io::Error::from(io::ErrorKind::PermissionDenied))
        });
        assert!(matches!(fatal, Err(ServeError::Socket(_))));
        assert_eq!(fatal_attempts, 1);
    }

    #[test]
    fn stale_pending_greeting_expires_and_allows_indefinite_idle_sleep() {
        let key = secure::new_key().expect("noise key");
        let noise = secure::handshake(SESSION, &key, None, false).expect("responder handshake");
        let peer: SocketAddr = "127.0.0.1:9100".parse().expect("valid test address");
        let socket = UdpSocket::bind("127.0.0.1:0").expect("udp socket");
        let start = Instant::now();
        let mut pending = HashMap::new();
        pending.insert(
            peer,
            Pending::Greeting(Box::new(noise), vec![wire::HANDSHAKE, 1], start),
        );

        let mut out = Vec::new();
        prune_and_send_pending(&mut pending, &socket, start + SILENCE, &mut out)
            .expect("greeting within SILENCE stays");
        assert!(pending.contains_key(&peer));

        prune_and_send_pending(
            &mut pending,
            &socket,
            start + SILENCE + Duration::from_millis(1),
            &mut out,
        )
        .expect("pruning stale pending greetings succeeds");

        assert!(
            pending.is_empty(),
            "unanswered Pending::Greeting must expire after SILENCE"
        );
        assert_eq!(idle_wait_timeout(!pending.is_empty(), None, None), None);
    }
}
