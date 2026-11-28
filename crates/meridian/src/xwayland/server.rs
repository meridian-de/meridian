//! The Xwayland server: a display of its own, the sockets X11 clients find
//! it by, and its process, started as a Wayland client of Meridian's and
//! with a connection for its window manager.

use std::{
    fs,
    io::{self, Read, Write},
    os::{
        fd::{AsFd, AsRawFd, OwnedFd},
        unix::{fs::OpenOptionsExt, net::UnixStream, process::CommandExt},
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::Duration,
};

use rustix::{
    fs::Mode,
    io::{Errno, FdFlags},
    net::{AddressFamily, SocketAddrUnix, SocketFlags, SocketType},
    pipe::PipeFlags,
    rand::GetRandomFlags,
};
use tracing::warn;

/// Where X11 clients look for a display's socket.
pub const SOCKETS: &str = "/tmp/.X11-unix";
const DISPLAYS: u32 = 33;
/// How long Xwayland runs on after its last client left, for one starting
/// just after another ended not to wait for it again.
pub const IDLE: Duration = Duration::from_secs(10);
const COOKIE_NAME: &[u8] = b"MIT-MAGIC-COOKIE-1";
const COOKIE_LEN: usize = 16;
const FAMILY_LOCAL: u16 = 256;
const FAMILY_WILD: u16 = 65535;

/// A display taken: its lock file, which says whose it is, and its socket
/// in the file system, both removed with it.
#[derive(Debug)]
pub struct Display {
    pub number: u32,
}

impl Display {
    /// Takes display `number`, or the first free one, with its sockets: in
    /// the file system and in the abstract namespace.
    pub fn take(number: Option<u32>) -> io::Result<(Self, Vec<OwnedFd>)> {
        make_sockets_directory()?;
        let numbers = match number {
            Some(number) => number..number + 1,
            None => 0..DISPLAYS,
        };
        for number in numbers {
            let Some(display) = Self::lock(number)? else {
                continue;
            };
            match listen(number) {
                Ok(sockets) => return Ok((display, sockets)),
                Err(error) => warn!("X11 display :{number} has no sockets: {error}"),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AddrInUse,
            "no X11 display is free",
        ))
    }

    fn lock(number: u32) -> io::Result<Option<Self>> {
        let path = lock_path(number);
        for _ in 0..2 {
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(mut file) => {
                    // Ten digits and a newline, as X servers write it.
                    let pid = rustix::process::getpid().as_raw_nonzero();
                    if let Err(error) = writeln!(file, "{pid:>10}") {
                        let _ = fs::remove_file(&path);
                        return Err(error);
                    }
                    return Ok(Some(Self { number }));
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    if holder_runs(&path) {
                        return Ok(None);
                    }
                    let _ = fs::remove_file(&path);
                }
                Err(error) => return Err(error),
            }
        }
        Ok(None)
    }

    /// The display's name, as `DISPLAY` has it.
    pub fn name(&self) -> String {
        format!(":{}", self.number)
    }
}

impl Drop for Display {
    fn drop(&mut self) {
        let _ = fs::remove_file(socket_path(self.number));
        let _ = fs::remove_file(lock_path(self.number));
    }
}

/// A display's cookie, in an Xauthority file only its user may read, which
/// X11 clients find by `XAUTHORITY`. Xwayland lets in no one without it,
/// so neither another user nor a sandboxed app that reaches its sockets
/// gets at the session's X11 windows. Removed with it.
#[derive(Debug)]
pub struct Authority {
    path: PathBuf,
}

