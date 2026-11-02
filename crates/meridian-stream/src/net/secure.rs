//! Sealing what goes between two machines, with keys only they can work out:
//! Noise's XX pattern, where each proves who it is and learns the other's key.

use std::{
    collections::VecDeque,
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
};

use snow::{Builder, HandshakeState, StatelessTransportState, params::NoiseParams};
use zeroize::Zeroizing;

pub const SESSION: &str = "Noise_XX_25519_AESGCM_SHA256";
/// With the key a pairing code came to, from the first message on, so that the
/// keys and names are told only to someone who knew it.
pub const PAIRING: &str = "Noise_XXpsk0_25519_AESGCM_SHA256";

/// Noise's own limit on a message.
pub const NOISE_MESSAGE: usize = 65_535;
/// How long a session's first handshake message is, its padding counted: longer
/// than the answer to it.
pub const LEAST_GREETING: usize = 128;
pub const TAG: usize = 16;
/// How far behind the newest a datagram may arrive and still be taken.
const REPLAY_WINDOW: u64 = 4096;

fn params(pattern: &str) -> Result<NoiseParams, snow::Error> {
    pattern.parse()
}

/// A new private key.
///
/// # Errors
/// When there is no randomness.
pub fn new_key() -> Result<Zeroizing<Vec<u8>>, snow::Error> {
    let pair = Builder::new(params(SESSION)?).generate_keypair()?;
    Ok(Zeroizing::new(pair.private))
}

/// Starts a handshake, as the one who speaks first or not.
///
/// # Errors
/// When the key is no key.
pub fn handshake(
    pattern: &str,
    private: &[u8],
    psk: Option<&[u8; 32]>,
    initiator: bool,
) -> Result<HandshakeState, snow::Error> {
    let builder = Builder::new(params(pattern)?).local_private_key(private)?;
    let builder = match psk {
        Some(psk) => builder.psk(0, psk)?,
        None => builder,
    };
    if initiator {
        builder.build_initiator()
    } else {
        builder.build_responder()
    }
}

/// Which datagrams have been seen, so none is taken twice.
#[derive(Debug, Default)]
pub struct Replay {
    newest: u64,
    seen: VecDeque<u64>,
    started: bool,
}

impl Replay {
    /// Whether `number` is new and within the window, marking it seen. To be
    /// called only once it has proved to be genuine.
    pub fn accept(&mut self, number: u64) -> bool {
        let words = REPLAY_WINDOW / 64;
        if !self.started {
            self.started = true;
            self.newest = number;
            self.seen.push_back(1 << (number % 64));
            return true;
        }
        let newest_word = self.newest / 64;
        let word = number / 64;
        if word > newest_word {
            // However far ahead the other end jumps, the window only turns over.
            for _ in 0..(word - newest_word).min(words) {
                self.seen.push_back(0);
                if self.seen.len() as u64 > words {
                    self.seen.pop_front();
                }
            }
            self.newest = number;
        } else if newest_word - word >= self.seen.len() as u64 {
            return false;
        }
        let at = self.seen.len() - 1 - (newest_word.max(word) - word) as usize;
        let bit = 1 << (number % 64);
        if self.seen[at] & bit != 0 {
            return false;
        }
        self.seen[at] |= bit;
        self.newest = self.newest.max(number);
        true
    }
}

/// Both ways of a session once its handshake is over.
pub struct Channel {
    transport: StatelessTransportState,
    next: AtomicU64,
    replay: Mutex<Replay>,
}

impl Channel {
    /// # Errors
    /// When the handshake is not over.
    pub fn new(handshake: HandshakeState) -> Result<Self, snow::Error> {
        Ok(Self {
            transport: handshake.into_stateless_transport_mode()?,
            next: AtomicU64::new(0),
            replay: Mutex::new(Replay::default()),
        })
    }

