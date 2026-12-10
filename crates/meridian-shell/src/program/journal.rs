//! What programs write to their standard error, sent to the journal under
//! each instance's name, at most as much a minute as a log should take.

use std::{
    cell::Cell,
    os::unix::net::UnixDatagram,
    path::Path,
    time::{Duration, Instant},
};

const SOCKET: &str = "/run/systemd/journal/socket";
/// How many lines a program sends a minute; once past, a line says the
/// rest are left out. The journal limits what the shell's unit logs as a
/// whole, its own warnings included.
const MAX_LINES: usize = 100;
const LINES_WITHIN: Duration = Duration::from_mins(1);
/// How much of a line is sent, well within the largest datagram.
const LONGEST: usize = 4096;
const LEFT_OUT: &str = "the lines after this one are left out for a minute";

thread_local! {
    static JOURNAL: Option<UnixDatagram> = connect(Path::new(SOCKET));
}

fn connect(path: &Path) -> Option<UnixDatagram> {
    let socket = UnixDatagram::unbound().ok()?;
    socket.connect(path).ok()?;
    socket.set_nonblocking(true).ok()?;
    Some(socket)
}

/// One program's lines on their way to the journal.
#[derive(Default)]
pub struct ErrorLog {
    since: Cell<Option<Instant>>,
    sent: Cell<usize>,
}

impl ErrorLog {
    /// Sends `line` as said by `identifier`, or logs it where there is no
    /// journal.
    pub fn log(&self, identifier: &str, line: &str) {
        JOURNAL.with(|journal| self.log_to(journal.as_ref(), identifier, line, Instant::now()));
    }

    fn log_to(&self, journal: Option<&UnixDatagram>, identifier: &str, line: &str, now: Instant) {
        if self
            .since
            .get()
            .is_none_or(|since| now.duration_since(since) >= LINES_WITHIN)
        {
            self.since.set(Some(now));
            self.sent.set(0);
        }
        let sent = self.sent.get();
        if sent > MAX_LINES {
            return;
        }
        self.sent.set(sent + 1);
        let line = if sent == MAX_LINES {
            LEFT_OUT
        } else {
            super::cut(line, LONGEST)
        };
        if let Some(journal) = journal {
            // Lost when the journal is behind, as it would drop it too.
            let _ = journal.send(&entry(identifier, line));
        } else {
            tracing::debug!("applet {identifier}: {line}");
        }
    }
}

fn entry(identifier: &str, line: &str) -> Vec<u8> {
    format!("PRIORITY=6\nSYSLOG_IDENTIFIER={identifier}\nMESSAGE={line}\n").into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_sends_a_hundred_lines_a_minute() {
        let folder = tempfile::tempdir().expect("a folder");
        let path = folder.path().join("socket");
        let journal = UnixDatagram::bind(&path).expect("a journal");
        journal.set_nonblocking(true).expect("read without waiting");
        let sender = connect(&path).expect("the journal reached");
        let log = ErrorLog::default();
        let start = Instant::now();
        let mut buffer = [0; 8192];
        let mut heard = Vec::new();
        for line in 0..150 {
            log.log_to(Some(&sender), "someone/x#2", &format!("line {line}"), start);
            // Drain per send so kernels with a small net.unix.max_dgram_qlen do not drop datagrams before read.
            while let Ok(length) = journal.recv(&mut buffer) {
                heard.push(String::from_utf8_lossy(&buffer[..length]).into_owned());
            }
        }
        assert_eq!(heard.len(), MAX_LINES + 1);
        assert_eq!(
            heard[0],
            "PRIORITY=6\nSYSLOG_IDENTIFIER=someone/x#2\nMESSAGE=line 0\n"
        );
        assert!(heard[MAX_LINES].ends_with(&format!("MESSAGE={LEFT_OUT}\n")));
        log.log_to(Some(&sender), "someone/x#2", "later", start + LINES_WITHIN);
        let length = journal.recv(&mut buffer).expect("a line a minute later");
        assert!(String::from_utf8_lossy(&buffer[..length]).ends_with("MESSAGE=later\n"));
    }
}
