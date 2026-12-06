//! What Meridian runs, started by a process of its own. The loop's realtime
//! priority comes with a limit on how long it may run without sleeping
//! (`RLIMIT_RTTIME`), which is the whole process's, which what it starts
//! inherits, and which only privileges raise again. The spawner is started
//! before the limit is set, so what it starts has none; only once it is
//! gone does Meridian start programs itself, which then have the limit.
//!
//! Meridian keeps open as many files as it may, as every app's connection
//! and every buffer it hands over is one, and the usual limit of 1024 runs
//! out with many windows open. What it runs keeps the limit the session
//! started with: some programs still wait on files with `select`, which
//! goes no further than 1024.

use std::{
    cell::Cell,
    ffi::OsString,
    io::{self, IoSlice, IoSliceMut},
    mem::MaybeUninit,
    os::{
        fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd},
        unix::process::CommandExt,
    },
    path::Path,
    process::{Command, ExitCode, ExitStatus, Stdio},
    sync::{OnceLock, mpsc},
    thread,
    time::Duration,
};

use rustix::{
    event::{PollFd, PollFlags},
    net::{
        AddressFamily, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags,
        SendAncillaryBuffer, SendAncillaryMessage, SendFlags, SocketFlags, SocketType,
    },
    process::{Pid, PidfdFlags, Resource, Rlimit},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tracing::warn;

const FDS: usize = 8;
/// The longest a message may be.
const LONGEST: usize = 1 << 20;
/// How long starting a program may take before Meridian starts it itself.
const PATIENCE: Duration = Duration::from_secs(2);

static OPEN_FILES: OnceLock<Rlimit> = OnceLock::new();

/// Raises the limit on files Meridian may keep open as far as it goes; once
/// the spawner is started, which keeps the limit it was started with.
pub fn raise_open_files() {
    let limit = rustix::process::getrlimit(Resource::Nofile);
    if limit.current == limit.maximum {
        return;
    }
    let raised = Rlimit {
        current: limit.maximum,
        ..limit
    };
    match rustix::process::setrlimit(Resource::Nofile, raised) {
        Ok(()) => {
            OPEN_FILES.get_or_init(|| limit);
        }
        Err(error) => warn!("open files stay limited to {:?}: {error}", limit.current),
    }
}

/// A program to run, with the environment set on top of the running
/// process's own, and descriptors it is handed from 3 on, in order.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Program {
    pub program: OsString,
    pub args: Vec<OsString>,
    pub environment: Vec<(OsString, OsString)>,
    #[serde(default)]
    pub clear_env: bool,
    #[serde(default)]
    pub null_stdio: bool,
    #[serde(skip)]
    pub fds: Vec<OwnedFd>,
}

/// A program started, which has ended once `ended` is readable.
pub struct Started {
    pub pid: u32,
    pub ended: OwnedFd,
    status: Option<mpsc::Receiver<ExitStatus>>,
}

impl Started {
    /// Waits for the program to end, and says how it did when that can be
    /// known.
    pub fn wait(&self) -> Option<ExitStatus> {
        let mut fds = [PollFd::new(&self.ended, PollFlags::IN)];
        while matches!(
            rustix::event::poll(&mut fds, None),
            Err(rustix::io::Errno::INTR)
        ) {}
        self.status.as_ref()?.recv().ok()
    }
}

#[derive(Serialize, Deserialize)]
enum Ask {
    Run(u64, Program),
    StartSession(Vec<(String, String)>),
}

#[derive(Serialize, Deserialize)]
enum Answer {
    Started(u64, u32),
    Failed(u64, String),
}

pub struct Spawner {
    socket: OwnedFd,
    lost: Cell<bool>,
    asked: Cell<u64>,
}

