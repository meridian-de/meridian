//! The client's end: proves itself to a paired PC, gives the password, then
//! shows pictures as they arrive, whole or not at all.

use meridian_locale::tr;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    io::{self, BufRead, Write},
    net::{SocketAddr, ToSocketAddrs, UdpSocket},
    os::fd::{AsFd, OwnedFd},
    path::Path,
    sync::{
        Arc, PoisonError,
        atomic::AtomicBool,
        mpsc::{self, Receiver, Sender, TryRecvError},
    },
    thread,
    time::{Duration, Instant},
};

use meridian_paired::{List, Machine};
use meridian_video::{
    decode::{DecodeError, Decoder, Fed},
    nal,
};
use rustix::{
    event::{EventfdFlags, PollFd, PollFlags, eventfd, poll},
    io::Errno,
    termios::{LocalModes, OptionalActions, tcgetattr, tcsetattr},
};
use wayland_client::protocol::wl_output::Transform;
use zeroize::{Zeroize, Zeroizing};

use crate::{
    ConnectArgs, degrees,
    hands::{self, FromPc, Link, PeerEvents, Way},
    levels::{self, Setter},
    lines::{self, Command},
    net::{
        self,
        control::Control,
        identity::{Identity, IdentityError},
        input,
        look::Gathering,
        secure::{self, Channel, SESSION},
        shards::{Assembler, ShardError},
        steer::{Steering, refreshes_a_picture},
        wire::{
            self, Arrival, Message, Quality, Reader, Repair, Report, Rumble, ShardHeader,
            WantedDisplay,
        },
    },
    pads::{self, RumbleTold},
    panel::{self, Panel},
    play::{self, PlayError},
    serve::clock_us,
    sound::Speakers,
    turn_from_degrees,
    window::{Asked, Presented, Window, WindowError},
};

const AGAIN_AFTER: Duration = Duration::from_millis(250);
const CONNECT_PATIENCE: Duration = Duration::from_secs(10);
const SILENCE: Duration = Duration::from_secs(5);
/// How long the PC has to hear that this end left, before it goes anyway.
const GOODBYE_PATIENCE: Duration = Duration::from_millis(250);
const STILL_HERE_EVERY: Duration = Duration::from_secs(1);
const ASKING_AT_PC: Duration = Duration::from_secs(40);
const PING_EVERY: Duration = Duration::from_millis(250);
const SIGNAL_EVERY: Duration = Duration::from_secs(1);
const SIGNAL_BARS: [(u64, f64); 3] = [(20_000, 0.01), (60_000, 0.05), (150_000, 0.2)];
const LOSS_AGAIN_EVERY: Duration = Duration::from_millis(30);
const LOOK_EVERY: Duration = Duration::from_millis(2);
/// Shards keep their order on the way, nearly always: a picture still short
/// this long after the next one started will not be finished.
const NEXT_PICTURE_STARTED_FOR: Duration = Duration::from_millis(4);
const NOTHING_MORE_FOR: Duration = Duration::from_millis(30);
const TRAIN_ENDED_FOR: Duration = Duration::from_millis(3);
/// The most a picture is waited for once shards of it were asked for again:
/// less than the PC keeps them.
const MAX_REPAIR_WAIT: Duration = Duration::from_millis(60);
/// How far ahead of the one awaited a picture can be: seconds of a display's
/// fastest rate, more than a stream goes without being heard.
const MAX_AHEAD: u32 = 4096;
const INPUT_AGAIN_EVERY: Duration = Duration::from_millis(20);
const GOOD_REMEMBERED: usize = 512;

