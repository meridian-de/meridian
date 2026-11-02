//! Whether a password given over a session is the password of the user this
//! runs as, as PAM says. A wrong one takes PAM seconds, so it is asked apart
//! from the thread sending pictures.

#![expect(unsafe_code, reason = "the user's name is looked up through libc")]

use std::{
    collections::HashMap,
    ffi::CStr,
    sync::mpsc::{self, Receiver},
    thread,
    time::{Duration, Instant},
};

use meridian_dm::{greeter::Conversation, pam::Pam};
use rustix::process;
use zeroize::Zeroizing;

pub const SERVICE: &str = "meridian-stream";
/// Wrong passwords a device may give before it has to wait, however many
/// connections it spreads them over.
const TRIES: u32 = 3;
const FIRST_WAIT: Duration = Duration::from_secs(30);
const LONGEST_WAIT: Duration = Duration::from_hours(1);

/// How many wrong passwords each device gave, which is what limits guessing by
/// a device that was paired once and is in the wrong hands now.
#[derive(Default)]
pub struct Guesses {
    by_device: HashMap<Vec<u8>, Guessed>,
}

#[derive(Default)]
struct Guessed {
    wrong: u32,
    wait_until: Option<Instant>,
}

impl Guesses {
    /// Whether this device may try now.
    pub fn may_try(&self, device: &[u8], now: Instant) -> bool {
        self.by_device
            .get(device)
            .and_then(|guessed| guessed.wait_until)
            .is_none_or(|until| until <= now)
    }

    /// One more wrong password: how many tries it has left before waiting, and
    /// each time it comes to that it waits twice as long.
    pub fn wrong(&mut self, device: &[u8], now: Instant) -> u32 {
        let guessed = self.by_device.entry(device.to_vec()).or_default();
        guessed.wrong += 1;
        if guessed.wrong < TRIES {
            return TRIES - guessed.wrong;
        }
        let doubled = FIRST_WAIT.saturating_mul(1 << (guessed.wrong - TRIES).min(16));
        guessed.wait_until = Some(now + doubled.min(LONGEST_WAIT));
        0
    }

    /// The right password: nothing is held against it any more.
    pub fn right(&mut self, device: &[u8]) {
        self.by_device.remove(device);
    }
}

/// Keeps passwords and keys in this process's memory out of core dumps and
/// from being read by other processes of the user's.
pub fn keep_memory_private() {
    if let Err(error) = process::set_dumpable_behavior(process::DumpableBehavior::NotDumpable) {
        tracing::warn!("this process's memory can be read: {error}");
    }
    let none = process::Rlimit {
        current: Some(0),
        maximum: Some(0),
    };
    if let Err(error) = process::setrlimit(process::Resource::Core, none) {
        tracing::warn!("this process can leave a core dump: {error}");
    }
}

struct Answering(Zeroizing<String>);

impl Conversation for Answering {
    fn ask(&mut self, _: &str, _: bool) -> Option<Zeroizing<String>> {
        Some(self.0.clone())
    }

    fn tell(&mut self, _: &str, _: bool) {}
}

/// Asks PAM's `service` whether `password` is right: the answer comes on what
/// this returns.
pub fn check(service: String, password: Zeroizing<Vec<u8>>) -> Receiver<bool> {
    let (answer, answered) = mpsc::channel();
    thread::spawn(move || {
        let user = rustix::process::getuid().as_raw();
        let name = user_name(user);
        let right = match (name, std::str::from_utf8(&password)) {
            (Some(name), Ok(password)) => {
                let password = Zeroizing::new(password.to_owned());
                Pam::start(&service, &name, Box::new(Answering(password)))
                    .and_then(|mut pam| pam.verify())
                    .inspect_err(|error| tracing::info!("a password was refused: {error}"))
                    .is_ok()
            }
            _ => false,
        };
        let _ = answer.send(right);
    });
    answered
}

fn user_name(uid: u32) -> Option<String> {
    let mut room = vec![0; 16_384];
    // SAFETY: passwd is plain data, for which zero is valid, and is only read
    // once the call has filled it in.
    let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
    let mut found = std::ptr::null_mut();
    // SAFETY: every pointer is valid for the call, with the length said.
    let result = unsafe {
        libc::getpwuid_r(
            uid,
            &raw mut entry,
            room.as_mut_ptr(),
            room.len(),
            &raw mut found,
        )
    };
    if result != 0 || found.is_null() {
        return None;
    }
    // SAFETY: the call filled the name in as a string within the room above,
    // which is still alive.
    let name = unsafe { CStr::from_ptr(entry.pw_name) };
    name.to_str().ok().map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEVICE: &[u8] = b"a device";

    #[test]
    fn a_device_waits_after_three_wrong_and_twice_as_long_the_next_time() {
        let mut guesses = Guesses::default();
        let now = Instant::now();
        assert_eq!(guesses.wrong(DEVICE, now), 2);
        assert_eq!(guesses.wrong(DEVICE, now), 1);
        assert!(guesses.may_try(DEVICE, now));
        assert_eq!(guesses.wrong(DEVICE, now), 0);
        assert!(!guesses.may_try(DEVICE, now));
        let later = now + FIRST_WAIT;
        assert!(guesses.may_try(DEVICE, later));
        assert!(guesses.may_try(b"another device", now));
        assert_eq!(guesses.wrong(DEVICE, later), 0);
        assert!(!guesses.may_try(DEVICE, later + FIRST_WAIT));
        assert!(guesses.may_try(DEVICE, later + FIRST_WAIT * 2));
    }

    #[test]
    fn the_right_password_clears_a_device() {
        let mut guesses = Guesses::default();
        let now = Instant::now();
        for _ in 0..3 {
            guesses.wrong(DEVICE, now);
        }
        guesses.right(DEVICE);
        assert!(guesses.may_try(DEVICE, now));
        assert_eq!(guesses.wrong(DEVICE, now), 2);
    }
}
