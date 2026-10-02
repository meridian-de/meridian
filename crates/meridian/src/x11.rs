//! X11 apps, through xwayland-satellite: Meridian holds a free X11 display
//! and, once an X11 client first connects to it, starts the satellite on
//! its sockets. The satellite runs Xwayland and puts up each X11 window as
//! a window of its own. Ended, it is started again by the next client.

use std::{
    fs, io,
    os::{
        fd::OwnedFd,
        linux::net::SocketAddrExt,
        unix::{
            fs::PermissionsExt,
            net::{SocketAddr, UnixListener},
        },
    },
    path::{Path, PathBuf},
    sync::Arc,
};

use smithay::reexports::{
    calloop::{
        Interest, LoopHandle, Mode, PostAction, RegistrationToken, channel, generic::Generic,
    },
    wayland_server::Client,
};
use tracing::{info, warn};

use crate::{
    control::Image,
    spawner::{self, Program, Spawner},
    state::State,
};

const SATELLITE: &str = "xwayland-satellite";
const SOCKETS: &str = "/tmp/.X11-unix";
/// Displays tried, from :0, before giving up.
const DISPLAYS: u32 = 64;
/// The largest of the icons an X11 window sets that is taken.
const LARGEST_ICON: u32 = 256;

/// The icon an X11 window set itself, as Wine gives a program's windows
/// the one in its executable, which the satellite does not pass on.
#[derive(Debug, Clone)]
pub struct ProgramIcon {
    /// The class of its `WM_CLASS`, which the satellite makes its app ID.
    pub class: String,
    pub title: String,
    /// Premultiplied.
    pub image: Arc<Image>,
}

