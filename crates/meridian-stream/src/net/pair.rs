//! Pairing: a short code shown on the PC and typed on the client proves each to
//! the other. SPAKE2 turns the code into a key without letting anyone on the
//! way try codes against what they saw, so someone who is not there gets one
//! guess per try and the PC stops after a few; under that key they tell each
//! other their own.

use std::{
    io,
    net::{SocketAddr, UdpSocket},
    time::{Duration, Instant},
};

use meridian_paired::List;
use snow::HandshakeState;
use spake2::{Ed25519Group, Identity as SpakeName, Password, Spake2};
use zeroize::Zeroizing;

use super::{
    identity::{Identity, IdentityError},
    secure::{self, Channel, PAIRING},
    wire,
};

const DIGITS: u32 = 6;
const TRIES: u32 = 3;
const AGAIN_AFTER: Duration = Duration::from_millis(250);
const GIVE_UP_AFTER: Duration = Duration::from_secs(10);
/// How long a PC keeps saying it is done, in case that word was lost.
const LINGER: Duration = Duration::from_secs(2);

const CLIENT_NAME: &[u8] = b"meridian-stream client";
const HOST_NAME: &[u8] = b"meridian-stream host";

const STEP_SPAKE_A: u8 = 0;
const STEP_SPAKE_B: u8 = 1;
const STEP_NOISE_1: u8 = 2;
const STEP_NOISE_2: u8 = 3;
const STEP_NOISE_3: u8 = 4;
const STEP_DONE: u8 = 5;
const STEP_WRONG: u8 = 6;

const DONE: &[u8] = b"paired";