#[derive(Debug, thiserror::Error)]
pub enum ConnectError {
    #[error("cannot talk on the network: {0}")]
    Socket(#[from] io::Error),
    #[error(transparent)]
    Identity(#[from] IdentityError),
    #[error(transparent)]
    Secure(#[from] snow::Error),
    #[error("{0} is no address")]
    Address(String),
    #[error("the PC did not answer")]
    NoAnswer,
    #[error("this PC is not one this device is paired with")]
    NotPaired,
    #[error("the PC ended it: {0}")]
    Bye(String),
    #[error("the PC cannot be heard any more")]
    Lost,
    #[error("this end left")]
    Left,
    #[error("no password was given")]
    NoPassword,
    #[error(transparent)]
    Window(#[from] WindowError),
    #[error(transparent)]
    Play(#[from] PlayError),
    #[error(transparent)]
    Decode(#[from] DecodeError),
    #[error(transparent)]
    Shards(#[from] ShardError),
}

impl ConnectError {
    fn status(&self) -> String {
        match self {
            Self::NoAnswer => "ended no-answer".to_owned(),
            Self::NotPaired => "ended not-paired".to_owned(),
            Self::Lost => "ended lost".to_owned(),
            Self::Bye(why) => format!("ended bye {why}"),
            other => format!("ended failed {other}"),
        }
    }
}

/// The address `named`, on the usual port if it says none.
pub fn address_of(named: &str, port: u16) -> Result<SocketAddr, ConnectError> {
    let failed = || ConnectError::Address(named.to_owned());
    if let Ok(ip) = named.parse::<std::net::IpAddr>() {
        return Ok(SocketAddr::new(ip, port));
    }
    if let Ok(mut addrs) = named.to_socket_addrs()
        && let Some(addr) = addrs.next()
    {
        return Ok(addr);
    }
    (named, port)
        .to_socket_addrs()
        .map_err(|_| failed())?
        .next()
        .ok_or_else(failed)
}

/// Waits for a PC to knock: where it is.
///
/// # Errors
/// When nobody does in time.
pub fn wait_for_knock(socket: &UdpSocket, patience: Duration) -> Result<SocketAddr, ConnectError> {
    socket.set_read_timeout(Some(patience))?;
    let mut datagram = [0; 16];
    let started = Instant::now();
    while started.elapsed() < patience {
        match socket.recv_from(&mut datagram) {
            Ok((1, from)) if datagram[0] == wire::KNOCK => return Ok(from),
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {}
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(error) => return Err(error.into()),
        }
    }
    Err(ConnectError::NoAnswer)
}

type Meanwhile<'a> = &'a mut dyn FnMut() -> Result<(), ConnectError>;

fn shake_hands(
    socket: &UdpSocket,
    pc: SocketAddr,
    identity: &Identity,
    lines: Option<&Receiver<Command>>,
    early_password: &mut Option<Zeroizing<Vec<u8>>>,
    meanwhile: Meanwhile,
) -> Result<(Channel, Machine), ConnectError> {
    let mut noise = secure::handshake(SESSION, &identity.private, None, true)?;
    let mut first = vec![wire::HANDSHAKE, 0];
    first.resize(2 + secure::NOISE_MESSAGE, 0);
    let padding = [0; secure::MIN_GREETING];
    let written = noise.write_message(&padding, &mut first[2..])?;
    first.truncate(2 + written);
    socket.set_read_timeout(Some(AGAIN_AFTER))?;
    let started = Instant::now();
    let mut datagram = vec![0; 4096];
    let mut read = vec![0; secure::NOISE_MESSAGE];
    let second = loop {
        if started.elapsed() > CONNECT_PATIENCE {
            return Err(ConnectError::NoAnswer);
        }
        for command in lines.into_iter().flat_map(Receiver::try_iter) {
            match command {
                Command::Bye => return Err(ConnectError::Left),
                Command::Password(said) => *early_password = Some(said),
                _ => {}
            }
        }
        meanwhile()?;
        socket.send_to(&first, pc)?;
        match socket.recv_from(&mut datagram) {
            Ok((length, from)) if from == pc => {
                if let [wire::HANDSHAKE, 1, message @ ..] = &datagram[..length] {
                    break message.to_vec();
                }
            }
            Ok(_) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::ConnectionRefused
                ) => {}
            Err(error) => return Err(error.into()),
        }
    };
    noise
        .read_message(&second, &mut read)
        .map_err(|_| ConnectError::NoAnswer)?;
    // Nothing is said to a PC this device does not know, the password least of
    // all: that is what guards against a fake one.
    let known = noise
        .get_remote_static()
        .and_then(|key| identity.machine(List::Pcs, key));
    let Some(known) = known else {
        return Err(ConnectError::NotPaired);
    };
    let mut third = vec![wire::HANDSHAKE, 2];
    third.resize(2 + secure::NOISE_MESSAGE, 0);
    let written = noise.write_message(&[], &mut third[2..])?;
    third.truncate(2 + written);
    socket.send_to(&third, pc)?;
    // Said a few times, as nothing answers it directly.
    for _ in 0..2 {
        thread::sleep(Duration::from_millis(5));
        socket.send_to(&third, pc)?;
    }
    Ok((Channel::new(noise)?, known))
}

fn say(status: bool, what: &str) {
    if status {
        let mut out = io::stdout().lock();
        let _ = writeln!(out, "{what}");
        let _ = out.flush();
    }
}

type Typed = io::Result<Option<Zeroizing<Vec<u8>>>>;

fn read_password() -> Typed {
    let stdin = io::stdin();
    let terminal = tcgetattr(stdin.as_fd()).ok();
    if let Some(mut quiet) = terminal.clone() {
        quiet.local_modes.remove(LocalModes::ECHO);
        let _ = tcsetattr(stdin.as_fd(), OptionalActions::Now, &quiet);
        eprint!("Password: ");
    }
    let mut line = Zeroizing::new(String::new());
    let read = stdin.lock().read_line(&mut line);
    if let Some(before) = terminal {
        let _ = tcsetattr(stdin.as_fd(), OptionalActions::Now, &before);
        eprintln!();
    }
    Ok(
        (read? > 0)
            .then(|| Zeroizing::new(line.trim_end_matches(['\r', '\n']).as_bytes().to_vec())),
    )
}

fn password_coming() -> Receiver<Typed> {
    let (typed, coming) = mpsc::sync_channel(1);
    thread::spawn(move || {
        let _ = typed.send(read_password());
    });
    coming
}

#[derive(Clone, Copy)]
struct Asking {
    turn: Transform,
    wanted: WantedDisplay,
    quality: Quality,
}

#[derive(Clone, Copy)]
enum Passwords<'a> {
    Terminal,
    Lines(&'a Receiver<Command>),
}

#[derive(Default)]
struct Awaited {
    asked: bool,
    typed: Option<Receiver<Typed>>,
    said: Option<Zeroizing<Vec<u8>>>,
}

impl Awaited {
    fn ask(&mut self, passwords: Passwords) {
        self.asked = true;
        if let Passwords::Terminal = passwords {
            self.typed = Some(password_coming());
        }
    }

    fn take(&mut self, passwords: Passwords) -> Result<Option<Zeroizing<Vec<u8>>>, ConnectError> {
        if let Some(coming) = &self.typed {
            match coming.try_recv() {
                Ok(typed) => {
                    self.typed = None;
                    self.said = Some(typed?.ok_or(ConnectError::NoPassword)?);
                }
                Err(TryRecvError::Disconnected) => return Err(ConnectError::NoPassword),
                Err(TryRecvError::Empty) => {}
            }
        }
        if let Passwords::Lines(lines) = passwords {
            for command in lines.try_iter() {
                match command {
                    Command::Password(said) => self.said = Some(said),
                    Command::Bye => return Err(ConnectError::Left),
                    _ => {}
                }
            }
        }
        if !self.asked {
            return Ok(None);
        }
        let given = self.said.take();
        self.asked = given.is_none();
        Ok(given)
    }
}

/// Talks to the PC until it says pictures follow. It waits for a person on
/// either side for as long as they take, saying it is still there so that the
/// PC keeps the connection.
fn get_accepted(
    (socket, pc, channel): (&UdpSocket, SocketAddr, &Channel),
    control: &mut Control,
    asking: Asking,
    (status, passwords): (bool, Passwords),
    early_password: Option<Zeroizing<Vec<u8>>>,
    meanwhile: Meanwhile,
) -> Result<wire::Accepted, ConnectError> {
    control.send(&Message::Hello {
        version: wire::VERSION,
        codecs: play::available_codecs(),
        turn: degrees(asking.turn),
        wanted: asking.wanted,
        quality: asking.quality,
    });
    socket.set_read_timeout(Some(Duration::from_millis(20)))?;
    let mut datagram = [0; 2048];
    let mut plain = [0; net::DATAGRAM];
    let mut heard = Instant::now();
    let mut said_here = Instant::now();
    let mut password = Awaited {
        said: early_password,
        ..Awaited::default()
    };
    let mut asked_at_pc = false;
    loop {
        meanwhile()?;
        if let Some(typed) = password.take(passwords)? {
            control.send(&Message::Password(typed));
            heard = Instant::now();
        }
        let now = Instant::now();
        if let Some(mut word) = control.due(now) {
            let mut out = vec![wire::SEALED];
            channel.seal(&word, &mut out)?;
            word.zeroize();
            socket.send_to(&out, pc)?;
            said_here = now;
        } else if now.duration_since(said_here) > STILL_HERE_EVERY {
            let mut out = vec![wire::SEALED];
            channel.seal(&[wire::PING], &mut out)?;
            socket.send_to(&out, pc)?;
            said_here = now;
        }
        let patience = if asked_at_pc {
            SILENCE + ASKING_AT_PC
        } else {
            SILENCE + CONNECT_PATIENCE
        };
        if !password.asked && heard.elapsed() > patience {
            return Err(ConnectError::NoAnswer);
        }
        let length = match socket.recv_from(&mut datagram) {
            Ok((length, from)) if from == pc => length,
            Ok(_) => continue,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::ConnectionRefused
                ) =>
            {
                continue;
            }
            Err(error) => return Err(error.into()),
        };
        let [wire::SEALED, sealed @ ..] = &datagram[..length] else {
            continue;
        };
        let Some(read) = channel.open(sealed, &mut plain) else {
            continue;
        };
        heard = Instant::now();
        match control.heard(&plain[..read]) {
            Some(Message::AskPassword) => {
                say(status, "password");
                password.ask(passwords);
            }
            Some(Message::WrongPassword { left }) => {
                if status {
                    say(status, &format!("wrong {left}"));
                } else {
                    eprintln!("Wrong password, {left} tries left.");
                }
                password.ask(passwords);
            }
            Some(Message::AskingAtPc) => {
                say(status, "asking");
                asked_at_pc = true;
            }
            Some(Message::Accepted(accepted)) => return Ok(accepted),
            Some(Message::Bye(why)) => return Err(ConnectError::Bye(why)),
            _ => {}
        }
    }
}

struct Arrived {
    number: u32,
    bytes: Vec<u8>,
    refines: bool,
    told_us: u64,
    after_input: u32,
    first_sent_us: u64,
    first_us: u64,
    last_us: u64,
    shards: u16,
}

enum FromNetwork {
    Picture(Arrived),
    Signal(u32),
    Accepted(u32, u32, nal::Codec),
    EncodeTook(u32),
    InputHeard {
        through: u32,
        pushed_us: u64,
        applied_us: u64,
    },
    Ended(ConnectError, Kept),
}

struct Kept {
    told: PeerEvents,
    pads: Receiver<Message>,
    rumbles: Option<RumbleTold>,
    levels: Option<Setter>,
    said: Receiver<Message>,
}

struct Listening {
    link: Link,
    way: Way,
    kept: Kept,
    speakers: Option<Speakers>,
    gathering: Gathering,
    control: Control,
    assembler: Assembler,
    whole: BTreeMap<u32, Arrived>,
    refers: HashMap<u32, Option<u32>>,
    expected: u32,
    good: BTreeSet<u32>,
    lost: Option<u32>,
    newest_seen: Option<(u32, Instant)>,
    last_sent_us: u64,
    last_came_us: u64,
    last_arrival: Option<Arrival>,
    repair_asked: Option<(u32, Instant)>,
    offset_us: i64,
    quickest_ping_us: u64,
    signal: Signal,
    pictures: Sender<FromNetwork>,
    wake: OwnedFd,
}

/// How well the stream arrives: worked out from the last round trip to the
/// PC and the share of shards lost since it was last.
struct Signal {
    since: Instant,
    got: u64,
    lost: u64,
    round_trip_us: Option<u64>,
    bars: Option<u32>,
}

/// Messages for the PC, for the thread listening to it to send, which each
/// wakes.
#[derive(Clone)]
pub struct ToPc {
    sender: Sender<Message>,
    link: Link,
}

impl ToPc {
    /// # Errors
    /// When the thread listening to the PC is gone.
    pub fn send(&self, message: Message) -> Result<(), mpsc::SendError<Message>> {
        self.sender.send(message)?;
        self.link.nudge();
        Ok(())
    }
}

impl Signal {
    fn new(now: Instant) -> Self {
        Self {
            since: now,
            got: 0,
            lost: 0,
            round_trip_us: None,
            bars: None,
        }
    }

    fn changed(&mut self, now: Instant, got: u64, lost: u64) -> Option<u32> {
        if now.duration_since(self.since) < SIGNAL_EVERY {
            return None;
        }
        self.since = now;
        let (got_now, lost_now) = (got - self.got, lost - self.lost);
        (self.got, self.lost) = (got, lost);
        let round_trip = self.round_trip_us?;
        let lost = if got_now + lost_now == 0 {
            0.0
        } else {
            lost_now as f64 / (got_now + lost_now) as f64
        };
        let below = SIGNAL_BARS
            .iter()
            .position(|&(most_us, most_lost)| round_trip <= most_us && lost <= most_lost);
        let bars = below.map_or(0, |below| (SIGNAL_BARS.len() - below) as u32);
        (self.bars != Some(bars)).then(|| {
            self.bars = Some(bars);
            bars
        })
    }
}

enum SessionEnd {
    Left,
    Lost,
    Bye(String),
}

struct LoopTimers {
    last_ping: Option<Instant>,
    last_loss_said: Instant,
    last_input_said: Instant,
}

impl LoopTimers {
    fn new(now: Instant) -> Self {
        Self {
            last_ping: None,
            last_loss_said: now,
            last_input_said: now,
        }
    }
}

impl Listening {
    fn send(&mut self, plain: &[u8]) -> Result<(), ConnectError> {
        let mut out = vec![wire::SEALED];
        self.way.channel.seal(plain, &mut out)?;
        self.link.socket.send_to(&out, self.way.pc)?;
        Ok(())
    }

    fn report(&mut self) -> Result<(), ConnectError> {
        let mut out = Vec::with_capacity(64);
        Report {
            good: self.good.last().copied(),
            lost: self.lost,
            shards_got: self.assembler.got,
            shards_lost: self.assembler.lost,
            shards_repaired: self.assembler.repaired,
            shards_given_up: self.assembler.given_up,
            sent_us: self.last_sent_us,
            came_us: self.last_came_us,
            arrival: self.last_arrival,
        }
        .write(&mut out);
        self.send(&out)
    }

    fn pass_on(&mut self, arrived: Arrived) {
        let _ = self.pictures.send(FromNetwork::Picture(arrived));
        let _ = rustix::io::write(&self.wake, &1_u64.to_ne_bytes());
    }

    fn take_shard(&mut self, plain: &[u8], now: Instant) -> Result<(), ConnectError> {
        let Some((header, bytes)) = ShardHeader::read(plain) else {
            return Ok(());
        };
        if header.number > self.expected.saturating_add(MAX_AHEAD) {
            tracing::warn!(
                expected = self.expected,
                arrived = header.number,
                "stream jumped far ahead, fast-forwarding"
            );
            self.whole.clear();
            self.refers.clear();
            self.repair_asked = None;
            self.assembler = Assembler::default();
            self.lost = Some(header.number.saturating_sub(1));
            self.expected = header.number;
        }
        self.last_sent_us = header.sent_us;
        self.last_came_us =
            clock_us().saturating_sub(Instant::now().duration_since(now).as_micros() as u64);
        if self
            .newest_seen
            .is_none_or(|(newest, _)| header.number > newest)
        {
            self.newest_seen = Some((header.number, now));
        }
        if let Some(whole) = self.assembler.take(&header, bytes, now)? {
            let since = |at: Instant| now.duration_since(at).as_micros() as u64;
            let told_us = whole.told_us.cast_signed() - self.offset_us;
            self.whole.insert(
                whole.number,
                Arrived {
                    number: whole.number,
                    refines: whole.refines,
                    told_us: told_us.cast_unsigned(),
                    after_input: whole.after_input,
                    first_sent_us: whole.first_sent_us,
                    first_us: self.last_came_us - since(whole.first),
                    last_us: self.last_came_us - since(whole.last),
                    shards: whole.shards,
                    bytes: whole.bytes,
                },
            );
            self.refers.insert(whole.number, whole.refers_to);
        }
        Ok(())
    }

    fn advance(&mut self, now: Instant) -> Result<(), ConnectError> {
        loop {
            let expected = self.expected;
            if let Some(arrived) = self.whole.remove(&expected) {
                let refers_to = self.refers.remove(&expected).flatten();
                if refers_to.is_none_or(|to| self.good.contains(&to)) {
                    self.good.insert(expected);
                    while self.good.len() > GOOD_REMEMBERED {
                        self.good.pop_first();
                    }
                    self.lost = None;
                    if !arrived.refines {
                        self.last_arrival = Some(Arrival {
                            number: arrived.number,
                            first_sent_us: arrived.first_sent_us,
                            first_came_us: arrived.first_us,
                            last_came_us: arrived.last_us,
                            bytes: u32::try_from(arrived.bytes.len()).unwrap_or(u32::MAX),
                            shards: arrived.shards,
                        });
                    }
                    self.pass_on(arrived);
                }
                self.expected += 1;
                if self
                    .repair_asked
                    .is_some_and(|(asked, _)| asked < self.expected)
                {
                    self.repair_asked = None;
                }
                self.assembler.done_with(expected);
                self.report()?;
                continue;
            }
            let passed = self.newest_seen.is_some_and(|(newest, seen)| {
                newest > expected + 1
                    || (newest > expected && now.duration_since(seen) >= NEXT_PICTURE_STARTED_FOR)
            });
            let stopped = self.assembler.oldest().is_some_and(|(oldest, last)| {
                oldest == expected && now.duration_since(last) >= NOTHING_MORE_FOR
            });
            let train_ended = self
                .newest_seen
                .is_some_and(|(newest, _)| newest > expected)
                || self.assembler.oldest().is_some_and(|(oldest, last)| {
                    oldest == expected && now.duration_since(last) >= TRAIN_ENDED_FOR
                });
            let superseded = self.whole.keys().any(|&n| {
                n > expected
                    && self
                        .refers
                        .get(&n)
                        .copied()
                        .flatten()
                        .is_none_or(|to| self.good.contains(&to))
            });
            if !superseded {
                if train_ended && self.ask_again(expected, now)? {
                    return Ok(());
                }
                if !passed && !stopped {
                    return Ok(());
                }
                let waits_for_repair = self.repair_asked.is_some_and(|(number, asked)| {
                    number == expected && now.duration_since(asked) < self.repair_wait()
                });
                if waits_for_repair {
                    return Ok(());
                }
            }
            tracing::debug!(picture = expected, "a picture was lost on the way");
            // What came of it still tells how full the link is, when on a
            // link far too thin for the rate nothing comes whole.
            if let Some(came) = self.assembler.came(expected) {
                let now_us = clock_us();
                let since = |at: Instant| now.duration_since(at).as_micros() as u64;
                self.last_arrival = Some(Arrival {
                    number: expected,
                    first_sent_us: came.first_sent_us,
                    first_came_us: now_us - since(came.first),
                    last_came_us: now_us - since(came.last),
                    bytes: u32::try_from(came.bytes).unwrap_or(u32::MAX),
                    shards: came.shards,
                });
            }
            self.lost = Some(expected);
            self.expected += 1;
            if self
                .repair_asked
                .is_some_and(|(asked, _)| asked < self.expected)
            {
                self.repair_asked = None;
            }
            self.assembler.done_with(expected);
            self.report()?;
        }
    }

    fn ask_again(&mut self, number: u32, now: Instant) -> Result<bool, ConnectError> {
        if self.repair_asked.is_some_and(|(asked, _)| asked == number)
            || self.signal.round_trip_us.is_none()
        {
            return Ok(false);
        }
        let Some(indices) = self.assembler.missing(number) else {
            return Ok(false);
        };
        let mut out = Vec::with_capacity(8 + 2 * indices.len());
        Repair { number, indices }.write(&mut out);
        self.send(&out)?;
        self.repair_asked = Some((number, now));
        Ok(true)
    }

    fn repair_wait(&self) -> Duration {
        let trip = Duration::from_micros(self.signal.round_trip_us.unwrap_or(0));
        (trip * 3 / 2 + Duration::from_millis(2)).min(MAX_REPAIR_WAIT)
    }

    fn listen(&mut self) -> ConnectError {
        match self.run() {
            Ok(SessionEnd::Left) => ConnectError::Left,
            Ok(SessionEnd::Lost) => ConnectError::Lost,
            Ok(SessionEnd::Bye(why)) => ConnectError::Bye(why),
            Err(error) => error,
        }
    }

    fn run(&mut self) -> Result<SessionEnd, ConnectError> {
        let mut datagram = [0; 2048];
        let mut plain = [0; net::DATAGRAM];
        let mut heard = Instant::now();
        let mut timers = LoopTimers::new(heard);
        let mut leaving = false;
        loop {
            let now = Instant::now();
            let due = self.next_due(
                now,
                timers.last_ping,
                timers.last_loss_said,
                timers.last_input_said,
                leaving,
            );
            if let Some(ended) = self.receive_step(
                due.saturating_duration_since(now),
                &mut datagram,
                &mut plain,
                &mut heard,
            )? {
                return Ok(ended);
            }
            let now = Instant::now();
            if now.duration_since(heard) > SILENCE {
                return Ok(SessionEnd::Lost);
            }
            leaving |= self.tick(now, &mut timers)?;
            if leaving && self.control.is_settled() {
                return Ok(SessionEnd::Left);
            }
        }
    }

    fn receive_step(
        &mut self,
        wait: Duration,
        datagram: &mut [u8],
        plain: &mut [u8],
        heard: &mut Instant,
    ) -> Result<Option<SessionEnd>, ConnectError> {
        match self.receive(wait, datagram) {
            Ok((length, from, came)) if from == self.way.pc => {
                let [wire::SEALED, sealed @ ..] = &datagram[..length] else {
                    return Ok(None);
                };
                let Some(read) = self.way.channel.open(sealed, plain) else {
                    return Ok(None);
                };
                *heard = Instant::now();
                self.dispatch_plain(&plain[..read], came)
            }
            Ok(_) => Ok(None),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::ConnectionRefused
                ) =>
            {
                Ok(None)
            }
            Err(error) => Err(error.into()),
        }
    }

    fn dispatch_plain(
        &mut self,
        plain: &[u8],
        came: Instant,
    ) -> Result<Option<SessionEnd>, ConnectError> {
        match plain.first() {
            Some(&wire::SHARD) => self.take_shard(plain, came)?,
            Some(&wire::PONG) => self.heard_pong(plain),
            Some(&wire::AUDIO) => {
                if let Some(speakers) = &mut self.speakers {
                    speakers.heard(plain);
                }
            }
            Some(&wire::RUMBLE) => {
                if let (Some(rumbles), Some(rumble)) = (&self.kept.rumbles, Rumble::read(plain)) {
                    rumbles.tell(rumble);
                }
            }
            Some(&wire::INPUT_HEARD) => {
                if let Some((through, applied)) = input::read_heard(plain) {
                    self.input_heard(through, applied);
                }
            }
            Some(&wire::CONTROL) => return Ok(self.dispatch_control(plain)),
            _ => {}
        }
        Ok(None)
    }

    fn dispatch_control(&mut self, plain: &[u8]) -> Option<SessionEnd> {
        match self.control.heard(plain)? {
            Message::Bye(why) => Some(SessionEnd::Bye(why)),
            Message::Accepted(accepted) => {
                let turn = turn_from_degrees(accepted.turn).unwrap_or(Transform::Normal);
                let display = match turn {
                    Transform::_90 | Transform::_270 => (accepted.height, accepted.width),
                    _ => (accepted.width, accepted.height),
                };
                self.kept.told.tell(FromPc::Display(display.0, display.1));
                self.tell_player(FromNetwork::Accepted(
                    accepted.width,
                    accepted.height,
                    codec_from_wire(accepted.codec),
                ));
                None
            }
            Message::EncodeTook(took) => {
                self.tell_player(FromNetwork::EncodeTook(took));
                None
            }
            message => {
                self.follow_pointer(message);
                None
            }
        }
    }

    fn tick(&mut self, now: Instant, timers: &mut LoopTimers) -> Result<bool, ConnectError> {
        self.advance(now)?;
        if self.lost.is_some() && now.duration_since(timers.last_loss_said) >= LOSS_AGAIN_EVERY {
            timers.last_loss_said = now;
            self.report()?;
        }
        if now.duration_since(timers.last_input_said) >= INPUT_AGAIN_EVERY {
            timers.last_input_said = now;
            self.link.say_unheard();
        }
        if timers
            .last_ping
            .is_none_or(|last| now.duration_since(last) >= PING_EVERY)
        {
            timers.last_ping = Some(now);
            let mut ping = vec![wire::PING];
            ping.extend_from_slice(&clock_us().to_le_bytes());
            self.send(&ping)?;
        }
        let leaving = self.pass_on_said();
        if let Some(word) = self.control.due(now) {
            self.send(&word)?;
        }
        let (got, lost) = (self.assembler.got, self.assembler.lost);
        if let Some(bars) = self.signal.changed(now, got, lost) {
            self.tell_player(FromNetwork::Signal(bars));
        }
        Ok(leaving)
    }

    fn next_due(
        &self,
        now: Instant,
        last_ping: Option<Instant>,
        last_loss_said: Instant,
        last_input_said: Instant,
        leaving: bool,
    ) -> Instant {
        let mut due = last_ping.map_or(now, |last| last + PING_EVERY);
        if self.picture_on_its_way() || leaving {
            due = due.min(now + LOOK_EVERY);
        }
        if self.lost.is_some() {
            due = due.min(last_loss_said + LOSS_AGAIN_EVERY);
        }
        if self.link.has_unheard() {
            due = due.min(last_input_said + INPUT_AGAIN_EVERY);
        }
        self.control.due_at(now).map_or(due, |at| due.min(at))
    }

    fn picture_on_its_way(&self) -> bool {
        self.assembler.oldest().is_some()
            || !self.whole.is_empty()
            || self.repair_asked.is_some()
            || self
                .newest_seen
                .is_some_and(|(newest, _)| newest >= self.expected)
    }

    fn receive(
        &self,
        longest: Duration,
        datagram: &mut [u8],
    ) -> io::Result<(usize, SocketAddr, Instant)> {
        let nudged = self.link.nudged();
        let mut fds = [
            PollFd::new(&*self.link.socket, PollFlags::IN),
            PollFd::new(nudged, PollFlags::IN),
        ];
        let timeout = rustix::event::Timespec::try_from(longest).ok();
        match poll(&mut fds, timeout.as_ref()) {
            Ok(_) | Err(Errno::INTR) => {}
            Err(error) => return Err(error.into()),
        }
        if fds[1].revents().contains(PollFlags::IN) {
            let _ = rustix::io::read(nudged, &mut [0; 8]);
        }
        if fds[0].revents().contains(PollFlags::IN) {
            net::receive(&self.link.socket, datagram)
        } else {
            Err(io::ErrorKind::WouldBlock.into())
        }
    }

    fn pass_on_said(&mut self) -> bool {
        for said in self.kept.pads.try_iter() {
            self.control.send(&said);
        }
        let mut leaving = false;
        for said in self.kept.said.try_iter() {
            leaving |= matches!(said, Message::Bye(_));
            self.control.send(&said);
        }
        leaving
    }

    fn tell_player(&self, what: FromNetwork) {
        let _ = self.pictures.send(what);
        let _ = rustix::io::write(&self.wake, &1_u64.to_ne_bytes());
    }

    fn input_heard(&self, through: u32, applied: u64) {
        let pushed = self
            .link
            .sending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .heard(through);
        if let Some(pushed_us) = pushed {
            let applied_us = (applied.cast_signed() - self.offset_us).cast_unsigned();
            let _ = self.pictures.send(FromNetwork::InputHeard {
                through,
                pushed_us,
                applied_us,
            });
            let _ = rustix::io::write(&self.wake, &1_u64.to_ne_bytes());
        }
    }

    fn follow_pointer(&mut self, message: Message) {
        match message {
            Message::Shape {
                look,
                width,
                height,
                hotspot,
                last,
                bytes,
            } => {
                let whole = self
                    .gathering
                    .take(look, (width, height), hotspot, last, &bytes);
                if let Some((id, look)) = whole {
                    self.kept.told.tell(FromPc::Look(id, look));
                }
            }
            Message::ShowShape(look) => self.kept.told.tell(FromPc::Show(look)),
            Message::HideShape => self.kept.told.tell(FromPc::Hide),
            Message::PointerHeld(held) => self.kept.told.tell(FromPc::Held(held)),
            Message::Volume(level) => {
                if let Some(levels) = &self.kept.levels {
                    levels.set_volume(level);
                }
            }
            Message::Brightness(level) => {
                if let Some(levels) = &self.kept.levels {
                    levels.set_brightness(level);
                }
            }
            _ => {}
        }
    }

    fn heard_pong(&mut self, plain: &[u8]) {
        let mut reader = Reader(&plain[1..]);
        let (Some(sent), Some(theirs)) = (reader.u64(), reader.u64()) else {
            return;
        };
        let now = clock_us();
        let took = now.saturating_sub(sent);
        self.signal.round_trip_us = Some(took);
        if took <= self.quickest_ping_us {
            self.quickest_ping_us = took;
            let middle = sent + took / 2;
            self.offset_us = theirs.cast_signed() - middle.cast_signed();
        }
    }
}

#[derive(Default)]
struct Counts {
    arrived: u64,
    presented: u64,
    zero_copy: u64,
    replaced: u64,
    lines: HashMap<u64, Line>,
}

#[derive(Clone, Copy)]
struct Line {
    refines: bool,
    told_us: u64,
    after_input: u32,
    committed_us: u64,
    first_us: u64,
    last_us: u64,
    bytes: usize,
    fed_us: u64,
    decoded_us: u64,
}

fn ms(from: u64, to: u64) -> f64 {
    (to.cast_signed() - from.cast_signed()) as f64 / 1000.0
}

fn write_line(
    log: &mut Option<io::BufWriter<std::fs::File>>,
    number: u64,
    line: Line,
    presented: &Presented,
) -> Result<(), io::Error> {
    let Some(log) = log else {
        return Ok(());
    };
    writeln!(
        log,
        "picture n={number} refines={} at={:.3} told_at={:.3} bytes={} after_input={} first={:.3} last={:.3} fed={:.3} decoded={:.3} committed={:.3} shown={:.3} zero_copy={} discarded={}",
        u8::from(line.refines),
        presented.shown_us as f64 / 1000.0,
        line.told_us as f64 / 1000.0,
        line.bytes,
        line.after_input,
        ms(line.told_us, line.first_us),
        ms(line.told_us, line.last_us),
        ms(line.told_us, line.fed_us),
        ms(line.told_us, line.decoded_us),
        ms(line.told_us, line.committed_us),
        ms(line.told_us, presented.shown_us),
        u8::from(presented.zero_copy),
        u8::from(presented.discarded),
    )?;
    log.flush()
}

fn start_listening(
    link: Link,
    way: Way,
    control: Control,
    kept: Kept,
    wake: OwnedFd,
) -> Receiver<FromNetwork> {
    let (pictures, from_network) = mpsc::channel();
    let speakers = Speakers::start()
        .inspect_err(|error| tracing::warn!("the PC's sound does not play here: {error}"))
        .ok();
    let mut listening = Listening {
        link,
        way,
        kept,
        speakers,
        gathering: Gathering::default(),
        control,
        assembler: Assembler::default(),
        whole: BTreeMap::new(),
        refers: HashMap::new(),
        expected: 0,
        good: BTreeSet::new(),
        lost: None,
        newest_seen: None,
        last_sent_us: 0,
        last_came_us: 0,
        last_arrival: None,
        repair_asked: None,
        offset_us: 0,
        quickest_ping_us: u64::MAX,
        signal: Signal::new(Instant::now()),
        pictures,
        wake,
    };
    thread::spawn(move || {
        let tid = rustix::thread::gettid().as_raw_nonzero().get();
        meridian_realtime::join(tid);
        let ended = listening.listen();
        meridian_realtime::leave(tid);
        let Listening {
            pictures,
            wake,
            kept,
            ..
        } = listening;
        let _ = pictures.send(FromNetwork::Ended(ended, kept));
        let _ = rustix::io::write(&wake, &1_u64.to_ne_bytes());
    });
    from_network
}

/// Connects and shows pictures until this end leaves, or the PC cannot be
/// reached again.
///
/// # Errors
/// When the PC cannot be reached or refuses, or the pictures cannot be shown.
pub fn run(cli: &ConnectArgs) -> Result<(), ConnectError> {
    match connect(cli) {
        Ok(()) | Err(ConnectError::Left | ConnectError::Window(WindowError::Closed)) => Ok(()),
        Err(error) => {
            say(cli.status, &error.status());
            Err(error)
        }
    }
}

struct Reaching<'a> {
    cli: &'a ConnectArgs,
    socket: &'a UdpSocket,
    identity: &'a Identity,
    panel: &'a Panel,
    lines: Option<&'a Receiver<Command>>,
}

struct Reached {
    way: Way,
    machine: Machine,
    accepted: wire::Accepted,
    control: Control,
    millihertz: u32,
    parts: &'static [(u32, u32)],
}

impl Reaching<'_> {
    fn reach(&self, meanwhile: Meanwhile) -> Result<Reached, ConnectError> {
        let cli = self.cli;
        let pc = match &cli.address {
            Some(named) => net::peer_addr(self.socket, address_of(named, net::PORT)?),
            None => wait_for_knock(self.socket, CONNECT_PATIENCE)?,
        };
        tracing::info!("connecting to {pc}");
        let mut early_password = None;
        let (channel, mut machine) = shake_hands(
            self.socket,
            pc,
            self.identity,
            self.lines,
            &mut early_password,
            meanwhile,
        )?;
        let mut control = Control::default();
        let millihertz = cli
            .millihertz
            .unwrap_or(self.panel.millihertz)
            .clamp(1000, self.panel.millihertz.max(1000));
        let parts = cli.size.parts();
        let asking = Asking {
            turn: cli.turn.unwrap_or(self.panel.turn),
            wanted: self.panel.wanted(parts[0], millihertz),
            quality: cli.quality,
        };
        let passwords = self.lines.map_or(Passwords::Terminal, Passwords::Lines);
        let accepted = get_accepted(
            (self.socket, pc, &channel),
            &mut control,
            asking,
            (cli.status, passwords),
            early_password,
            meanwhile,
        )?;
        say(
            cli.status,
            if accepted.qualities {
                "qualities 2"
            } else {
                "qualities 1"
            },
        );
        if machine.qualities != Some(accepted.qualities) {
            machine.qualities = Some(accepted.qualities);
            if let Err(error) = machine.keep() {
                tracing::warn!("what {} offers is not kept: {error}", machine.name);
            }
        }
        if turn_from_degrees(accepted.turn) != Some(asking.turn) {
            tracing::info!("the PC codes pictures in its display's rows: they are turned here");
        }
        tracing::info!(
            "pictures of {}x{}, {} a second",
            accepted.width,
            accepted.height,
            accepted.rate
        );
        say(cli.status, "playing");
        Ok(Reached {
            way: Way {
                pc,
                channel: Arc::new(channel),
            },
            machine,
            accepted,
            control,
            millihertz,
            parts,
        })
    }
}

fn connect(cli: &ConnectArgs) -> Result<(), ConnectError> {
    let initial_peer = cli
        .address
        .as_deref()
        .map(|named| address_of(named, net::PORT))
        .transpose()?;
    let socket = net::bind_udp(cli.port, initial_peer)?;
    net::tune(&socket, net::Carries::Urgent);
    net::stamp_arrivals(&socket);
    let socket = Arc::new(socket);
    let identity = Identity::load()?;
    let panel = panel::read(cli.on.as_deref())?;
    let wake =
        eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK).map_err(io::Error::from)?;
    let lines = if cli.status {
        Some(lines::hear(wake.try_clone()?)?)
    } else {
        None
    };
    let reaching = Reaching {
        cli,
        socket: &socket,
        identity: &identity,
        panel: &panel,
        lines: lines.as_ref(),
    };
    let mut reached = reaching.reach(&mut || Ok(()))?;
    let link = Link::new(Arc::clone(&socket), reached.way.clone())?;
    let (mut player, mut kept) = Player::open(cli, &reached, link)?;
    // Pictures go from the network to the decoder and the screen on this
    // thread and the one listening, input on the hands' thread: behind
    // whatever else runs here, each picture would wait for it.
    // Priority 1 stays below the compositor (2) and audio (20).
    meridian_realtime::start(None, 1);
    loop {
        player.begin(cli, &reached, &panel);
        let from_network = start_listening(
            player.link.clone(),
            reached.way.clone(),
            reached.control,
            kept,
            wake.try_clone()?,
        );
        let over = player.play_until_over(&from_network, &wake, lines.as_ref());
        player.playing = false;
        player.tell_counts();
        let lost_reason = match over {
            // Nothing is lost on the PC: it is there to connect to again.
            Ok((ConnectError::Lost, back)) => {
                kept = back;
                None
            }
            Ok((ConnectError::Bye(why), back)) => {
                kept = back;
                Some(why)
            }
            Ok((over, _)) | Err(over) => {
                let _ = player.asks.send(Message::Bye("the client left".to_owned()));
                while from_network
                    .recv_timeout(GOODBYE_PATIENCE)
                    .is_ok_and(|told| !matches!(told, FromNetwork::Ended(..)))
                {}
                return Err(over);
            }
        };
        reached = player.connect_again(&reaching, &wake, lost_reason.as_deref())?;
        player.link.renew(reached.way.clone());
        let turn = turn_from_degrees(reached.accepted.turn).unwrap_or(Transform::Normal);
        let display = match turn {
            Transform::_90 | Transform::_270 => (reached.accepted.height, reached.accepted.width),
            _ => (reached.accepted.width, reached.accepted.height),
        };
        kept.told.tell(FromPc::Display(display.0, display.1));
        if let Some(rumbles) = &kept.rumbles {
            rumbles.resend();
        }
        if let Some(levels) = &kept.levels {
            levels.resend();
        }
    }
}

const LIVE_PREVIEW_MILLIHERTZ: u32 = 4000;

fn live_previews() -> bool {
    meridian_config::Store::desktop()
        .get::<meridian_config::groups::Stream>()
        .live_previews
}

impl Player {
    fn open(
        cli: &ConnectArgs,
        reached: &Reached,
        link: Link,
    ) -> Result<(Self, Kept), ConnectError> {
        let wire::Accepted {
            width,
            height,
            turn,
            ..
        } = reached.accepted;
        let turn = turn_from_degrees(turn).unwrap_or(Transform::Normal);
        let window = Window::open(turn, false, cli.on.as_deref(), Some(&reached.machine.name))?;
        window.set_end_question(
            tr!("disconnect-from-pc", pc = reached.machine.name.as_str()),
            tr!("cancel"),
            tr!("disconnect"),
        );
        // Pictures come in the panel's rows; the PC's pointer is in the display's.
        let display = match turn {
            Transform::_90 | Transform::_270 => (height, width),
            _ => (width, height),
        };
        let taken = Arc::new(AtomicBool::new(false));
        let told = hands::start(
            window.connection(),
            window.surface().clone(),
            window.extent(),
            display,
            link.clone(),
            Arc::clone(&taken),
        )?;
        let (asks, said) = mpsc::channel();
        let asks = ToPc {
            sender: asks,
            link: link.clone(),
        };
        let levels = levels::Following::start(asks.clone())
            .inspect_err(|error| tracing::warn!("the levels here do not follow the PC's: {error}"))
            .ok();
        let (pads_said, pads) = mpsc::channel();
        let pads_said = ToPc {
            sender: pads_said,
            link: link.clone(),
        };
        let rumbles = pads::follow(link.clone(), taken, pads_said)
            .inspect_err(|error| tracing::warn!("gamepads here stay here: {error}"))
            .ok();
        let kept = Kept {
            told,
            pads,
            rumbles,
            levels: levels.as_ref().map(levels::Following::setter),
            said,
        };
        let player = Self {
            window,
            link,
            _levels: levels,
            steering: Steering::new(Instant::now(), None),
            trying: None,
            asks,
            status: cli.status,
            rgb: cli.rgb,
            codec: codec_from_wire(reached.accepted.codec),
            size: (width, height),
            log: open_log(cli.log.as_deref())?,
            counts: Counts::default(),
            decoder: None,
            queue: VecDeque::new(),
            name: reached.machine.name.clone(),
            shown: true,
            playing: false,
        };
        Ok((player, kept))
    }

