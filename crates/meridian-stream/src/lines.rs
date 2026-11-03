//! What a stream started by another program hears from it, a line each on
//! standard input: `password SECRET` once the PC asks for it, `show` to show
//! the stream's workspace, `connect` to connect again once it is lost, and
//! `bye` to end it, as the input ending does.

use std::{
    io::{self, BufRead},
    os::fd::OwnedFd,
    sync::mpsc::{self, Receiver},
    thread,
};

use zeroize::Zeroizing;

pub enum Command {
    Password(Zeroizing<Vec<u8>>),
    Show,
    Connect,
    Bye,
}

impl Command {
    fn read(line: &str) -> Option<Self> {
        let line = line.trim_end_matches(['\r', '\n']);
        match line.split_once(' ') {
            Some(("password", secret)) => {
                Some(Self::Password(Zeroizing::new(secret.as_bytes().to_vec())))
            }
            _ => match line {
                "show" => Some(Self::Show),
                "connect" => Some(Self::Connect),
                "bye" => Some(Self::Bye),
                _ => None,
            },
        }
    }
}

/// Hears the lines on a thread of its own, waking `wake` at each.
///
/// # Errors
/// When the thread cannot be started.
pub fn hear(wake: OwnedFd) -> io::Result<Receiver<Command>> {
    let (heard, coming) = mpsc::channel();
    thread::Builder::new()
        .name("lines".to_owned())
        .spawn(move || {
            let stdin = io::stdin();
            loop {
                let mut line = Zeroizing::new(String::new());
                let command = match stdin.lock().read_line(&mut line) {
                    Ok(0) | Err(_) => Some(Command::Bye),
                    Ok(_) => Command::read(&line),
                };
                // Only its first word is told: the rest may be secret.
                let Some(command) = command else {
                    let word = line.split_whitespace().next().unwrap_or_default();
                    tracing::warn!("no such line to hear: {word}");
                    continue;
                };
                let bye = matches!(command, Command::Bye);
                if heard.send(command).is_err() {
                    return;
                }
                let _ = rustix::io::write(&wake, &1_u64.to_ne_bytes());
                if bye {
                    return;
                }
            }
        })?;
    Ok(coming)
}
