//! Tells systemd that a part of the session is up, and that it is alive
//! while its main loop runs. A loop stuck for longer than the unit's
//! `WatchdogSec` stops the heartbeats, and systemd ends the part and starts
//! it again, as it does one that crashed.

use std::{
    env,
    ffi::{OsStr, OsString},
    io,
    os::{
        linux::net::SocketAddrExt,
        unix::{
            ffi::OsStrExt,
            net::{SocketAddr, UnixDatagram},
        },
    },
    time::{Duration, Instant},
};

/// What systemd tells the part itself, kept out of the environment of what
/// the part starts: an app, a helper, is not the part.
pub const VARIABLES: [&str; 3] = ["NOTIFY_SOCKET", "WATCHDOG_USEC", "WATCHDOG_PID"];

/// Says the part is ready and, when its unit has a watchdog, sends the
/// heartbeats from the thread's loop from now on. Outside a unit it
/// does nothing.
pub fn ready() {
    let Some(socket) = env::var_os("NOTIFY_SOCKET") else {
        return;
    };
    tell(&socket, "READY=1");
    let every = heartbeat(
        env::var("WATCHDOG_USEC").ok().as_deref(),
        env::var("WATCHDOG_PID").ok().as_deref(),
        std::process::id(),
    );
    if let Some(every) = every {
        meridian_loop::every(every, move || tell(&socket, "WATCHDOG=1")).keep();
    }
}

/// A part whose loop has no timers it adds: beats as it comes round.
pub struct Heart {
    socket: Option<OsString>,
    every: Option<Duration>,
    last: Instant,
}

impl Heart {
    /// Says the part is ready. Outside a unit, beating does nothing.
    pub fn start() -> Self {
        let socket = env::var_os("NOTIFY_SOCKET");
        if let Some(socket) = &socket {
            tell(socket, "READY=1");
        }
        Self {
            socket,
            every: heartbeat(
                env::var("WATCHDOG_USEC").ok().as_deref(),
                env::var("WATCHDOG_PID").ok().as_deref(),
                std::process::id(),
            ),
            last: Instant::now(),
        }
    }

    /// How often it is to beat; never outside a unit with a watchdog.
    pub fn every(&self) -> Option<Duration> {
        self.socket.as_ref().and(self.every)
    }

    /// Time remaining until the next heartbeat is due.
    pub fn until_beat(&self) -> Option<Duration> {
        self.every()
            .map(|every| every.saturating_sub(self.last.elapsed()))
    }

    /// Tells systemd the part is alive, if that is due.
    pub fn beat(&mut self) {
        if let (Some(socket), Some(every)) = (&self.socket, self.every)
            && self.last.elapsed() >= every
        {
            tell(socket, "WATCHDOG=1");
            self.last = Instant::now();
        }
    }
}

/// How often to beat for a watchdog of `usec`, at twice the rate systemd
/// waits for, so that one late beat is not taken for a hang. None when there
/// is no watchdog, or it watches another process: a child of the part's
/// inherits the variables.
fn heartbeat(usec: Option<&str>, pid: Option<&str>, own: u32) -> Option<Duration> {
    let usec: u64 = usec?.parse().ok().filter(|&usec| usec > 0)?;
    if let Some(pid) = pid
        && pid.parse() != Ok(own)
    {
        return None;
    }
    Some(Duration::from_micros(usec / 2))
}

fn tell(socket: &OsStr, state: &str) {
    if let Err(error) = send(socket, state) {
        tracing::warn!("cannot tell systemd {state}: {error}");
    }
}

fn send(socket: &OsStr, state: &str) -> io::Result<()> {
    let address = match socket.as_bytes().strip_prefix(b"@") {
        Some(name) => SocketAddr::from_abstract_name(name)?,
        None => SocketAddr::from_pathname(socket)?,
    };
    UnixDatagram::unbound()?.send_to_addr(state.as_bytes(), &address)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_beats_twice_as_often_as_systemd_waits() {
        assert_eq!(
            heartbeat(Some("20000000"), None, 7),
            Some(Duration::from_secs(10))
        );
        assert_eq!(
            heartbeat(Some("20000000"), Some("7"), 7),
            Some(Duration::from_secs(10))
        );
    }

    #[test]
    fn a_watchdog_for_another_process_is_not_ours() {
        assert_eq!(heartbeat(Some("20000000"), Some("8"), 7), None);
        assert_eq!(heartbeat(Some("20000000"), Some("parent"), 7), None);
    }

    #[test]
    fn without_a_watchdog_it_does_not_beat() {
        assert_eq!(heartbeat(None, None, 7), None);
        assert_eq!(heartbeat(Some("0"), None, 7), None);
        assert_eq!(heartbeat(Some("soon"), None, 7), None);
    }

    #[test]
    fn states_reach_a_socket_on_a_path() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("notify");
        let systemd = UnixDatagram::bind(&path).unwrap();
        send(path.as_os_str(), "READY=1").unwrap();
        let mut heard = [0; 64];
        let length = systemd.recv(&mut heard).unwrap();
        assert_eq!(&heard[..length], b"READY=1");
    }

    #[test]
    fn states_reach_an_abstract_socket() {
        let name = format!("meridian-watchdog-test-{}", std::process::id());
        let address = SocketAddr::from_abstract_name(name.as_bytes()).unwrap();
        let systemd = UnixDatagram::bind_addr(&address).unwrap();
        send(OsStr::new(&format!("@{name}")), "WATCHDOG=1").unwrap();
        let mut heard = [0; 64];
        let length = systemd.recv(&mut heard).unwrap();
        assert_eq!(&heard[..length], b"WATCHDOG=1");
    }

    #[test]
    fn until_beat_tracks_remaining_time_until_next_heartbeat() {
        let heart = Heart {
            socket: Some(OsString::from("@unused")),
            every: Some(Duration::from_secs(10)),
            last: Instant::now().checked_sub(Duration::from_secs(6)).unwrap(),
        };
        let remaining = heart.until_beat().expect("watchdog active");
        assert!(remaining <= Duration::from_secs(4));
        assert!(remaining >= Duration::from_secs(2));
    }
}