impl Spawner {
    /// Starts `program` (`meridian --spawner`) and returns the parent's end of
    /// its seqpacket socket, so an unprivileged launcher can hand that socket
    /// across `exec` to the privileged compositor binary.
    ///
    /// # Errors
    /// When the socket pair cannot be created or `program` cannot be spawned.
    pub fn start_fd(program: &Path) -> io::Result<OwnedFd> {
        let (ours, theirs) = rustix::net::socketpair(
            AddressFamily::UNIX,
            SocketType::SEQPACKET,
            SocketFlags::CLOEXEC,
            None,
        )?;
        rustix::net::sockopt::set_socket_timeout(
            &ours,
            rustix::net::sockopt::Timeout::Recv,
            Some(PATIENCE),
        )?;
        Command::new(program)
            .arg("--spawner")
            .stdin(Stdio::from(theirs))
            .spawn()?;
        Ok(ours)
    }

    /// Runs `program`, which is Meridian, as the spawner.
    ///
    /// # Errors
    /// When it cannot be run.
    pub fn start(program: &Path) -> io::Result<Self> {
        Ok(Self::from_socket(Self::start_fd(program)?))
    }

    /// Adopts a spawner socket descriptor inherited across `exec` from the
    /// unprivileged `meridian` launcher, re-enabling `FD_CLOEXEC`.
    ///
    /// # Errors
    /// When `fd` is invalid or its flags/timeout cannot be configured.
    #[expect(
        unsafe_code,
        reason = "adopts an inherited file descriptor passed across exec"
    )]
    pub fn from_inherited_fd(fd: i32) -> io::Result<Self> {
        if fd < 3 {
            return Err(io::Error::from(io::ErrorKind::InvalidInput));
        }
        // SAFETY: `fd` was opened by the launcher for this compositor and not
        // owned by any other handle in this process.
        let socket = unsafe { OwnedFd::from_raw_fd(fd) };
        rustix::io::fcntl_setfd(&socket, rustix::io::FdFlags::CLOEXEC)?;
        rustix::net::sockopt::set_socket_timeout(
            &socket,
            rustix::net::sockopt::Timeout::Recv,
            Some(PATIENCE),
        )?;
        Ok(Self::from_socket(socket))
    }

    fn from_socket(socket: OwnedFd) -> Self {
        Self {
            socket,
            lost: Cell::new(false),
            asked: Cell::new(0),
        }
    }

    fn run(&self, program: &Program) -> io::Result<Started> {
        if self.lost.get() {
            return Err(io::Error::other("the spawner was lost"));
        }
        let answer = self.ask(program);
        if answer.as_ref().is_err_and(|error| {
            !matches!(error.kind(), io::ErrorKind::Other | io::ErrorKind::TimedOut)
        }) {
            self.lost.set(true);
        }
        answer
    }

    fn ask(&self, program: &Program) -> io::Result<Started> {
        let run = self.asked.get() + 1;
        self.asked.set(run);
        let fds: Vec<BorrowedFd> = program.fds.iter().map(AsFd::as_fd).collect();
        send(self.socket.as_fd(), &Ask::Run(run, clone_of(program)), &fds)?;
        loop {
            let (answer, mut fds) = receive::<Answer>(self.socket.as_fd())
                .map_err(|error| {
                    if error.kind() == io::ErrorKind::WouldBlock {
                        io::Error::new(io::ErrorKind::TimedOut, "the spawner answers late")
                    } else {
                        error
                    }
                })?
                .ok_or_else(|| io::Error::from(io::ErrorKind::BrokenPipe))?;
            match (answer, fds.pop()) {
                // The answer to a run asked for before, too late.
                (Answer::Started(of, _) | Answer::Failed(of, _), _) if of != run => {}
                (Answer::Started(_, pid), Some(ended)) => {
                    return Ok(Started {
                        pid,
                        ended,
                        status: None,
                    });
                }
                (Answer::Failed(_, why), _) => return Err(io::Error::other(why)),
                (Answer::Started(..), None) => {
                    return Err(io::Error::from(io::ErrorKind::InvalidData));
                }
            }
        }
    }

    /// Has the spawner name the session and start the autostart programs.
    ///
    /// # Errors
    /// When the spawner cannot be told.
    pub fn start_session(&self, exported: &[(String, String)]) -> io::Result<()> {
        send(
            self.socket.as_fd(),
            &Ask::StartSession(exported.to_vec()),
            &[],
        )
    }
}

