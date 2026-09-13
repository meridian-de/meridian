use std::{
    io::{BufRead, BufReader, Read},
    os::fd::AsRawFd,
    process::{Command, ExitStatus, Stdio},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use rustix::io::{FdFlags, fcntl_setfd};

use crate::{Compositor, Killed, PATIENCE, wait_until};

/// Held while a connection is handed down, so no other child started
/// meanwhile inherits it.
static HANDING_DOWN: Mutex<()> = Mutex::new(());

/// A program under test, with a connection to the compositor of its own.
/// What it prints is kept, to be waited for.
pub struct Client {
    process: Killed,
    heard: Arc<Mutex<Vec<String>>>,
}

impl Client {
    /// Starts `command`, as a Wayland client of `compositor` when given one.
    pub fn start(mut command: Command, compositor: Option<&Compositor>) -> Self {
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let child = if let Some(compositor) = compositor {
            let connection = compositor.connect();
            let handing_down = HANDING_DOWN
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            // Handed down to the child, which takes it as its connection.
            fcntl_setfd(&connection, FdFlags::empty()).expect("the connection handed down");
            let child = command
                .env("WAYLAND_SOCKET", connection.as_raw_fd().to_string())
                .spawn();
            drop(connection);
            drop(handing_down);
            child
        } else {
            command.spawn()
        };
        let mut child = child.unwrap_or_else(|error| panic!("{command:?} does not run: {error}"));
        let heard = Arc::new(Mutex::new(Vec::new()));
        for output in [
            child
                .stdout
                .take()
                .map(|out| Box::new(out) as Box<dyn Read + Send>),
            child
                .stderr
                .take()
                .map(|err| Box::new(err) as Box<dyn Read + Send>),
        ]
        .into_iter()
        .flatten()
        {
            let heard = Arc::clone(&heard);
            thread::spawn(move || {
                for line in BufReader::new(output).lines().map_while(Result::ok) {
                    heard.lock().expect("the lines heard").push(line);
                }
            });
        }
        Self {
            process: Killed(child),
            heard,
        }
    }

    pub fn id(&self) -> u32 {
        self.process.0.id()
    }

    /// What it printed so far, a line each.
    pub fn heard(&self) -> Vec<String> {
        self.heard.lock().expect("the lines heard").clone()
    }

    /// Waits until it printed a line containing `text`.
    #[track_caller]
    pub fn wait_for(&self, text: &str) {
        wait_until(&format!("a line with {text:?}"), || {
            self.heard().iter().any(|line| line.contains(text))
        });
    }

    /// Waits for it to exit on its own.
    #[track_caller]
    pub fn wait(&mut self) -> ExitStatus {
        let deadline = Instant::now() + PATIENCE;
        loop {
            if let Some(status) = self.process.0.try_wait().expect("its status") {
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "still running; it said {:?}",
                self.heard()
            );
            thread::sleep(Duration::from_millis(50));
        }
    }

    /// Whether it is still running.
    pub fn running(&mut self) -> bool {
        self.process.0.try_wait().expect("its status").is_none()
    }

    /// Asks it to stop, as the session would.
    pub fn terminate(&mut self) -> ExitStatus {
        rustix::process::kill_process(
            rustix::process::Pid::from_child(&self.process.0),
            rustix::process::Signal::TERM,
        )
        .expect("the signal sent");
        self.wait()
    }
}
