//! Meridian's control socket from the parts of its session: commands told
//! it, and events followed, how things are now coming first, read on the
//! thread-default glib main context as they come.

use std::{
    cell::Cell,
    ffi::OsString,
    io::{ErrorKind, Read, Write},
    os::{fd::AsRawFd, unix::net::UnixStream},
    path::Path,
    rc::Rc,
};

const WORD: &str = "\u{1f}";

fn socket(asked: &str) -> Option<OsString> {
    let socket = std::env::var_os("MERIDIAN_SOCKET");
    if socket.is_none() {
        tracing::warn!("MERIDIAN_SOCKET is not set, so meridian cannot be asked {asked}");
    }
    socket
}

/// Tells Meridian to do what `command` says, as a line of its control
/// socket's words.
pub fn tell(command: &str) {
    let Some(socket) = socket(command) else {
        return;
    };
    let sent = UnixStream::connect(&socket)
        .and_then(|mut stream| stream.write_all(format!("{command}\n").as_bytes()));
    if let Err(error) = sent {
        tracing::warn!("meridian was not told {command}: {error}");
    }
}

/// Asks Meridian to type in the keyboard layout numbered `number`, from 1.
pub fn switch_layout(number: usize) {
    tell(&format!("keyboard-layout {number}"));
}

/// Events followed, for as long as this is kept or Meridian sends them.
#[derive(Debug)]
pub struct Follower {
    source: Option<glib::SourceId>,
    ended: Rc<Cell<bool>>,
}

impl Drop for Follower {
    fn drop(&mut self) {
        if let Some(source) = self.source.take()
            && !self.ended.get()
        {
            source.remove();
        }
    }
}

/// Follows Meridian's `events`, each told to `heard` as it comes, the
/// state of each first; none when Meridian cannot be reached.
pub fn follow(events: &[&str], heard: impl Fn(&serde_json::Value) + 'static) -> Option<Follower> {
    let socket = socket(&events.join(" "))?;
    follow_at(Path::new(&socket), events, heard)
        .inspect_err(|error| tracing::warn!("cannot follow meridian's {events:?}: {error}"))
        .ok()
}

fn follow_at(
    socket: &Path,
    events: &[&str],
    heard: impl Fn(&serde_json::Value) + 'static,
) -> std::io::Result<Follower> {
    let mut stream = UnixStream::connect(socket)?;
    let mut words = vec!["event", "--state"];
    words.extend_from_slice(events);
    stream.write_all(format!("{}\n", words.join(WORD)).as_bytes())?;
    stream.set_nonblocking(true)?;
    let fd = stream.as_raw_fd();
    let mut lines = Lines::default();
    let ended = Rc::new(Cell::new(false));
    let ends = Rc::clone(&ended);
    let end = move || {
        ends.set(true);
        glib::ControlFlow::Break
    };
    let source = glib_unix::unix_fd_add_local(
        fd,
        glib::IOCondition::IN | glib::IOCondition::HUP,
        move |_, _| {
            let mut chunk = [0; 4096];
            loop {
                match stream.read(&mut chunk) {
                    Ok(0) => return end(),
                    Ok(read) => {
                        for line in lines.push(&chunk[..read]) {
                            match serde_json::from_slice(&line) {
                                Ok(told) => heard(&told),
                                Err(error) => {
                                    tracing::warn!("meridian told what is not JSON: {error}");
                                }
                            }
                        }
                    }
                    Err(error) if error.kind() == ErrorKind::WouldBlock => {
                        return glib::ControlFlow::Continue;
                    }
                    Err(error) if error.kind() == ErrorKind::Interrupted => {}
                    Err(error) => {
                        tracing::warn!("cannot read meridian's events: {error}");
                        return end();
                    }
                }
            }
        },
    );
    Ok(Follower {
        source: Some(source),
        ended,
    })
}

#[derive(Debug, Default)]
struct Lines {
    partial: Vec<u8>,
    answered: bool,
}