/// Runs `program` by the spawner, or, without one or when it fails, from
/// Meridian itself. A spawner slow to answer still runs it.
///
/// # Errors
/// When the program cannot be run, or the spawner answers late.
pub fn run(spawner: Option<&Spawner>, program: Program) -> io::Result<Started> {
    if let Some(spawner) = spawner {
        match spawner.run(&program) {
            Ok(started) => return Ok(started),
            Err(error) if error.kind() == io::ErrorKind::TimedOut => return Err(error),
            Err(error) => warn!(
                "the spawner did not run {}, so Meridian does: {error}",
                program.program.display()
            ),
        }
    }
    program.start()
}

fn clone_of(program: &Program) -> Program {
    Program {
        program: program.program.clone(),
        args: program.args.clone(),
        environment: program.environment.clone(),
        clear_env: program.clear_env,
        null_stdio: program.null_stdio,
        fds: Vec::new(),
    }
}

impl Program {
    fn start(self) -> io::Result<Started> {
        let mut command = Command::new(&self.program);
        if self.clear_env {
            command.env_clear();
        }
        if self.null_stdio {
            command
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
        }
        command
            .args(&self.args)
            .envs(self.environment.iter().map(|(name, value)| (name, value)));
        // Above where they are to go, so that none is put over another
        // before it is moved.
        let above = i32::try_from(3 + self.fds.len()).unwrap_or(i32::MAX);
        let moved = self
            .fds
            .iter()
            .map(|fd| rustix::io::fcntl_dupfd_cloexec(fd, above))
            .collect::<Result<Vec<_>, _>>()?;
        hand_over(&mut command, &moved);
        give_open_files_back(&mut command);
        let mut child = command.spawn()?;
        drop(moved);
        let pid = child.id();
        // Before the child is waited for, while its pid is still its own.
        let ended = i32::try_from(pid)
            .ok()
            .and_then(Pid::from_raw)
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))
            .and_then(|pid| Ok(rustix::process::pidfd_open(pid, PidfdFlags::empty())?));
        let name = self.program;
        let (told, status) = mpsc::channel();
        thread::spawn(move || match child.wait() {
            Ok(status) => {
                if !status.success() {
                    warn!("{} ended: {status}", name.display());
                }
                let _ = told.send(status);
            }
            Err(error) => warn!("{} was lost: {error}", name.display()),
        });
        Ok(Started {
            pid,
            ended: ended?,
            status: Some(status),
        })
    }
}

#[expect(unsafe_code, reason = "pre_exec runs between fork and exec")]
fn give_open_files_back(command: &mut Command) {
    let Some(&limit) = OPEN_FILES.get() else {
        return;
    };
    // SAFETY: only setrlimit runs between fork and exec, a system call that
    // is safe there.
    unsafe {
        command.pre_exec(move || {
            rustix::process::setrlimit(Resource::Nofile, limit).map_err(io::Error::from)
        });
    }
}

