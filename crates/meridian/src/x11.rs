//! X11 apps, through xwayland-satellite: Meridian holds a free X11 display
//! and, once an X11 client first connects to it, starts the satellite on
//! its sockets. The satellite runs Xwayland and puts up each X11 window as
//! a window of its own. Ended, it is started again by the next client.

use std::{
    fs, io,
    os::{
        fd::AsRawFd,
        linux::net::SocketAddrExt,
        unix::{
            fs::PermissionsExt,
            net::{SocketAddr, UnixListener},
            process::CommandExt,
        },
    },
    path::{Path, PathBuf},
    process::Command,
};

use smithay::reexports::{
    calloop::{
        Interest, LoopHandle, Mode, PostAction, RegistrationToken, channel, generic::Generic,
    },
    wayland_server::Client,
};
use tracing::{info, warn};

use crate::state::State;

const SATELLITE: &str = "xwayland-satellite";
const SOCKETS: &str = "/tmp/.X11-unix";
/// Displays tried, from :0, before giving up.
const DISPLAYS: u32 = 64;

pub struct X11Display {
    number: u32,
    listeners: [UnixListener; 2],
    lock: PathBuf,
    socket: PathBuf,
    watching: [Option<RegistrationToken>; 2],
    ended: Option<channel::Sender<()>>,
    satellite_pid: Option<u32>,
    /// The satellite's connection, once it has made it.
    pub satellite: Option<Client>,
    active: Option<channel::Sender<Option<u32>>>,
    /// The process with the X11 window in front, as the satellite last
    /// named it: every X11 window comes through the satellite's one
    /// connection, which tells nothing of whose it is.
    pub active_pid: Option<u32>,
}

impl X11Display {
    /// The first free display, when the satellite is installed.
    pub fn open() -> Option<Self> {
        if !installed(SATELLITE) {
            info!("no {SATELLITE}, so no X11 apps");
            return None;
        }
        let taken = (0..DISPLAYS).find_map(|number| Self::take(number).ok());
        if taken.is_none() {
            warn!("no X11 display free up to :{}", DISPLAYS - 1);
        }
        taken
    }

    fn take(number: u32) -> io::Result<Self> {
        let lock = PathBuf::from(format!("/tmp/.X{number}-lock"));
        lock_display(&lock)?;
        let socket = PathBuf::from(format!("{SOCKETS}/X{number}"));
        let bound = bind(&socket).and_then(|listener| {
            let name = format!("{SOCKETS}/X{number}");
            let hidden = UnixListener::bind_addr(&SocketAddr::from_abstract_name(name)?)?;
            Ok([listener, hidden])
        });
        match bound {
            Ok(listeners) => Ok(Self {
                number,
                listeners,
                lock,
                socket,
                watching: [None, None],
                ended: None,
                satellite_pid: None,
                satellite: None,
                active: None,
                active_pid: None,
            }),
            Err(error) => {
                let _ = fs::remove_file(&socket);
                let _ = fs::remove_file(&lock);
                Err(error)
            }
        }
    }

    /// The display's name, as `DISPLAY` has it.
    pub fn name(&self) -> String {
        format!(":{}", self.number)
    }

    /// Waits for the first X11 client, as the satellite ending does again.
    pub fn watch(&mut self, handle: &LoopHandle<'static, State>) {
        let (ended, endings) = channel::channel();
        let inserted = handle.insert_source(endings, |_, (), state: &mut State| {
            let handle = state.loop_handle.clone();
            if let Some(x11) = &mut state.x11 {
                x11.satellite_pid = None;
                x11.satellite = None;
                x11.active_pid = None;
                x11.wait_for_clients(&handle);
            }
        });
        if let Err(error) = inserted {
            warn!("cannot follow {SATELLITE}: {error}");
            return;
        }
        let (active, named) = channel::channel();
        let inserted = handle.insert_source(named, |event, (), state: &mut State| {
            if let channel::Event::Msg(pid) = event
                && let Some(x11) = &mut state.x11
            {
                x11.active_pid = pid;
                state.prioritize(state.focused());
            }
        });
        match inserted {
            Ok(_) => self.active = Some(active),
            Err(error) => warn!("X11 apps are not prioritized: {error}"),
        }
        self.ended = Some(ended);
        self.wait_for_clients(handle);
    }

    fn wait_for_clients(&mut self, handle: &LoopHandle<'static, State>) {
        for (index, listener) in self.listeners.iter().enumerate() {
            let source = match listener.try_clone() {
                Ok(listener) => Generic::new(listener, Interest::READ, Mode::Level),
                Err(error) => {
                    warn!("cannot wait for X11 clients: {error}");
                    continue;
                }
            };
            let inserted = handle.insert_source(source, move |_, _, state: &mut State| {
                let handle = state.loop_handle.clone();
                if let Some(x11) = &mut state.x11 {
                    x11.watching[index] = None;
                    if let Some(other) = x11.watching[1 - index].take() {
                        handle.remove(other);
                    }
                    x11.start_satellite(&state.environment);
                }
                Ok(PostAction::Remove)
            });
            match inserted {
                Ok(token) => self.watching[index] = Some(token),
                Err(error) => warn!("cannot wait for X11 clients: {error}"),
            }
        }
    }