    fn begin(&mut self, cli: &ConnectArgs, reached: &Reached, panel: &Panel) {
        let codec = codec_from_wire(reached.accepted.codec);
        if self.codec != codec {
            self.codec = codec;
            self.decoder = None;
            self.window.forget_buffers();
        }
        self.steering = Steering::new(
            Instant::now(),
            refreshes_a_picture(panel.millihertz, reached.millihertz),
        );
        self.queue.clear();
        self.counts.lines.clear();
        let choosing_quality = cli.quality == Quality::Automatic && reached.accepted.qualities;
        self.trying = (reached.parts.len() > 1 || choosing_quality).then(|| Trial {
            panel: panel.clone(),
            parts: reached.parts,
            at: 0,
            millihertz: reached.millihertz,
            choosing_quality,
            encode_us: Vec::new(),
            decode_us: Vec::new(),
            since: None,
        });
        if self.trying.is_some() {
            let _ = self.asks.send(Message::TryPictures);
        }
        if !self.shown {
            let _ = self.asks.send(hidden());
        }
        self.playing = true;
    }

    fn tell_counts(&self) {
        let counts = &self.counts;
        tracing::info!(
            "{} pictures arrived, {} shown, {} from their own buffers, {} replaced by newer ones",
            counts.arrived,
            counts.presented,
            counts.zero_copy,
            counts.replaced,
        );
    }

