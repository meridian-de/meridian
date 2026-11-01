//! Whether a password given over a session is the password of the user this
//! runs as, as PAM says. A wrong one takes PAM seconds, so it is asked apart
//! from the thread sending pictures.

#![expect(unsafe_code, reason = "the user's name is looked up through libc")]

use std::{
    ffi::CStr,
    sync::mpsc::{self, Receiver},
    thread,
};

use meridian_dm::{greeter::Conversation, pam::Pam};
use zeroize::Zeroizing;

pub const SERVICE: &str = "meridian-stream";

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