    fn start_satellite(&mut self, environment: &[(std::ffi::OsString, std::ffi::OsString)]) {
        let fds = self.listeners.each_ref().map(AsRawFd::as_raw_fd);
        let mut command = Command::new(SATELLITE);
        command.arg(self.name());
        for fd in fds {
            command.arg("-listenfd").arg(fd.to_string());
        }
        command.envs(environment.iter().map(|(name, value)| (name, value)));
        // SAFETY: only fcntl runs between fork and exec, which is safe
        // there.
        unsafe {
            command.pre_exec(move || {
                for fd in fds {
                    let fd = rustix::fd::BorrowedFd::borrow_raw(fd);
                    rustix::io::fcntl_setfd(fd, rustix::io::FdFlags::empty())?;
                }
                Ok(())
            });
        }
        let ended = self.ended.clone();
        match command.spawn() {
            Ok(mut child) => {
                info!("started {SATELLITE} for X11 apps on {}", self.name());
                self.satellite_pid = Some(child.id());
                std::thread::spawn(move || {
                    match child.wait() {
                        Ok(status) if !status.success() => warn!("{SATELLITE} ended: {status}"),
                        Ok(_) => {}
                        Err(error) => warn!("{SATELLITE} was lost: {error}"),
                    }
                    if let Some(ended) = ended {
                        let _ = ended.send(());
                    }
                });
            }
            Err(error) => warn!("cannot start {SATELLITE}: {error}"),
        }
    }
}

impl X11Display {
    /// Keeps `client` as the satellite's connection when it is the
    /// satellite's, as `pid` tells.
    pub fn connected(&mut self, client: &Client, pid: i32) {
        if self
            .satellite_pid
            .is_some_and(|satellite| i32::try_from(satellite) == Ok(pid))
        {
            self.satellite = Some(client.clone());
            self.follow_active();
        }
    }

    fn follow_active(&self) {
        let Some(told) = self.active.clone() else {
            return;
        };
        let name = self.name();
        let followed = std::thread::Builder::new()
            .name("x11-active".to_owned())
            .spawn(move || {
                // Ends with the X server, as the satellite ending takes it.
                if let Err(error) = follow(&name, &told) {
                    info!("stopped following the X11 window in front: {error}");
                }
            });
        if let Err(error) = followed {
            warn!("X11 apps are not prioritized: {error}");
        }
    }
}

fn follow(
    name: &str,
    told: &channel::Sender<Option<u32>>,
) -> Result<(), Box<dyn std::error::Error>> {
    use x11rb::{
        connection::Connection,
        protocol::{
            Event,
            xproto::{ChangeWindowAttributesAux, ConnectionExt, EventMask},
        },
    };
    let (connection, screen) = x11rb::connect(Some(name))?;
    let root = connection.setup().roots[screen].root;
    let active = connection
        .intern_atom(false, b"_NET_ACTIVE_WINDOW")?
        .reply()?
        .atom;
    let watched = ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE);
    connection
        .change_window_attributes(root, &watched)?
        .check()?;
    loop {
        if told.send(active_pid(&connection, root, active)).is_err() {
            return Ok(());
        }
        while !matches!(
            connection.wait_for_event()?,
            Event::PropertyNotify(changed) if changed.atom == active
        ) {}
    }
}

fn active_pid(
    connection: &x11rb::rust_connection::RustConnection,
    root: u32,
    active: u32,
) -> Option<u32> {
    use x11rb::protocol::{
        res::{ClientIdMask, ClientIdSpec, ConnectionExt as _},
        xproto::{AtomEnum, ConnectionExt as _},
    };
    let window = connection
        .get_property(false, root, active, AtomEnum::WINDOW, 0, 1)
        .ok()?
        .reply()
        .ok()?
        .value32()?
        .next()
        .filter(|&window| window != 0)?;
    let spec = ClientIdSpec {
        client: window,
        mask: ClientIdMask::LOCAL_CLIENT_PID,
    };
    let ids = connection
        .res_query_client_ids(&[spec])
        .ok()?
        .reply()
        .ok()?;
    ids.ids.first()?.value.first().copied()
}

impl Drop for X11Display {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.socket);
        let _ = fs::remove_file(&self.lock);
    }
}

fn installed(program: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|path| {
        std::env::split_paths(&path).any(|directory| directory.join(program).is_file())
    })
}

fn lock_display(lock: &Path) -> io::Result<()> {
    let written = |lock: &Path| {
        fs::File::create_new(lock).and_then(|mut file| {
            io::Write::write_all(
                &mut file,
                format!("{:>10}\n", std::process::id()).as_bytes(),
            )
        })
    };
    match written(lock) {
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            let holder = fs::read_to_string(lock)?;
            let running = holder
                .trim()
                .parse::<u32>()
                .is_ok_and(|pid| Path::new(&format!("/proc/{pid}")).exists());
            if running {
                return Err(error);
            }
            fs::remove_file(lock)?;
            written(lock)
        }
        other => other,
    }
}

fn bind(socket: &Path) -> io::Result<UnixListener> {
    if !Path::new(SOCKETS).is_dir() {
        fs::create_dir_all(SOCKETS)?;
        fs::set_permissions(SOCKETS, fs::Permissions::from_mode(0o1777))?;
    }
    // Left by a display whose lock is gone.
    let _ = fs::remove_file(socket);
    UnixListener::bind(socket)
}