    fn play_until_over(
        &mut self,
        from_network: &Receiver<FromNetwork>,
        wake: &OwnedFd,
        lines: Option<&Receiver<Command>>,
    ) -> Result<(ConnectError, Kept), ConnectError> {
        loop {
            let mut drained = [0; 8];
            let _ = rustix::io::read(wake, &mut drained);
            self.follow_lines(lines)?;
            let mut ended = None;
            for message in from_network.try_iter() {
                match message {
                    FromNetwork::Picture(arrived) => {
                        self.counts.arrived += 1;
                        self.queue.push_back(arrived);
                    }
                    FromNetwork::Signal(bars) => self.window.set_signal(bars),
                    FromNetwork::Accepted(width, height, codec) => {
                        tracing::info!("pictures of {width}x{height} ({codec:?}) from now on");
                        if self.codec != codec {
                            self.codec = codec;
                            self.decoder = None;
                            self.window.forget_buffers();
                        }
                    }
                    FromNetwork::EncodeTook(took) => {
                        if let Some(trying) = &mut self.trying {
                            trying.encode_us.push(took);
                        }
                    }
                    FromNetwork::InputHeard {
                        through,
                        pushed_us,
                        applied_us,
                    } => {
                        if let Some(log) = &mut self.log {
                            writeln!(
                                log,
                                "input through={through} pushed={:.3} applied={:.3}",
                                pushed_us as f64 / 1000.0,
                                applied_us as f64 / 1000.0,
                            )?;
                        }
                    }
                    FromNetwork::Ended(why, kept) => ended = Some((why, kept)),
                }
            }
            if let Some(ended) = ended {
                return Ok(ended);
            }
            self.decode()?;
            self.try_size();
            meridian_realtime::keep();
            self.wait(wake)?;
            self.follow_window()?;
        }
    }