    /// The number the next seal goes with, and `plain` sealed at the end of
    /// `out`: 8 bytes of number, then the sealed text and its tag.
    ///
    /// # Errors
    /// When `plain` does not fit a message.
    pub fn seal(&self, plain: &[u8], out: &mut Vec<u8>) -> Result<(), snow::Error> {
        let number = self.next.fetch_add(1, Ordering::Relaxed);
        out.extend_from_slice(&number.to_le_bytes());
        let start = out.len();
        out.resize(start + plain.len() + TAG, 0);
        let written = self
            .transport
            .write_message(number, plain, &mut out[start..])?;
        out.truncate(start + written);
        Ok(())
    }

    /// What `sealed` holds, if it is genuine and new, written into `plain`:
    /// its length.
    pub fn open(&self, sealed: &[u8], plain: &mut [u8]) -> Option<usize> {
        let (number, text) = sealed.split_first_chunk::<8>()?;
        let number = u64::from_le_bytes(*number);
        let read = self.transport.read_message(number, text, plain).ok()?;
        self.replay
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .accept(number)
            .then_some(read)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_is_taken_once() {
        let mut replay = Replay::default();
        assert!(replay.accept(5));
        assert!(!replay.accept(5));
        assert!(replay.accept(6));
        assert!(replay.accept(4), "late but within the window");
        assert!(!replay.accept(4));
    }

    #[test]
    fn a_number_far_behind_is_refused() {
        let mut replay = Replay::default();
        assert!(replay.accept(100));
        assert!(replay.accept(100 + 2 * REPLAY_WINDOW));
        assert!(!replay.accept(100));
        assert!(replay.accept(2 * REPLAY_WINDOW + 50));
    }

    #[test]
    fn a_number_as_far_ahead_as_can_be_is_quick_and_taken_once() {
        let mut replay = Replay::default();
        assert!(replay.accept(0));
        assert!(replay.accept(u64::MAX));
        assert!(!replay.accept(u64::MAX));
        assert!(!replay.accept(0));
    }

    fn pair(pattern: &str, psk: Option<&[u8; 32]>) -> (HandshakeState, HandshakeState) {
        let (one, two) = (new_key().unwrap(), new_key().unwrap());
        (
            handshake(pattern, &one, psk, true).unwrap(),
            handshake(pattern, &two, psk, false).unwrap(),
        )
    }

    fn talk(
        mut a: HandshakeState,
        mut b: HandshakeState,
    ) -> Result<(Channel, Channel), snow::Error> {
        let (mut message, mut read) = (vec![0; 1024], vec![0; 1024]);
        let n = a.write_message(&[], &mut message)?;
        b.read_message(&message[..n], &mut read)?;
        let n = b.write_message(&[], &mut message)?;
        a.read_message(&message[..n], &mut read)?;
        let n = a.write_message(&[], &mut message)?;
        b.read_message(&message[..n], &mut read)?;
        Ok((Channel::new(a)?, Channel::new(b)?))
    }

    #[test]
    fn what_is_sealed_opens_on_the_other_side_once() {
        let (a, b) = pair(SESSION, None);
        let (a, b) = talk(a, b).unwrap();
        let mut sealed = Vec::new();
        a.seal(b"a picture", &mut sealed).unwrap();
        let mut plain = [0; 64];
        let read = b.open(&sealed, &mut plain).unwrap();
        assert_eq!(&plain[..read], b"a picture");
        assert!(b.open(&sealed, &mut plain).is_none(), "replayed");
        sealed[10] ^= 1;
        assert!(b.open(&sealed, &mut plain).is_none(), "changed");
    }

    #[test]
    fn a_handshake_with_the_wrong_code_fails() {
        let (one, two) = (new_key().unwrap(), new_key().unwrap());
        let a = handshake(PAIRING, &one, Some(&[1; 32]), true).unwrap();
        let b = handshake(PAIRING, &two, Some(&[2; 32]), false).unwrap();
        assert!(talk(a, b).is_err());
    }
}