#[expect(unsafe_code, reason = "pre_exec runs between fork and exec")]
fn hand_over(command: &mut Command, moved: &[OwnedFd]) {
    if moved.is_empty() {
        return;
    }
    let mut raw: Vec<i32> = moved.iter().map(AsRawFd::as_raw_fd).collect();
    let above = i32::try_from(raw.len()).map_or(i32::MAX, |count| 3 + count);
    // SAFETY: only fcntl and dup2 run between fork and exec, which are safe
    // there, on descriptors `moved` keeps open through the spawn; nothing
    // is allocated.
    unsafe {
        command.pre_exec(move || {
            // Copied above every place first, so that no descriptor is
            // overwritten before it is moved, and none already in its place
            // keeps its close-on-exec flag. The copies close on exec.
            for fd in &mut raw {
                *fd = libc::fcntl(*fd, libc::F_DUPFD_CLOEXEC, above);
                if *fd < 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            for (to, &fd) in (3..).zip(&raw) {
                if libc::dup2(fd, to) < 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
}

/// Being the spawner, on the socket Meridian hands it as standard input,
/// until Meridian ends.
#[must_use]
pub fn serve() -> ExitCode {
    let socket = match set_up() {
        Ok(socket) => socket,
        Err(error) => {
            warn!("the spawner cannot start: {error}");
            return ExitCode::FAILURE;
        }
    };
    loop {
        match receive::<Ask>(socket.as_fd()) {
            Ok(None) => return ExitCode::SUCCESS,
            Ok(Some((Ask::Run(run, mut program), fds))) => {
                program.fds = fds;
                let sent = match program.start() {
                    Ok(started) => send(
                        socket.as_fd(),
                        &Answer::Started(run, started.pid),
                        &[started.ended.as_fd()],
                    ),
                    Err(error) => {
                        send(socket.as_fd(), &Answer::Failed(run, error.to_string()), &[])
                    }
                };
                if let Err(error) = sent {
                    warn!("the spawner cannot answer: {error}");
                }
            }
            Ok(Some((Ask::StartSession(exported), _))) => {
                thread::spawn(move || crate::session::begin(&exported));
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => {
                warn!("the spawner stops: {error}");
                return ExitCode::FAILURE;
            }
        }
    }
}

#[expect(unsafe_code, reason = "standard input is replaced under the process")]
fn set_up() -> io::Result<OwnedFd> {
    let socket = rustix::io::fcntl_dupfd_cloexec(rustix::stdio::stdin(), 3)?;
    let nothing = std::fs::File::open("/dev/null")?;
    // SAFETY: standard input is this process's to replace.
    let mut stdin = unsafe { rustix::stdio::take_stdin() };
    rustix::io::dup2(&nothing, &mut stdin)?;
    std::mem::forget(stdin);
    Ok(socket)
}

fn send(socket: BorrowedFd, message: &impl Serialize, fds: &[BorrowedFd]) -> io::Result<()> {
    let bytes = serde_json::to_vec(message)?;
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(FDS))];
    let mut control = SendAncillaryBuffer::new(&mut space);
    if !fds.is_empty() && !control.push(SendAncillaryMessage::ScmRights(fds)) {
        return Err(io::Error::other(format!(
            "{} descriptors to hand",
            fds.len()
        )));
    }
    rustix::net::sendmsg(
        socket,
        &[IoSlice::new(&bytes)],
        &mut control,
        SendFlags::empty(),
    )?;
    Ok(())
}

fn receive<T: DeserializeOwned>(socket: BorrowedFd) -> io::Result<Option<(T, Vec<OwnedFd>)>> {
    let mut buffer = vec![0; LONGEST];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(FDS))];
    let mut control = RecvAncillaryBuffer::new(&mut space);
    let received = rustix::net::recvmsg(
        socket,
        &mut [IoSliceMut::new(&mut buffer)],
        &mut control,
        RecvFlags::CMSG_CLOEXEC,
    )?;
    let fds: Vec<OwnedFd> = control
        .drain()
        .flat_map(|message| match message {
            RecvAncillaryMessage::ScmRights(fds) => fds.collect(),
            _ => Vec::new(),
        })
        .collect();
    if received.bytes == 0 {
        return Ok(None);
    }
    if received.flags.contains(ReturnFlags::TRUNC) {
        return Err(io::Error::other("a message too long"));
    }
    let message = serde_json::from_slice(&buffer[..received.bytes])?;
    Ok(Some((message, fds)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inherited_spawner_rejects_stdio_descriptors() {
        assert!(Spawner::from_inherited_fd(0).is_err());
        assert!(Spawner::from_inherited_fd(2).is_err());
    }
}
