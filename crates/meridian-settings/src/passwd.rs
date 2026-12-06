//! The password of the account in use, changed through passwd: the system's
//! password stack checks the current one and has its own rules for the new
//! one, which an administrator's account service would pass over. passwd
//! asks on a terminal, so it is given one, and its prompts are answered as
//! they come, in the C locale.

use std::{
    ffi::OsString,
    io::{self, Read, Write},
    os::{fd::OwnedFd, unix::process::CommandExt},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    fs::{Mode, OFlags},
    pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt},
    termios::{LocalModes, OptionalActions, tcgetattr, tcsetattr},
};
use zeroize::Zeroizing;

/// Names another program to run in place of passwd, for the tests.
pub const PROGRAM_VARIABLE: &str = "MERIDIAN_PASSWD";
const PATIENCE: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Changed {
    Done,
    WrongPassword,
    /// The new password, refused by the system's rules for this reason.
    Refused(String),
    Failed(String),
}

/// Changes the password from `current` to `new`, waiting for passwd.
pub fn change(current: &str, new: &str) -> Changed {
    match run(current, new) {
        Ok(changed) => changed,
        Err(error) if error.kind() == io::ErrorKind::TimedOut => {
            Changed::Failed(meridian_i18n::tr!("password-change-timed-out"))
        }
        Err(error) => Changed::Failed(error.to_string()),
    }
}

fn run(current: &str, new: &str) -> io::Result<Changed> {
    let program = std::env::var_os(PROGRAM_VARIABLE).unwrap_or_else(|| OsString::from("passwd"));
    let (main, terminal) = terminal()?;
    let mut child = Command::new(program)
        .env_clear()
        .env("LC_ALL", "C")
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::from(terminal.try_clone()?))
        .stdout(Stdio::from(terminal.try_clone()?))
        .stderr(Stdio::from(terminal))
        .process_group(0)
        .spawn()?;
    let mut main = std::fs::File::from(main);
    let mut said = Said::default();
    let answered = loop {
        let Some(prompt) = said.prompt(&main)? else {
            break None;
        };
        let lower = prompt.to_ascii_lowercase();
        let answer = if !said.asked_new {
            if lower.contains("new") {
                said.asked_new = true;
                new
            } else {
                current
            }
        } else if lower.contains("retype") || lower.contains("again") || lower.contains("repeat") {
            new
        } else {
            // Asked for the new one again, as after one refused, or for
            // something else.
            break Some(prompt);
        };
        let mut line = Zeroizing::new(answer.as_bytes().to_vec());
        line.push(b'\n');
        main.write_all(&line)?;
    };
    if answered.is_some() {
        let _ = child.kill();
    }
    let status = child.wait()?;
    if status.success() && answered.is_none() {
        return Ok(Changed::Done);
    }
    Ok(if let Some(reason) = said.refusal() {
        Changed::Refused(reason)
    } else if !said.asked_new {
        Changed::WrongPassword
    } else {
        Changed::Failed(said.last_line().unwrap_or_else(|| status.to_string()))
    })
}

/// A new terminal: its main side, and the side passwd talks to, which does
/// not echo, so that what is typed never comes back.
fn terminal() -> io::Result<(OwnedFd, OwnedFd)> {
    let main = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC)?;
    grantpt(&main)?;
    unlockpt(&main)?;
    let name = ptsname(&main, Vec::new())?;
    let side = rustix::fs::open(
        name.as_c_str(),
        OFlags::RDWR | OFlags::NOCTTY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let mut modes = tcgetattr(&side)?;
    modes.local_modes.remove(LocalModes::ECHO);
    tcsetattr(&side, OptionalActions::Now, &modes)?;
    Ok((main, side))
}

#[derive(Default)]
struct Said {
    text: String,
    read: usize,
    asked_new: bool,
}

impl Said {
    fn prompt(&mut self, mut main: &std::fs::File) -> io::Result<Option<String>> {
        let deadline = Instant::now() + PATIENCE;
        let mut buffer = [0; 512];
        loop {
            let unread = &self.text[self.read..];
            if unread.trim_end().ends_with(':') {
                let prompt = unread.lines().last().unwrap_or_default().trim().to_owned();
                self.read = self.text.len();
                return Ok(Some(prompt));
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "timed out waiting for passwd",
                ));
            }
            let timeout = Timespec::try_from(left).map_err(io::Error::other)?;
            if poll(&mut [PollFd::new(&main, PollFlags::IN)], Some(&timeout))? == 0 {
                continue;
            }
            // Its side closed: passwd is done.
            let read = match main.read(&mut buffer) {
                Ok(0) => return Ok(None),
                Err(error)
                    if error.raw_os_error() == Some(rustix::io::Errno::IO.raw_os_error()) =>
                {
                    return Ok(None);
                }
                read => read?,
            };
            self.text
                .push_str(&String::from_utf8_lossy(&buffer[..read]));
        }
    }

    fn refusal(&self) -> Option<String> {
        const PREFIX: &str = "bad password:";
        self.text.lines().rev().find_map(|line| {
            let trimmed = line.trim();
            let head = trimmed.get(..PREFIX.len())?;
            head.eq_ignore_ascii_case(PREFIX)
                .then(|| trimmed[PREFIX.len()..].trim().to_owned())
        })
    }

    fn last_line(&self) -> Option<String> {
        self.text
            .lines()
            .rev()
            .map(str::trim)
            .find(|line| line.starts_with("passwd:") && !line.ends_with("unchanged"))
            .map(|line| line.trim_start_matches("passwd:").trim().to_owned())
    }
}