    fn connect_again(
        &mut self,
        reaching: &Reaching,
        wake: &OwnedFd,
        why: Option<&str>,
    ) -> Result<Reached, ConnectError> {
        let base = tr!("the-connection-to-pc-was-lost", pc = self.name.as_str());
        let lost = match why {
            Some(why) if !why.is_empty() => format!("{base}: {why}"),
            _ => base,
        };
        self.window.set_lost(lost, tr!("close"), tr!("connect"));
        self.window.set_signal(0);
        say(self.status, "lost");
        loop {
            self.wait_for_connect(wake, reaching.lines)?;
            say(self.status, "connecting");
            match reaching.reach(&mut || self.meanwhile()) {
                Ok(reached) => {
                    self.window.set_connected();
                    return Ok(reached);
                }
                Err(ConnectError::Left) => return Err(ConnectError::Left),
                Err(error) => {
                    tracing::info!("the PC was not reached again: {error}");
                    say(self.status, "lost");
                }
            }
        }
    }

    fn wait_for_connect(
        &mut self,
        wake: &OwnedFd,
        lines: Option<&Receiver<Command>>,
    ) -> Result<(), ConnectError> {
        loop {
            let mut drained = [0; 8];
            let _ = rustix::io::read(wake, &mut drained);
            if self.follow_lines(lines)? | self.follow_workspace()? {
                return Ok(());
            }
            self.give_back_buffers()?;
            self.window.wait(&[(wake.as_fd(), PollFlags::IN)], None)?;
        }
    }