enum Heard {
    Active(Option<u32>),
    Icons(Vec<ProgramIcon>),
}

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
    active: Option<channel::Sender<Heard>>,
    /// The process with the X11 window in front, as the satellite last
    /// named it: every X11 window comes through the satellite's one
    /// connection, which tells nothing of whose it is.
    pub active_pid: Option<u32>,
    pub icons: Vec<ProgramIcon>,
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
                icons: Vec::new(),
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
                x11.icons.clear();
                x11.wait_for_clients(&handle);
            }
        });
        if let Err(error) = inserted {
            warn!("cannot follow {SATELLITE}: {error}");
            return;
        }
        let (active, named) = channel::channel();
        let inserted = handle.insert_source(named, |event, (), state: &mut State| {
            let (channel::Event::Msg(heard), Some(x11)) = (event, &mut state.x11) else {
                return;
            };
            match heard {
                Heard::Active(pid) => {
                    x11.active_pid = pid;
                    state.prioritize(state.focused());
                }
                Heard::Icons(icons) => x11.icons = icons,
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
                    x11.start_satellite(state.spawner.as_ref(), &state.environment);
                }
                Ok(PostAction::Remove)
            });
            match inserted {
                Ok(token) => self.watching[index] = Some(token),
                Err(error) => warn!("cannot wait for X11 clients: {error}"),
            }
        }
    }

    fn start_satellite(
        &mut self,
        spawner: Option<&Spawner>,
        environment: &[(std::ffi::OsString, std::ffi::OsString)],
    ) {
        let fds = match self
            .listeners
            .iter()
            .map(|listener| listener.try_clone().map(OwnedFd::from))
            .collect::<io::Result<Vec<_>>>()
        {
            Ok(fds) => fds,
            Err(error) => {
                warn!("cannot start {SATELLITE}: {error}");
                return;
            }
        };
        // Handed the sockets from 3 on.
        let mut args = vec![self.name().into()];
        for fd in 3..3 + fds.len() {
            args.extend(["-listenfd".into(), fd.to_string().into()]);
        }
        let program = Program {
            program: SATELLITE.into(),
            args,
            environment: environment.to_vec(),
            fds,
        };
        let ended = self.ended.clone();
        match spawner::run(spawner, program) {
            Ok(started) => {
                info!("started {SATELLITE} for X11 apps on {}", self.name());
                self.satellite_pid = Some(started.pid);
                std::thread::spawn(move || {
                    started.wait();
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

#[derive(Debug, thiserror::Error)]
enum FollowError {
    #[error(transparent)]
    Connect(#[from] x11rb::errors::ConnectError),
    #[error(transparent)]
    Connection(#[from] x11rb::errors::ConnectionError),
    #[error(transparent)]
    Reply(#[from] x11rb::errors::ReplyError),
}

fn follow(name: &str, told: &channel::Sender<Heard>) -> Result<(), FollowError> {
    use x11rb::{
        connection::Connection,
        protocol::{
            Event,
            xproto::{AtomEnum, ChangeWindowAttributesAux, ConnectionExt, EventMask},
        },
    };
    let (connection, screen) = x11rb::connect(Some(name))?;
    let root = connection.setup().roots[screen].root;
    let atom = |name: &[u8]| -> Result<u32, FollowError> {
        Ok(connection.intern_atom(false, name)?.reply()?.atom)
    };
    let atoms = Atoms {
        active: atom(b"_NET_ACTIVE_WINDOW")?,
        icon: atom(b"_NET_WM_ICON")?,
        name: atom(b"_NET_WM_NAME")?,
        utf8: atom(b"UTF8_STRING")?,
    };
    // Windows coming and going are heard of too, beside the satellite,
    // which as the window manager is the one to place them.
    let watched = ChangeWindowAttributesAux::new()
        .event_mask(EventMask::PROPERTY_CHANGE | EventMask::SUBSTRUCTURE_NOTIFY);
    connection
        .change_window_attributes(root, &watched)?
        .check()?;
    let (mut active, mut icons) = (true, true);
    loop {
        if active
            && told
                .send(Heard::Active(active_pid(&connection, root, atoms.active)))
                .is_err()
        {
            return Ok(());
        }
        if icons
            && told
                .send(Heard::Icons(program_icons(&connection, root, &atoms)))
                .is_err()
        {
            return Ok(());
        }
        (active, icons) = (false, false);
        while !(active || icons) {
            match connection.wait_for_event()? {
                Event::PropertyNotify(changed) => {
                    active = changed.atom == atoms.active;
                    icons = [
                        atoms.icon,
                        atoms.name,
                        AtomEnum::WM_NAME.into(),
                        AtomEnum::WM_CLASS.into(),
                    ]
                    .contains(&changed.atom);
                }
                Event::MapNotify(_) | Event::UnmapNotify(_) | Event::DestroyNotify(_) => {
                    icons = true;
                }
                _ => {}
            }
        }
    }
}

struct Atoms {
    active: u32,
    icon: u32,
    name: u32,
    utf8: u32,
}

fn program_icons(
    connection: &x11rb::rust_connection::RustConnection,
    root: u32,
    atoms: &Atoms,
) -> Vec<ProgramIcon> {
    use x11rb::protocol::xproto::{
        AtomEnum, ChangeWindowAttributesAux, ConnectionExt, EventMask, MapState,
    };
    let property = |window: u32, property: u32, kind: u32, longest: u32| {
        connection
            .get_property(false, window, property, kind, 0, longest)
            .ok()?
            .reply()
            .ok()
    };
    let Some(tree) = connection
        .query_tree(root)
        .ok()
        .and_then(|tree| tree.reply().ok())
    else {
        return Vec::new();
    };
    let shown = |window: u32| {
        connection
            .get_window_attributes(window)
            .ok()
            .and_then(|attributes| attributes.reply().ok())
            .is_some_and(|attributes| attributes.map_state == MapState::VIEWABLE)
    };
    let watched = ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE);
    tree.children
        .into_iter()
        .filter(|&window| shown(window))
        .filter_map(|window| {
            let _ = connection.change_window_attributes(window, &watched);
            let icon = property(window, atoms.icon, AtomEnum::CARDINAL.into(), u32::MAX / 4)?;
            let image = largest_icon(&icon.value32()?.collect::<Vec<u32>>())?;
            let class = property(
                window,
                AtomEnum::WM_CLASS.into(),
                AtomEnum::STRING.into(),
                1024,
            )
            .and_then(|class| {
                // The instance, then the class, each ended by a nul.
                let mut parts = class.value.split(|&byte| byte == 0);
                parts
                    .nth(1)
                    .map(|class| String::from_utf8_lossy(class).into_owned())
            })
            .unwrap_or_default();
            let title = property(window, atoms.name, atoms.utf8, 1024)
                .filter(|name| !name.value.is_empty())
                .or_else(|| {
                    property(
                        window,
                        AtomEnum::WM_NAME.into(),
                        AtomEnum::STRING.into(),
                        1024,
                    )
                })
                .map(|name| String::from_utf8_lossy(&name.value).into_owned())
                .unwrap_or_default();
            Some(ProgramIcon {
                class,
                title,
                image: Arc::new(image),
            })
        })
        .collect()
}

fn largest_icon(numbers: &[u32]) -> Option<Image> {
    let mut icons = Vec::new();
    let mut rest = numbers;
    while let [width, height, after @ ..] = rest {
        let count = usize::try_from(width.checked_mul(*height)?).ok()?;
        let pixels = after.get(..count)?;
        icons.push((*width, *height, pixels));
        rest = &after[count..];
    }
    let (width, height, pixels) = icons
        .into_iter()
        .filter(|&(width, height, _)| width > 0 && width <= LARGEST_ICON && height <= LARGEST_ICON)
        .max_by_key(|&(width, height, _)| width * height)?;
    let pixels = pixels
        .iter()
        .flat_map(|&argb| {
            let [alpha, red, green, blue] = argb.to_be_bytes();
            let times = |channel: u8| (u16::from(channel) * u16::from(alpha) / 255) as u8;
            [times(red), times(green), times(blue), alpha]
        })
        .collect();
    Some(Image {
        width,
        height,
        pixels,
    })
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