impl Lines {
    fn push(&mut self, bytes: &[u8]) -> Vec<Vec<u8>> {
        self.partial.extend_from_slice(bytes);
        let mut lines = Vec::new();
        while let Some(end) = self.partial.iter().position(|&byte| byte == b'\n') {
            let line: Vec<u8> = self.partial.drain(..=end).take(end).collect();
            if std::mem::replace(&mut self.answered, true) {
                lines.push(line);
            }
        }
        lines
    }
}

/// The keyboard layouts Meridian types in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Layouts {
    pub names: Vec<String>,
    pub short: Vec<String>,
    /// The one in use, counted from 1.
    pub active: usize,
}

impl Layouts {
    /// As a `keyboard-layout` event tells them.
    pub fn told(told: &serde_json::Value) -> Self {
        let strings = |key: &str| -> Vec<String> {
            told[key]
                .as_array()
                .map(|values| {
                    values
                        .iter()
                        .filter_map(|value| value.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default()
        };
        Self {
            names: strings("layouts"),
            short: strings("short"),
            active: told["active"]
                .as_u64()
                .and_then(|active| usize::try_from(active).ok())
                .unwrap_or(1),
        }
    }
}

/// The on-screen keys: whether they are up, whether there are any to bring
/// up, the display and height they take from the bottom of, and whether,
/// pulled in from a side edge, they show floating until gone.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Keys {
    pub shown: bool,
    pub available: bool,
    pub output: Option<String>,
    pub height: i32,
    pub floating: bool,
}

impl Keys {
    /// As an `on-screen-keyboard` event tells them.
    pub fn told(told: &serde_json::Value) -> Self {
        Self {
            shown: told["shown"].as_bool().unwrap_or(false),
            available: told["available"].as_bool().unwrap_or(false),
            output: told["output"].as_str().map(str::to_owned),
            height: told["height"]
                .as_i64()
                .and_then(|height| i32::try_from(height).ok())
                .unwrap_or(0),
            floating: told["floating"].as_bool().unwrap_or(false),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        cell::RefCell,
        io::{BufRead, BufReader},
        os::unix::net::UnixListener,
        rc::Rc,
        time::{Duration, Instant},
    };

    use super::*;

    #[test]
    fn lines_cut_across_reads_come_whole_after_the_answer() {
        let mut lines = Lines::default();
        assert!(lines.push(b"ok\n{\"a\"").is_empty());
        assert_eq!(
            lines.push(b":1}\n{}\n{"),
            [b"{\"a\":1}".to_vec(), b"{}".to_vec()]
        );
    }

    #[test]
    fn events_followed_are_told_as_they_come_and_the_request_says_which() {
        let directory = tempfile::tempdir().expect("a directory");
        let path = directory.path().join("socket");
        let listener = UnixListener::bind(&path).expect("a socket");
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().expect("followed");
            let mut reader = BufReader::new(stream.try_clone().expect("a clone"));
            let mut request = String::new();
            reader.read_line(&mut request).expect("a request");
            let mut stream = stream;
            stream
                .write_all(b"ok\n{\"event\":\"keyboard-layout\",\"layouts\":[\"English (US)\"],\"short\":[\"en\"],\"active\":1}\n")
                .expect("an event");
            request
        });
        let heard: Rc<RefCell<Vec<Layouts>>> = Rc::default();
        let kept = Rc::clone(&heard);
        let _follower = follow_at(&path, &["keyboard-layout"], move |told| {
            kept.borrow_mut().push(Layouts::told(told));
        })
        .expect("following");
        let context = glib::MainContext::default();
        let deadline = Instant::now() + Duration::from_secs(5);
        while heard.borrow().is_empty() && Instant::now() < deadline {
            context.iteration(false);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            server.join().expect("the server"),
            "event\u{1f}--state\u{1f}keyboard-layout\n"
        );
        assert_eq!(
            *heard.borrow(),
            [Layouts {
                names: vec!["English (US)".to_owned()],
                short: vec!["en".to_owned()],
                active: 1,
            }]
        );
    }
}