    fn meanwhile(&mut self) -> Result<(), ConnectError> {
        self.window.wait(&[], Some(Duration::ZERO))?;
        self.follow_workspace()?;
        self.give_back_buffers()
    }

    fn follow_lines(&self, lines: Option<&Receiver<Command>>) -> Result<bool, ConnectError> {
        let mut connect = false;
        for command in lines.into_iter().flat_map(Receiver::try_iter) {
            match command {
                Command::Show => self.window.show_workspace(),
                Command::Connect => connect = true,
                Command::Bye => return Err(ConnectError::Left),
                Command::Password(_) => {}
            }
        }
        Ok(connect)
    }

    fn follow_workspace(&mut self) -> Result<bool, ConnectError> {
        // A stream not shown needs no pictures, nor sound, unless its preview
        // plays on.
        if let Some(shown) = self.window.take_shown() {
            if shown && !self.shown {
                self.steering.reset(Instant::now());
            }
            self.shown = shown;
            if self.playing {
                let _ = self
                    .asks
                    .send(if shown { Message::Shown } else { hidden() });
            }
        }
        let mut connect = false;
        for asked in self.window.take_asked() {
            match asked {
                Asked::Disconnect if self.status => say(self.status, "disconnect-asked"),
                // With nothing to have the user confirm, it ends at once.
                Asked::Disconnect | Asked::End => return Err(ConnectError::Left),
                Asked::Connect => connect = true,
            }
        }
        Ok(connect)
    }

