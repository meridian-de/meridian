//! The client's end: proves itself to a paired PC, gives the password, then
//! shows pictures as they arrive, whole or not at all.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    io::{self, BufRead, Read, Write},
    net::{SocketAddr, ToSocketAddrs, UdpSocket},
    os::fd::{AsFd, OwnedFd},
    path::Path,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender, TryRecvError},
    },
    thread,
    time::{Duration, Instant},
};

use meridian_paired::List;
use meridian_video::nal;
use rustix::{
    event::{EventfdFlags, PollFlags, eventfd},
    termios::{LocalModes, OptionalActions, tcgetattr, tcsetattr},
};
use wayland_client::protocol::wl_output::Transform;
use zeroize::{Zeroize, Zeroizing};

use crate::{
    ConnectArgs,
    decode::{DecodeError, Decoder},
    degrees,
    hands::{self, FromPc, Link, Told},
    levels::{self, Setter},
    net::{
        self,
        control::Control,
        identity::{Identity, IdentityError},
        input,
        look::Gathering,
        secure::{self, Channel, SESSION},
        shards::{Assembler, ShardError},
        steer::{Steering, refreshes_a_picture},
        wire::{self, Message, Quality, Reader, Report, Rumble, ShardHeader, WantedDisplay},
    },
    pads::{self, RumbleTold},
    panel::{self, Panel},
    play::{self, PlayError},
    serve::clock_us,
    sound::Speakers,
    turn_from,
    window::{Presented, Window, WindowError},
};

