use std::{
    io::{self, BufRead, BufReader, Read},
    os::fd::AsRawFd,
    process::{Child, Command, ExitStatus, Output, Stdio},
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
        let child = match compositor {
            Some(compositor) => spawn_with_connection(&mut command, compositor),
            None => command.spawn(),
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

    /// Runs `command` as a client of `compositor` until it exits.
    pub fn run(mut command: Command, compositor: &Compositor) -> Output {
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let child = spawn_with_connection(&mut command, compositor);
        child
            .and_then(Child::wait_with_output)
            .unwrap_or_else(|error| panic!("{command:?} does not run: {error}"))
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

    /// Runs `during` while it is stopped, so that it hears at once all
    /// that happened meanwhile.
    pub fn while_stopped<R>(&self, during: impl FnOnce() -> R) -> R {
        let pid = rustix::process::Pid::from_child(&self.process.0);
        rustix::process::kill_process(pid, rustix::process::Signal::STOP).expect("the signal sent");
        let _resume = Resume(pid);
        wait_until_stopped(pid);
        during()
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

struct Resume(rustix::process::Pid);

impl Drop for Resume {
    fn drop(&mut self) {
        let _ = rustix::process::kill_process(self.0, rustix::process::Signal::CONT);
    }
}

fn wait_until_stopped(pid: rustix::process::Pid) {
    loop {
        match rustix::process::waitpid(Some(pid), rustix::process::WaitOptions::UNTRACED) {
            Ok(Some((_, status))) => {
                assert!(status.stopped(), "client exited instead of stopping");
                return;
            }
            Ok(None) => unreachable!("blocking waitpid returned None"),
            Err(rustix::io::Errno::INTR) => {}
            Err(error) => panic!("waiting for client to stop failed: {error}"),
        }
    }
}

fn spawn_with_connection(command: &mut Command, compositor: &Compositor) -> io::Result<Child> {
    let connection = compositor.connect();
    let handing_down = HANDING_DOWN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    fcntl_setfd(&connection, FdFlags::empty()).expect("the connection handed down");
    let child = command
        .env("WAYLAND_SOCKET", connection.as_raw_fd().to_string())
        .spawn();
    // Closed before another thread can start a child that would inherit it.
    drop(connection);
    drop(handing_down);
    child
}

#[cfg(test)]
mod tests {
    use std::panic::{AssertUnwindSafe, catch_unwind};

    use super::*;

    fn proc_state(pid: u32) -> char {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).expect("read proc stat");
        let after_comm = stat.rsplit_once(") ").expect("comm delimiter").1;
        after_comm.chars().next().expect("process state")
    }

    #[test]
    fn while_stopped_waits_for_child_stop_and_resumes_on_panic() {
        let mut command = Command::new("sh");
        command.args(["-c", "echo ready; while :; do :; done"]);
        let client = Client::start(command, None);
        client.wait_for("ready");
        let pid = client.id();

        for round in 0..50 {
            let state = client.while_stopped(|| proc_state(pid));
            assert_eq!(state, 'T', "round {round}: child was not stopped yet");
        }

        let panicked = catch_unwind(AssertUnwindSafe(|| {
            client.while_stopped(|| panic!("stop guard check"));
        }));
        assert!(panicked.is_err());
        wait_until("child resumed after panic", || proc_state(pid) != 'T');
    }
}