    fn give_back_buffers(&mut self) -> Result<(), ConnectError> {
        if let Some(decoder) = &mut self.decoder {
            for buffer in self.window.take_released() {
                decoder.give_back(buffer)?;
            }
        }
        Ok(())
    }
}

fn hidden() -> Message {
    Message::Hidden(if live_previews() {
        LIVE_PREVIEW_MILLIHERTZ
    } else {
        0
    })
}

struct Player {
    window: Window,
    link: Link,
    _levels: Option<levels::Following>,
    steering: Steering,
    trying: Option<Trial>,
    asks: ToPc,
    status: bool,
    rgb: bool,
    codec: nal::Codec,
    size: (u32, u32),
    log: Option<io::BufWriter<std::fs::File>>,
    counts: Counts,
    decoder: Option<Box<dyn Decoder>>,
    queue: VecDeque<Arrived>,
    name: String,
    shown: bool,
    playing: bool,
}

struct Trial {
    panel: Panel,
    parts: &'static [(u32, u32)],
    at: usize,
    millihertz: u32,
    choosing_quality: bool,
    encode_us: Vec<u32>,
    decode_us: Vec<u32>,
    since: Option<Instant>,
}

const TRIAL_PICTURES: usize = 4;
/// How long to wait for them, for what is slow at telling.
const TRIAL_FOR: Duration = Duration::from_secs(2);

impl Trial {
    fn judge(&mut self, now: Instant) -> Option<Verdict> {
        let since = *self.since.get_or_insert(now);
        let enough =
            self.encode_us.len() >= TRIAL_PICTURES && self.decode_us.len() >= TRIAL_PICTURES;
        if !enough && now.duration_since(since) < TRIAL_FOR {
            return None;
        }
        let period_us = 1_000_000_000 / u64::from(self.millihertz.max(1));
        // Each is on a thread of its own and need not fit in with the other, so
        // each has a whole refresh; a little over is made up by the pictures that
        // are not on their own being cheaper.
        let most = u32::try_from(period_us * 5 / 4).unwrap_or(u32::MAX);
        let keeps_up = |times: &mut Vec<u32>| {
            times.sort_unstable();
            times
                .get(times.len() / 2)
                .is_none_or(|&middle| middle <= most)
        };
        let (encoding, decoding) = (keeps_up(&mut self.encode_us), keeps_up(&mut self.decode_us));
        tracing::info!(
            encode = ?self.encode_us,
            decode = ?self.decode_us,
            "{:?} of the panel, in {most} us",
            self.parts[self.at],
        );
        let last = self.at + 1 == self.parts.len();
        if (encoding && decoding) || last {
            // Sharper pictures are worth it while encoding leaves half a refresh
            // for everything else a picture goes through on its way.
            let sharper_fits = self
                .encode_us
                .get(self.encode_us.len() / 2)
                .is_none_or(|&middle| u64::from(middle) <= period_us / 2);
            return Some(if self.choosing_quality && !sharper_fits {
                Verdict::Faster
            } else {
                Verdict::Stay
            });
        }
        self.at += 1;
        let Some(&part) = self.parts.get(self.at) else {
            return Some(Verdict::Stay);
        };
        self.encode_us.clear();
        self.decode_us.clear();
        self.since = None;
        Some(Verdict::Fit(self.panel.wanted(part, self.millihertz)))
    }
}

enum Verdict {
    Stay,
    Faster,
    Fit(WantedDisplay),
}

impl Player {
    fn try_size(&mut self) {
        let Some(trying) = &mut self.trying else {
            return;
        };
        match trying.judge(Instant::now()) {
            None => {}
            Some(Verdict::Stay) => self.trying = None,
            Some(Verdict::Faster) => {
                tracing::info!("pictures coded faster, as sharper ones take too long here");
                let _ = self.asks.send(Message::Quality(Quality::Faster));
                self.trying = None;
            }
            Some(Verdict::Fit(wanted)) => {
                tracing::info!("trying {}x{}", wanted.width, wanted.height);
                let _ = self.asks.send(Message::Fit(wanted));
                let _ = self.asks.send(Message::TryPictures);
            }
        }
    }