#[derive(Debug, thiserror::Error)]
pub enum PairError {
    #[error("cannot talk to the other machine: {0}")]
    Socket(#[from] io::Error),
    #[error(transparent)]
    Identity(#[from] IdentityError),
    #[error(transparent)]
    Secure(#[from] snow::Error),
    #[error("the code was wrong")]
    Wrong,
    #[error("the other machine did not answer")]
    NoAnswer,
    #[error("too many wrong codes: pairing is over")]
    TooMany,
    #[error("there is no randomness to make a code with: {0}")]
    Randomness(getrandom::Error),
}

/// A new code, every number as likely as any other.
///
/// # Errors
/// When there is no randomness.
pub fn new_code() -> Result<Zeroizing<String>, PairError> {
    let range = 10_u32.pow(DIGITS);
    // The largest multiple of the range that fits, so none comes more often.
    let fair = u32::MAX - u32::MAX % range;
    loop {
        let mut bytes = [0; 4];
        getrandom::fill(&mut bytes).map_err(PairError::Randomness)?;
        let number = u32::from_le_bytes(bytes);
        if number < fair {
            return Ok(Zeroizing::new(format!(
                "{:0width$}",
                number % range,
                width = DIGITS as usize
            )));
        }
    }
}

fn datagram(step: u8, bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() + 2);
    out.push(wire::PAIR);
    out.push(step);
    out.extend_from_slice(bytes);
    out
}

fn read(datagram: &[u8]) -> Option<(u8, &[u8])> {
    match datagram {
        [wire::PAIR, step, bytes @ ..] => Some((*step, bytes)),
        _ => None,
    }
}

fn this_machine() -> String {
    rustix::system::uname()
        .nodename()
        .to_string_lossy()
        .into_owned()
}

fn exchange(
    socket: &UdpSocket,
    to: SocketAddr,
    out: &[u8],
    wanted: &[u8],
) -> Result<(u8, Vec<u8>), PairError> {
    socket.set_read_timeout(Some(AGAIN_AFTER))?;
    let mut buffer = vec![0; secure::NOISE_MESSAGE];
    let started = Instant::now();
    loop {
        socket.send_to(out, to)?;
        let answered = socket.recv_from(&mut buffer);
        if started.elapsed() > GIVE_UP_AFTER {
            return Err(PairError::NoAnswer);
        }
        match answered {
            Ok((length, from)) if from == to => {
                if let Some((step, bytes)) = read(&buffer[..length])
                    && wanted.contains(&step)
                {
                    return Ok((step, bytes.to_vec()));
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
    }
}

/// Pairs with the PC at `to`, knowing `code`: what it is called.
///
/// # Errors
/// When the code is wrong, or the PC does not answer.
pub fn with_pc(
    socket: &UdpSocket,
    to: SocketAddr,
    address: &str,
    identity: &Identity,
    code: &str,
) -> Result<String, PairError> {
    let (spake, first) = Spake2::<Ed25519Group>::start_a(
        &Password::new(code.as_bytes()),
        &SpakeName::new(CLIENT_NAME),
        &SpakeName::new(HOST_NAME),
    );
    let (step, theirs) = exchange(
        socket,
        to,
        &datagram(STEP_SPAKE_A, &first),
        &[STEP_SPAKE_B, STEP_WRONG],
    )?;
    if step == STEP_WRONG {
        return Err(PairError::TooMany);
    }
    let key = Zeroizing::new(spake.finish(&theirs).map_err(|_| PairError::Wrong)?);
    let key = <&[u8; 32]>::try_from(key.as_slice()).map_err(|_| PairError::Wrong)?;

    let mut noise = secure::handshake(PAIRING, &identity.private, Some(key), true)?;
    let mut message = vec![0; secure::NOISE_MESSAGE];
    let mut read_out = vec![0; secure::NOISE_MESSAGE];
    let length = noise.write_message(&[], &mut message)?;
    let (step, second) = exchange(
        socket,
        to,
        &datagram(STEP_NOISE_1, &message[..length]),
        &[STEP_NOISE_2, STEP_WRONG],
    )?;
    if step == STEP_WRONG {
        return Err(PairError::Wrong);
    }
    let named = noise
        .read_message(&second, &mut read_out)
        .map_err(|_| PairError::Wrong)?;
    let name = String::from_utf8_lossy(&read_out[..named]).into_owned();
    let name = meridian_paired::clean_name(&name);
    let pc_key = noise.get_remote_static().ok_or(PairError::Wrong)?.to_vec();
    let length = noise.write_message(this_machine().as_bytes(), &mut message)?;
    let (step, done) = exchange(
        socket,
        to,
        &datagram(STEP_NOISE_3, &message[..length]),
        &[STEP_DONE, STEP_WRONG],
    )?;
    if step == STEP_WRONG {
        return Err(PairError::Wrong);
    }
    // Only someone who knew the code could have sealed this.
    let channel = Channel::new(noise)?;
    let opened = channel.open(&done, &mut read_out).ok_or(PairError::Wrong)?;
    if &read_out[..opened] != DONE {
        return Err(PairError::Wrong);
    }
    identity.remember(List::Pcs, &pc_key, &name, Some(address))?;
    Ok(name)
}

enum Trying {
    Spake(Box<Spake2<Ed25519Group>>, Vec<u8>, Vec<u8>),
    Noise(Box<HandshakeState>, Vec<u8>, Option<Vec<u8>>),
    Wrong(Instant),
}

struct PairingHost<'a> {
    socket: &'a UdpSocket,
    identity: &'a Identity,
    failures: u32,
    message: Vec<u8>,
    read_out: Vec<u8>,
}

impl PairingHost<'_> {
    fn handle_noise_1(
        &mut self,
        from: SocketAddr,
        spake: Spake2<Ed25519Group>,
        theirs: &[u8],
        bytes: &[u8],
    ) -> Result<Option<Trying>, PairError> {
        let Ok(key) = spake.finish(theirs) else {
            return Ok(None);
        };
        let key = Zeroizing::new(key);
        let Ok(key) = <&[u8; 32]>::try_from(key.as_slice()) else {
            return Ok(None);
        };
        let mut noise = secure::handshake(PAIRING, &self.identity.private, Some(key), false)?;
        // Here is where a wrong code first shows.
        if noise.read_message(bytes, &mut self.read_out).is_err() {
            self.failures += 1;
            if tell_wrong(self.socket, from, self.failures)? {
                return Err(PairError::TooMany);
            }
            return Ok(Some(Trying::Wrong(Instant::now())));
        }
        let written = noise.write_message(this_machine().as_bytes(), &mut self.message)?;
        let second = datagram(STEP_NOISE_2, &self.message[..written]);
        self.socket.send_to(&second, from)?;
        Ok(Some(Trying::Noise(Box::new(noise), second, None)))
    }

    fn finish_noise_3(
        &mut self,
        from: SocketAddr,
        mut noise: Box<HandshakeState>,
        bytes: &[u8],
    ) -> Result<Option<String>, PairError> {
        let Ok(named) = noise.read_message(bytes, &mut self.read_out) else {
            return Ok(None);
        };
        let name = String::from_utf8_lossy(&self.read_out[..named]).into_owned();
        let name = meridian_paired::clean_name(&name);
        let client_key = noise.get_remote_static().ok_or(PairError::Wrong)?.to_vec();
        let channel = Channel::new(*noise)?;
        let mut sealed = Vec::new();
        channel.seal(DONE, &mut sealed)?;
        let done = datagram(STEP_DONE, &sealed);
        self.identity
            .remember(List::Devices, &client_key, &name, None)?;
        self.socket.send_to(&done, from)?;
        linger(self.socket, from, &done, &mut self.read_out)?;
        Ok(Some(name))
    }
}

/// Waits for a client to pair with `code`, on this PC: what it is called.
///
/// # Errors
/// When the tries run out or nobody comes within `patience`.
pub fn with_client(
    socket: &UdpSocket,
    identity: &Identity,
    code: &str,
    patience: Duration,
    knock: Option<SocketAddr>,
) -> Result<String, PairError> {
    let started = Instant::now();
    let mut host = PairingHost {
        socket,
        identity,
        failures: 0,
        message: vec![0; secure::NOISE_MESSAGE],
        read_out: vec![0; secure::NOISE_MESSAGE],
    };
    let mut buffer = vec![0; secure::NOISE_MESSAGE];
    // One client is dealt with at a time; another has to wait for its try.
    let mut peer: Option<(SocketAddr, Trying)> = None;
    let mut heard = started;
    socket.set_read_timeout(Some(AGAIN_AFTER))?;
    loop {
        if started.elapsed() > patience {
            return Err(PairError::NoAnswer);
        }
        // Nobody keeps the next one waiting by going quiet halfway.
        if heard.elapsed() > GIVE_UP_AFTER
            || matches!(&peer, Some((_, Trying::Wrong(since))) if since.elapsed() > LINGER)
        {
            peer = None;
        }
        if let Some(knock) = knock
            && peer.is_none()
        {
            socket.send_to(&[wire::KNOCK], knock)?;
        }
        let Some((length, from)) = recv_datagram(socket, &mut buffer)? else {
            continue;
        };
        let Some((step, bytes)) = read(&buffer[..length]) else {
            continue;
        };
        if peer.as_ref().is_some_and(|(address, _)| *address != from) {
            continue;
        }
        heard = Instant::now();
        match (step, peer.take()) {
            // The same message again: its answer was lost or is late, and the
            // client may have it already, so the answer has to stay the same.
            (STEP_SPAKE_A, Some((address, Trying::Spake(spake, theirs, ours))))
                if theirs == bytes =>
            {
                socket.send_to(&ours, from)?;
                peer = Some((address, Trying::Spake(spake, theirs, ours)));
            }
            (STEP_SPAKE_A, None | Some((_, Trying::Spake(..) | Trying::Wrong(_)))) => {
                peer = Some((from, answer_first(socket, from, bytes, code)?));
            }
            (STEP_NOISE_1, Some((address, Trying::Wrong(since)))) => {
                socket.send_to(&datagram(STEP_WRONG, &[]), from)?;
                peer = Some((address, Trying::Wrong(since)));
            }
            (STEP_NOISE_1, Some((_, Trying::Spake(spake, theirs, _)))) => {
                if let Some(next) = host.handle_noise_1(from, *spake, &theirs, bytes)? {
                    peer = Some((from, next));
                }
            }
            (STEP_NOISE_1, Some((address, Trying::Noise(noise, second, done)))) => {
                socket.send_to(&second, from)?;
                peer = Some((address, Trying::Noise(noise, second, done)));
            }
            (STEP_NOISE_3, Some((_, Trying::Noise(noise, _, None)))) => {
                if let Some(name) = host.finish_noise_3(from, noise, bytes)? {
                    return Ok(name);
                }
            }
            (_, kept) => peer = kept,
        }
    }
}

fn recv_datagram(
    socket: &UdpSocket,
    buffer: &mut [u8],
) -> Result<Option<(usize, SocketAddr)>, PairError> {
    match socket.recv_from(buffer) {
        Ok(got) => Ok(Some(got)),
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

fn answer_first(
    socket: &UdpSocket,
    client: SocketAddr,
    theirs: &[u8],
    code: &str,
) -> Result<Trying, PairError> {
    let (spake, ours) = Spake2::<Ed25519Group>::start_b(
        &Password::new(code.as_bytes()),
        &SpakeName::new(CLIENT_NAME),
        &SpakeName::new(HOST_NAME),
    );
    let ours = datagram(STEP_SPAKE_B, &ours);
    socket.send_to(&ours, client)?;
    Ok(Trying::Spake(Box::new(spake), theirs.to_vec(), ours))
}

fn tell_wrong(socket: &UdpSocket, client: SocketAddr, failures: u32) -> Result<bool, PairError> {
    socket.send_to(&datagram(STEP_WRONG, &[]), client)?;
    Ok(failures >= TRIES)
}

fn linger(
    socket: &UdpSocket,
    client: SocketAddr,
    done: &[u8],
    buffer: &mut [u8],
) -> Result<(), PairError> {
    let started = Instant::now();
    while started.elapsed() < LINGER {
        if let Ok((length, from)) = socket.recv_from(buffer)
            && from == client
            && matches!(read(&buffer[..length]), Some((STEP_NOISE_3, _)))
        {
            socket.send_to(done, from)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_is_as_long_as_it_says_and_all_digits() {
        for _ in 0..100 {
            let code = new_code().unwrap();
            assert_eq!(code.len(), DIGITS as usize);
            assert!(code.bytes().all(|byte| byte.is_ascii_digit()));
        }
    }
}