const AGAIN_AFTER: Duration = Duration::from_millis(250);
const CONNECT_PATIENCE: Duration = Duration::from_secs(10);
const SILENCE: Duration = Duration::from_secs(5);
/// How long the PC has to hear that this end left, before it goes anyway.
const GOODBYE_PATIENCE: Duration = Duration::from_millis(250);
const STILL_HERE_EVERY: Duration = Duration::from_secs(1);
const ASKING_AT_PC: Duration = Duration::from_secs(40);
const PING_EVERY: Duration = Duration::from_millis(250);
const LOSS_AGAIN_EVERY: Duration = Duration::from_millis(30);
const LOOK_EVERY: Duration = Duration::from_millis(2);
/// Shards keep their order on the way, nearly always: a picture still short
/// this long after the next one started will not be finished.
const NEXT_PICTURE_STARTED_FOR: Duration = Duration::from_millis(4);
const NOTHING_MORE_FOR: Duration = Duration::from_millis(30);
/// How far ahead of the one awaited a picture can be: seconds of a display's
/// fastest rate, more than a stream goes without being heard.
const MOST_AHEAD: u32 = 4096;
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
    if named.contains(':') {
        return named
            .to_socket_addrs()
            .map_err(|_| failed())?
            .next()
            .ok_or_else(failed);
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

fn shake_hands(
    socket: &UdpSocket,
    pc: SocketAddr,
    identity: &Identity,
) -> Result<Channel, ConnectError> {
    let mut noise = secure::handshake(SESSION, &identity.private, None, true)?;
    let mut first = vec![wire::HANDSHAKE, 0];
    first.resize(2 + secure::NOISE_MESSAGE, 0);
    let padding = [0; secure::LEAST_GREETING];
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
        .is_some_and(|key| identity.name_of(List::Pcs, key).is_some());
    if !known {
        return Err(ConnectError::NotPaired);
    }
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
    Ok(Channel::new(noise)?)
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

/// Talks to the PC until it says pictures follow. It waits for a person on
/// either side for as long as they take, saying it is still there so that the
/// PC keeps the connection.
fn get_accepted(
    socket: &UdpSocket,
    pc: SocketAddr,
    channel: &Channel,
    control: &mut Control,
    asking: Asking,
    status: bool,
) -> Result<wire::Accepted, ConnectError> {
    control.send(&Message::Hello {
        version: wire::VERSION,
        codecs: wire::CODEC_H265,
        turn: degrees(asking.turn),
        wanted: asking.wanted,
        quality: asking.quality,
    });
    socket.set_read_timeout(Some(Duration::from_millis(20)))?;
    let mut datagram = [0; 2048];
    let mut plain = [0; net::DATAGRAM];
    let mut heard = Instant::now();
    let mut said_here = Instant::now();
    let mut password: Option<Receiver<Typed>> = None;
    let mut asked_at_pc = false;
    loop {
        if let Some(coming) = &password {
            match coming.try_recv() {
                Ok(typed) => {
                    let typed = typed?.ok_or(ConnectError::NoPassword)?;
                    control.send(&Message::Password(typed));
                    password = None;
                    heard = Instant::now();
                }
                Err(TryRecvError::Disconnected) => return Err(ConnectError::NoPassword),
                Err(TryRecvError::Empty) => {}
            }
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
        if password.is_none() && heard.elapsed() > patience {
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
                password = Some(password_coming());
            }
            Some(Message::WrongPassword { left }) => {
                if status {
                    say(status, &format!("wrong {left}"));
                } else {
                    eprintln!("Wrong password, {left} tries left.");
                }
                password = Some(password_coming());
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
    first_us: u64,
    last_us: u64,
}

enum FromNetwork {
    Picture(Arrived),
    Accepted(u32, u32),
    EncodeTook(u32),
    InputHeard {
        through: u32,
        pushed_us: u64,
        applied_us: u64,
    },
    Ended(ConnectError),
}

struct Listening {
    link: Link,
    told: Told,
    pads: Receiver<Message>,
    rumbles: Option<RumbleTold>,
    levels: Option<Setter>,
    said: Receiver<Message>,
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
    offset_us: i64,
    quickest_ping_us: u64,
    pictures: Sender<FromNetwork>,
    wake: OwnedFd,
}

impl Listening {
    fn send(&mut self, plain: &[u8]) -> Result<(), ConnectError> {
        let mut out = vec![wire::SEALED];
        self.link.channel.seal(plain, &mut out)?;
        self.link.socket.send_to(&out, self.link.pc)?;
        Ok(())
    }

    fn report(&mut self) -> Result<(), ConnectError> {
        let mut out = Vec::with_capacity(64);
        Report {
            good: self.good.last().copied(),
            lost: self.lost,
            shards_got: self.assembler.got,
            shards_missed: self.assembler.missed,
            sent_us: self.last_sent_us,
            came_us: self.last_came_us,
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
        // Every picture passed over is given up on and answered in its turn.
        if header.number > self.expected.saturating_add(MOST_AHEAD) {
            return Ok(());
        }
        self.last_sent_us = header.sent_us;
        self.last_came_us = clock_us();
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
                    first_us: self.last_came_us - since(whole.first),
                    last_us: self.last_came_us - since(whole.last),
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
                    self.pass_on(arrived);
                }
                self.expected += 1;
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
            if !passed && !stopped {
                return Ok(());
            }
            tracing::debug!(picture = expected, "a picture was lost on the way");
            self.lost = Some(expected);
            self.expected += 1;
            self.assembler.done_with(expected);
            self.report()?;
        }
    }

    fn listen(&mut self) -> ConnectError {
        match self.run() {
            Ok(never) => never,
            Err(error) => error,
        }
    }

    fn run(&mut self) -> Result<ConnectError, ConnectError> {
        self.link.socket.set_read_timeout(Some(LOOK_EVERY))?;
        let mut datagram = [0; 2048];
        let mut plain = [0; net::DATAGRAM];
        let mut heard = Instant::now();
        let mut last_ping: Option<Instant> = None;
        let mut last_loss_said = Instant::now();
        let mut last_input_said = Instant::now();
        let mut leaving = false;
        loop {
            match self.link.socket.recv_from(&mut datagram) {
                Ok((length, from)) if from == self.link.pc => {
                    if let [wire::SEALED, sealed @ ..] = &datagram[..length]
                        && let Some(read) = self.link.channel.open(sealed, &mut plain)
                    {
                        heard = Instant::now();
                        let plain = &plain[..read];
                        match plain.first() {
                            Some(&wire::SHARD) => self.take_shard(plain, heard)?,
                            Some(&wire::PONG) => self.heard_pong(plain),
                            Some(&wire::AUDIO) => {
                                if let Some(speakers) = &mut self.speakers {
                                    speakers.heard(plain);
                                }
                            }
                            Some(&wire::RUMBLE) => {
                                if let (Some(rumbles), Some(rumble)) =
                                    (&self.rumbles, Rumble::read(plain))
                                {
                                    rumbles.tell(rumble);
                                }
                            }
                            Some(&wire::INPUT_HEARD) => {
                                if let Some((through, applied)) = input::read_heard(plain) {
                                    self.input_heard(through, applied);
                                }
                            }
                            Some(&wire::CONTROL) => match self.control.heard(plain) {
                                Some(Message::Bye(why)) => return Ok(ConnectError::Bye(why)),
                                Some(Message::Accepted(accepted)) => {
                                    self.tell_player(FromNetwork::Accepted(
                                        accepted.width,
                                        accepted.height,
                                    ));
                                }
                                Some(Message::EncodeTook(took)) => {
                                    self.tell_player(FromNetwork::EncodeTook(took));
                                }
                                Some(message) => self.follow_pointer(message),
                                None => {}
                            },
                            _ => {}
                        }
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
            let now = Instant::now();
            if now.duration_since(heard) > SILENCE {
                return Ok(ConnectError::Lost);
            }
            self.advance(now)?;
            if self.lost.is_some() && now.duration_since(last_loss_said) >= LOSS_AGAIN_EVERY {
                last_loss_said = now;
                self.report()?;
            }
            if now.duration_since(last_input_said) >= INPUT_AGAIN_EVERY {
                last_input_said = now;
                self.link.say_unheard();
            }
            if last_ping.is_none_or(|last| now.duration_since(last) >= PING_EVERY) {
                last_ping = Some(now);
                let mut ping = vec![wire::PING];
                ping.extend_from_slice(&clock_us().to_le_bytes());
                self.send(&ping)?;
            }
            for said in self.pads.try_iter() {
                self.control.send(&said);
            }
            // The display changing size changes how large its pointer is here.
            for said in self.said.try_iter() {
                if let Message::Fit(wanted) = &said {
                    self.told.tell(FromPc::Display(wanted.width, wanted.height));
                }
                leaving |= matches!(said, Message::Bye(_));
                self.control.send(&said);
            }
            if let Some(word) = self.control.due(now) {
                self.send(&word)?;
            }
            if leaving && self.control.is_settled() {
                return Ok(ConnectError::Left);
            }
        }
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
                    self.told.tell(FromPc::Look(id, look));
                }
            }
            Message::ShowShape(look) => self.told.tell(FromPc::Show(look)),
            Message::HideShape => self.told.tell(FromPc::Hide),
            Message::PointerHeld(held) => self.told.tell(FromPc::Held(held)),
            Message::Volume(level) => {
                if let Some(levels) = &self.levels {
                    levels.set_volume(level);
                }
            }
            Message::Brightness(level) => {
                if let Some(levels) = &self.levels {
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

#[expect(clippy::too_many_arguments, reason = "the listening thread's ends")]
fn start_listening(
    link: Link,
    told: Told,
    control: Control,
    pads: Receiver<Message>,
    rumbles: Option<RumbleTold>,
    levels: Option<Setter>,
    said: Receiver<Message>,
    wake: OwnedFd,
) -> Receiver<FromNetwork> {
    let (pictures, from_network) = mpsc::channel();
    let speakers = Speakers::start()
        .inspect_err(|error| tracing::warn!("the PC's sound does not play here: {error}"))
        .ok();
    let mut listening = Listening {
        link,
        told,
        pads,
        rumbles,
        levels,
        said,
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
        offset_us: 0,
        quickest_ping_us: u64::MAX,
        pictures,
        wake,
    };
    thread::spawn(move || {
        let ended = listening.listen();
        let _ = listening.pictures.send(FromNetwork::Ended(ended));
        let _ = rustix::io::write(&listening.wake, &1_u64.to_ne_bytes());
    });
    from_network
}

/// Connects and shows pictures until the PC ends it.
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

#[expect(
    clippy::too_many_lines,
    reason = "the steps from an address to pictures, one after another"
)]
fn connect(cli: &ConnectArgs) -> Result<(), ConnectError> {
    let socket = UdpSocket::bind(("0.0.0.0", cli.port))?;
    net::tune(&socket);
    let identity = Identity::load()?;
    let pc = match &cli.address {
        Some(named) => address_of(named, net::PORT)?,
        None => wait_for_knock(&socket, CONNECT_PATIENCE)?,
    };
    tracing::info!("connecting to {pc}");
    let channel = Arc::new(shake_hands(&socket, pc, &identity)?);
    let mut control = Control::default();
    let panel = panel::read(cli.on.as_deref())?;
    let turn = cli.turn.unwrap_or(panel.turn);
    let millihertz = cli
        .millihertz
        .unwrap_or(panel.millihertz)
        .clamp(1000, panel.millihertz.max(1000));
    let parts = panel::parts(cli.size);
    let wanted = panel.wanted(parts[0], millihertz);
    let wire::Accepted {
        width,
        height,
        rate,
        turn: coded_turn,
        qualities,
        ..
    } = get_accepted(
        &socket,
        pc,
        &channel,
        &mut control,
        Asking {
            turn,
            wanted,
            quality: cli.quality,
        },
        cli.status,
    )?;
    say(
        cli.status,
        if qualities {
            "qualities 2"
        } else {
            "qualities 1"
        },
    );
    let asked = turn;
    let turn = turn_from(&coded_turn.to_string()).unwrap_or(Transform::Normal);
    if turn != asked {
        tracing::info!("the PC codes pictures in its display's rows: they are turned here");
    }
    tracing::info!("pictures of {width}x{height}, {rate} a second");
    say(cli.status, "playing");

    let window = Window::open(turn, false, cli.on.as_deref())?;
    let link = Link {
        socket: Arc::new(socket),
        pc,
        channel,
        sending: Arc::new(Mutex::new(input::Sending::default())),
    };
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
    // Dropped as this returns, which puts the levels here back as they were.
    let levels = levels::Following::start(asks.clone())
        .inspect_err(|error| tracing::warn!("the levels here do not follow the PC's: {error}"))
        .ok();
    let (pads_said, pads_heard) = mpsc::channel();
    let rumbles = pads::follow(link.clone(), taken, pads_said)
        .inspect_err(|error| tracing::warn!("gamepads here stay here: {error}"))
        .ok();
    let wake =
        eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK).map_err(io::Error::from)?;
    let from_network = start_listening(
        link.clone(),
        told,
        control,
        pads_heard,
        rumbles,
        levels.as_ref().map(levels::Following::setter),
        said,
        wake.try_clone()?,
    );
    let panel_millihertz = panel.millihertz;
    let choosing_quality = cli.quality == Quality::Automatic && qualities;
    let trying = (parts.len() > 1 || choosing_quality).then(|| Trial {
        panel,
        parts,
        at: 0,
        millihertz,
        choosing_quality,
        encode_us: Vec::new(),
        decode_us: Vec::new(),
        since: None,
    });
    if trying.is_some() {
        let _ = asks.send(Message::TryPictures);
    }

    let mut player = Player {
        window,
        link,
        steering: Steering::new(
            Instant::now(),
            refreshes_a_picture(panel_millihertz, millihertz),
        ),
        trying,
        asks,
        rgb: cli.rgb,
        size: (width, height),
        log: open_log(cli.log.as_deref())?,
        counts: Counts::default(),
        decoder: None,
        queue: VecDeque::new(),
        in_decoder: VecDeque::new(),
    };
    let left = Arc::new(AtomicBool::new(false));
    if cli.status {
        ends_with_its_input(Arc::clone(&left), wake.try_clone()?);
    }
    let over = player
        .play_until_over(&from_network, &wake, &left)
        .unwrap_or_else(|error| error);
    let counts = &player.counts;
    tracing::info!(
        "{} pictures arrived, {} shown, {} from their own buffers, {} replaced by newer ones",
        counts.arrived,
        counts.presented,
        counts.zero_copy,
        counts.replaced,
    );
    if !matches!(over, ConnectError::Bye(_) | ConnectError::Lost) {
        let _ = player.asks.send(Message::Bye("the client left".to_owned()));
        while from_network
            .recv_timeout(GOODBYE_PATIENCE)
            .is_ok_and(|told| !matches!(told, FromNetwork::Ended(_)))
        {}
    }
    Err(over)
}

fn ends_with_its_input(left: Arc<AtomicBool>, wake: OwnedFd) {
    thread::spawn(move || {
        let mut read = [0; 64];
        while io::stdin()
            .lock()
            .read(&mut read)
            .is_ok_and(|read| read > 0)
        {}
        left.store(true, Ordering::Relaxed);
        let _ = rustix::io::write(&wake, &1_u64.to_ne_bytes());
    });
}

impl Player {
    fn play_until_over(
        &mut self,
        from_network: &Receiver<FromNetwork>,
        wake: &OwnedFd,
        left: &AtomicBool,
    ) -> Result<ConnectError, ConnectError> {
        loop {
            let mut drained = [0; 8];
            let _ = rustix::io::read(wake, &mut drained);
            if left.load(Ordering::Relaxed) {
                return Ok(ConnectError::Left);
            }
            let mut ended = None;
            for message in from_network.try_iter() {
                match message {
                    FromNetwork::Picture(arrived) => {
                        self.counts.arrived += 1;
                        self.queue.push_back(arrived);
                    }
                    FromNetwork::Accepted(width, height) => {
                        tracing::info!("pictures of {width}x{height} from now on");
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
                    FromNetwork::Ended(why) => ended = Some(why),
                }
            }
            if let Some(ended) = ended {
                return Ok(ended);
            }
            self.decode()?;
            self.try_size();
            self.wait(wake)?;
            self.follow_window()?;
        }
    }
}

struct Player {
    window: Window,
    link: Link,
    steering: Steering,
    trying: Option<Trial>,
    asks: Sender<Message>,
    rgb: bool,
    size: (u32, u32),
    log: Option<io::BufWriter<std::fs::File>>,
    counts: Counts,
    decoder: Option<Box<dyn Decoder>>,
    queue: VecDeque<Arrived>,
    in_decoder: VecDeque<u64>,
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

    fn decode(&mut self) -> Result<(), ConnectError> {
        while let Some(next) = self.queue.front() {
            let mut sets = nal::ParameterSets::default();
            sets.hear(nal::Codec::H265, &next.bytes);
            let told = sets.sps.as_deref().and_then(nal::h265_size);
            if let Some(told) = told
                && self.decoder.is_some()
                && told != self.size
            {
                self.decoder = None;
                self.in_decoder.clear();
                self.window.forget_buffers();
            }
            if self.decoder.is_none() {
                self.size = told.unwrap_or(self.size);
                let largest = (self.size.0 as usize) * (self.size.1 as usize) * 3 / 2;
                self.decoder = Some(play::decoder(
                    &self.window,
                    &next.bytes,
                    self.size,
                    largest,
                    self.rgb,
                )?);
            }
            let Some(decoder) = &mut self.decoder else {
                return Ok(());
            };
            if !decoder.feed(&next.bytes)? {
                break;
            }
            let number = u64::from(next.number);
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
            self.in_decoder.push_back(number);
            self.queue.pop_front();
        }
        let Some(decoder) = &mut self.decoder else {
            return Ok(());
        };
        while let Some(index) = decoder.take()? {
            if !self.window.has_buffers() {
                self.window.take_buffers(decoder.buffers());
            }
            let number = self.in_decoder.pop_front().unwrap_or(0);
            if let Some(line) = self.counts.lines.get_mut(&number) {
                line.decoded_us = clock_us();
                if let Some(trying) = &mut self.trying {
                    let took = line.decoded_us.saturating_sub(line.fed_us);
                    trying
                        .decode_us
                        .push(u32::try_from(took).unwrap_or(u32::MAX));
                }
            }
            // At once, whatever the display is doing: a picture waiting to hear
            // the last one was shown would miss the refresh it arrived in time
            // for, and the compositor shows the newest it has anyway.
            if let Some(line) = self.counts.lines.get_mut(&number) {
                line.committed_us = clock_us();
            }
            self.window.show(index, number)?;
        }
        Ok(())
    }

    fn wait(&mut self, wake: &OwnedFd) -> Result<(), ConnectError> {
        let ready = self
            .decoder
            .as_ref()
            .and_then(|decoder| decoder.ready_on().map(|fd| (fd, decoder.ready_for())));
        let mut others = vec![(wake.as_fd(), PollFlags::IN)];
        others.extend(ready);
        Ok(self.window.wait(&others, None)?)
    }

    fn follow_window(&mut self) -> Result<(), ConnectError> {
        if let Some(decoder) = &mut self.decoder {
            for buffer in self.window.take_released() {
                decoder.give_back(buffer)?;
            }
        }
        for presented in self.window.take_presented() {
            let line = self.counts.lines.remove(&presented.picture);
            if presented.discarded {
                self.counts.replaced += 1;
            } else {
                self.counts.presented += 1;
                self.counts.zero_copy += u64::from(presented.zero_copy);
                // Refinements are coded when a frame did not come, so they
                // arrive apart from where frames do and say nothing of it.
                if let Some(line) = line.as_ref().filter(|line| !line.refines) {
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
                    "steer period_ns={} shift_ns={}",
                    steer.period_ns, steer.shift_ns
                )?;
            }
        }
        Ok(())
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