    fn is_size_changed(error: &DecodeError) -> bool {
        matches!(
            error,
            DecodeError::SizeChanged | DecodeError::Gpu(meridian_video::gpu::GpuError::SizeChanged)
        )
    }

    fn take_decoded(&mut self) -> Result<bool, ConnectError> {
        let Some(decoder) = &mut self.decoder else {
            return Ok(false);
        };
        loop {
            match decoder.take() {
                Ok(Some((index, number))) => {
                    if !self.window.has_buffers() {
                        self.window.take_buffers(decoder.buffers());
                    }
                    if let Some(line) = self.counts.lines.get_mut(&number) {
                        line.decoded_us = clock_us();
                        if let Some(trying) = &mut self.trying {
                            let took = line.decoded_us.saturating_sub(line.fed_us);
                            trying
                                .decode_us
                                .push(u32::try_from(took).unwrap_or(u32::MAX));
                        }
                        line.committed_us = clock_us();
                    }
                    // At once, whatever the display is doing: a picture waiting to hear
                    // the last one was shown would miss the refresh it arrived in time
                    // for, and the compositor shows the newest it has anyway.
                    self.window.show(index, number)?;
                }
                Ok(None) => return Ok(false),
                Err(error) if Self::is_size_changed(&error) => {
                    self.decoder = None;
                    self.window.forget_buffers();
                    return Ok(true);
                }
                Err(error) => return Err(error.into()),
            }
        }
    }

    fn decode(&mut self) -> Result<(), ConnectError> {
        let mut retried = false;
        while let Some(next) = self.queue.front() {
            let mut sets = nal::ParameterSets::default();
            sets.hear_ahead(self.codec, &next.bytes);
            let told = sets
                .sps
                .as_deref()
                .and_then(|sps| nal::size(self.codec, sps));
            if let Some(told) = told
                && self.decoder.is_some()
                && told != self.size
            {
                self.decoder = None;
                self.window.forget_buffers();
            }
            if self.decoder.is_none() {
                self.size = told.unwrap_or(self.size);
                let largest = (self.size.0 as usize) * (self.size.1 as usize) * 3 / 2;
                self.decoder = Some(play::decoder(
                    &self.window,
                    self.codec,
                    &next.bytes,
                    self.size,
                    largest,
                    self.rgb,
                )?);
            }
            let number = u64::from(next.number);
            let fed = {
                let Some(decoder) = &mut self.decoder else {
                    return Ok(());
                };
                decoder.feed(number, &next.bytes)
            };
            match fed {
                Ok(Fed::Full) => break,
                Ok(Fed::Skipped) => {
                    retried = false;
                    self.queue.pop_front();
                }
                Ok(Fed::Accepted) => {
                    retried = false;
                    let next = self.queue.pop_front().expect("checked front");
                    if self.counts.lines.len() >= 256 {
                        let floor = number.saturating_sub(256);
                        self.counts.lines.retain(|&n, _| n >= floor);
                    }
                    self.counts.lines.insert(
                        number,
                        Line {
                            refines: next.refines,
                            told_us: next.told_us,
                            after_input: next.after_input,
                            committed_us: 0,
                            first_us: next.first_us,
                            last_us: next.last_us,
                            bytes: next.bytes.len(),
                            fed_us: clock_us(),
                            decoded_us: 0,
                        },
                    );
                    let _ = self.take_decoded()?;
                }
                Err(error) if Self::is_size_changed(&error) && !retried => {
                    retried = true;
                    self.decoder = None;
                    self.window.forget_buffers();
                }
                Err(error) => return Err(error.into()),
            }
        }
        let _ = self.take_decoded()?;
        Ok(())
    }

    fn wait(&mut self, wake: &OwnedFd) -> Result<(), ConnectError> {
        let ready = self
            .decoder
            .as_ref()
            .and_then(|decoder| decoder.ready_on().map(|fd| (fd, decoder.ready_for())));
        let mut others = vec![(wake.as_fd(), PollFlags::IN)];
        others.extend(ready);
        let within = self.trying.is_some().then_some(Duration::from_millis(200));
        Ok(self.window.wait(&others, within)?)
    }

    fn follow_window(&mut self) -> Result<(), ConnectError> {
        self.follow_workspace()?;
        self.give_back_buffers()?;
        for presented in self.window.take_presented() {
            let line = self.counts.lines.remove(&presented.picture);
            if presented.discarded {
                self.counts.replaced += 1;
            } else {
                self.counts.presented += 1;
                self.counts.zero_copy += u64::from(presented.zero_copy);
                // Refinements are coded when a frame did not come, so they
                // arrive apart from where frames do and say nothing of it.
                if self.shown
                    && let Some(line) = line.as_ref().filter(|line| !line.refines)
                {
                    let took = presented.shown_us.cast_signed() - line.committed_us.cast_signed();
                    self.steering.shown(
                        took,
                        presented.shown_us.cast_signed(),
                        presented.period_ns,
                    );
                }
            }
            if let Some(line) = line {
                write_line(&mut self.log, presented.picture, line, &presented)?;
            }
        }
        if let Some(steer) = self.steering.due(Instant::now()) {
            self.link.say(&steer.datagram());
            if let Some(log) = &mut self.log {
                writeln!(
                    log,
                    "steer period_ns={} shift_ns={} need_us={}",
                    steer.period_ns,
                    steer.shift_ns,
                    self.steering.need_us()
                )?;
            }
        }
        Ok(())
    }
}

fn codec_from_wire(codec: u32) -> nal::Codec {
    if codec == wire::CODEC_H264 {
        nal::Codec::H264
    } else {
        nal::Codec::H265
    }
}

fn open_log(path: Option<&Path>) -> Result<Option<io::BufWriter<std::fs::File>>, ConnectError> {
    use std::os::unix::fs::OpenOptionsExt;
    Ok(path
        .map(|path| {
            std::fs::File::options()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(path)
                .map(io::BufWriter::new)
        })
        .transpose()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bars_after(signal: &mut Signal, round_trip_us: u64, got: u64, lost: u64) -> Option<u32> {
        signal.round_trip_us = Some(round_trip_us);
        let now = signal.since + SIGNAL_EVERY;
        signal.changed(now, signal.got + got, signal.lost + lost)
    }

    #[test]
    fn bars_fall_with_the_round_trip_and_the_shards_lost() {
        let mut signal = Signal::new(Instant::now());
        assert_eq!(bars_after(&mut signal, 5_000, 1000, 0), Some(3));
        assert_eq!(bars_after(&mut signal, 6_000, 1000, 2), None);
        assert_eq!(bars_after(&mut signal, 40_000, 1000, 0), Some(2));
        assert_eq!(bars_after(&mut signal, 5_000, 900, 100), Some(1));
        assert_eq!(bars_after(&mut signal, 400_000, 0, 0), Some(0));
    }

    #[test]
    fn no_bars_are_told_before_a_round_trip_or_a_second() {
        let started = Instant::now();
        let mut signal = Signal::new(started);
        assert_eq!(signal.changed(started + SIGNAL_EVERY, 10, 0), None);
        signal.round_trip_us = Some(5_000);
        assert_eq!(signal.changed(started + SIGNAL_EVERY, 20, 0), None);
        assert_eq!(signal.changed(started + 2 * SIGNAL_EVERY, 30, 0), Some(3));
    }
}