impl Authority {
    /// A new cookie for display `number`, written into `directory`.
    pub fn write(directory: &Path, number: u32) -> io::Result<Self> {
        let mut cookie = [0; COOKIE_LEN];
        let filled = rustix::rand::getrandom(&mut cookie, GetRandomFlags::empty())?;
        if filled != COOKIE_LEN {
            return Err(io::Error::other("too few random bytes for a cookie"));
        }
        let host = rustix::system::uname();
        let number_text = number.to_string();
        let mut file = Vec::new();
        // The host by its name, and by any, for a name changed later.
        for (family, address) in [
            (FAMILY_LOCAL, host.nodename().to_bytes()),
            (FAMILY_WILD, &[][..]),
        ] {
            file.extend(family.to_be_bytes());
            for field in [address, number_text.as_bytes(), COOKIE_NAME, &cookie] {
                let len = u16::try_from(field.len())
                    .map_err(|_| io::Error::other("an Xauthority field is too long"))?;
                file.extend(len.to_be_bytes());
                file.extend(field);
            }
        }
        fs::create_dir_all(directory)?;
        let path = directory.join(format!("Xauthority-{number}"));
        let _ = fs::remove_file(&path);
        let mut written = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)?;
        let authority = Self { path };
        written.write_all(&file)?;
        Ok(authority)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Authority {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn lock_path(number: u32) -> PathBuf {
    PathBuf::from(format!("/tmp/.X{number}-lock"))
}

fn socket_path(number: u32) -> PathBuf {
    Path::new(SOCKETS).join(format!("X{number}"))
}

fn holder_runs(path: &Path) -> bool {
    let mut written = String::new();
    let read = fs::File::open(path).and_then(|mut file| file.read_to_string(&mut written));
    let pid = read
        .ok()
        .and_then(|_| written.trim().parse::<i32>().ok())
        .and_then(rustix::process::Pid::from_raw);
    // Treats an unreadable lock file as held (fails closed).
    pid.is_none_or(|pid| rustix::process::test_kill_process(pid) != Err(Errno::SRCH))
}

fn make_sockets_directory() -> io::Result<()> {
    if !Path::new(SOCKETS).is_dir() {
        fs::create_dir_all(SOCKETS)?;
        rustix::fs::chmod(SOCKETS, Mode::from_raw_mode(0o1777))?;
    }
    Ok(())
}

fn listen(number: u32) -> rustix::io::Result<Vec<OwnedFd>> {
    let path = socket_path(number);
    let _ = fs::remove_file(&path);
    let name = path.to_string_lossy().into_owned();
    let addresses = [
        SocketAddrUnix::new(name.as_bytes())?,
        SocketAddrUnix::new_abstract_name(name.as_bytes())?,
    ];
    addresses
        .iter()
        .map(|address| {
            let socket = rustix::net::socket_with(
                AddressFamily::UNIX,
                SocketType::STREAM,
                SocketFlags::CLOEXEC,
                None,
            )?;
            rustix::net::bind(&socket, address)?;
            rustix::net::listen(&socket, 1)?;
            Ok(socket)
        })
        .collect()
}

/// A running Xwayland. It ends by itself [`IDLE`] after its last client.
pub struct Server {
    child: Option<Child>,
    ready: Option<OwnedFd>,
    wm: Option<UnixStream>,
}

/// What the server's readiness pipe said.
pub enum Readiness {
    Waiting,
    /// It takes clients now; the window manager's connection to it.
    Ready(UnixStream),
    Failed,
}

impl Server {
    /// Starts Xwayland on `display`, listening on its `sockets`, and hands
    /// back its Wayland connection for Meridian to take as a client. A
    /// client waiting on the sockets is taken once the window manager runs.
    #[expect(
        unsafe_code,
        reason = "the descriptors Xwayland inherits are made so between fork and exec"
    )]
    pub fn start(
        display: &Display,
        sockets: &[OwnedFd],
        authority: &Authority,
    ) -> io::Result<(Self, UnixStream)> {
        let (wm_theirs, wm_ours) = UnixStream::pair()?;
        let (wayland_theirs, wayland_ours) = UnixStream::pair()?;
        let (ready, ready_theirs) =
            rustix::pipe::pipe_with(PipeFlags::CLOEXEC | PipeFlags::NONBLOCK)?;
        let mut command = Command::new("Xwayland");
        command
            .arg(display.name())
            .arg("-rootless")
            .arg("-terminate")
            .arg(IDLE.as_secs().to_string())
            .arg("-wm")
            .arg(wm_theirs.as_raw_fd().to_string())
            .arg("-displayfd")
            .arg(ready_theirs.as_raw_fd().to_string())
            .arg("-auth")
            .arg(authority.path());
        for socket in sockets {
            command.arg("-listenfd").arg(socket.as_raw_fd().to_string());
        }
        command
            .env_clear()
            .envs(
                std::env::vars_os().filter(|(name, _)| name == "PATH" || name == "XDG_RUNTIME_DIR"),
            )
            .env("WAYLAND_SOCKET", wayland_theirs.as_raw_fd().to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let inherited: Vec<i32> = [
            wm_theirs.as_raw_fd(),
            wayland_theirs.as_raw_fd(),
            ready_theirs.as_raw_fd(),
        ]
        .into_iter()
        .chain(sockets.iter().map(AsRawFd::as_raw_fd))
        .collect();
        // SAFETY: between fork and exec only the flags of descriptors that
        // stay open in the child are changed, with no allocation.
        unsafe {
            command.pre_exec(move || {
                for &fd in &inherited {
                    let fd = std::os::fd::BorrowedFd::borrow_raw(fd);
                    rustix::io::fcntl_setfd(fd, FdFlags::empty())?;
                }
                Ok(())
            });
        }
        let child = command.spawn()?;
        Ok((
            Self {
                child: Some(child),
                ready: Some(ready),
                wm: Some(wm_ours),
            },
            wayland_ours,
        ))
    }

    /// The pipe to watch for readiness.
    pub fn ready_fd(&self) -> Option<std::os::fd::BorrowedFd<'_>> {
        self.ready.as_ref().map(AsFd::as_fd)
    }

    /// Reads what the server wrote to its readiness pipe: a newline ends
    /// its display's number once it takes clients, and the pipe closing
    /// before means it ended.
    pub fn readiness(&mut self) -> Readiness {
        let Some(ready) = &self.ready else {
            return Readiness::Waiting;
        };
        let mut read = [0; 16];
        loop {
            match rustix::io::read(ready, &mut read) {
                Ok(0) => {
                    self.ready = None;
                    return Readiness::Failed;
                }
                Ok(length) if read[..length].contains(&b'\n') => {
                    self.ready = None;
                    return self.wm.take().map_or(Readiness::Failed, Readiness::Ready);
                }
                Ok(_) | Err(Errno::INTR) => {}
                Err(Errno::AGAIN) => return Readiness::Waiting,
                Err(_) => {
                    self.ready = None;
                    return Readiness::Failed;
                }
            }
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let pid = rustix::process::Pid::from_child(&child);
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
            let waited = std::thread::Builder::new()
                .name("xwayland-reaper".to_owned())
                .spawn(move || {
                    let _ = child.wait();
                });
            if let Err(error) = waited {
                warn!("Xwayland is not waited for: {error}");
            }
        }
    }
}
