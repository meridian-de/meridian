//! mdm, Meridian's display manager, run by root as the display-manager
//! service: the login screen on the first virtual terminal, as the
//! meridian-greeter user in a compositor of its own; the session of whoever
//! logs in on the first terminal free, shown once its compositor has taken
//! it. The login screen ends once the session is in front or its terminal
//! is left, so as not to hold memory while no one sees it, and comes up
//! again as its terminal is gone to or as a session in front ends. The
//! displays go from one compositor to the next without the console showing
//! in between, at the mode they were in.

use std::{
    env, fs, io,
    os::unix::{
        fs::PermissionsExt,
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use meridian_dm::{
    desktops_picked,
    greeter::{self, Conversation, Login, LoginError, Offer},
    pin,
    protocol::{self, Reply, SOCKET_VARIABLE, User},
    sessions::{self, Desktop},
    users, vt,
    worker::{self, Seat, Session, WorkerLogin},
};
use meridian_motion::Spring;
use zeroize::Zeroizing;

const GREETER: &str = "meridian-greeter";
const RUNTIME: &str = "/run/meridian-dm";
const GREETER_VT: u32 = 1;
const SESSION_VT: u32 = 2;
const ICONS: &str = "/var/lib/AccountsService/icons";
const DESKTOPS_PICKED: &str = "/var/lib/meridian-dm/desktops";
const PINS: &str = "/var/lib/meridian-dm/pins";
const DATA_DIRS: &str = "/usr/local/share:/usr/share";
const PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin";
const TRIES: u32 = 3;
const LASTING: Duration = Duration::from_secs(10);
/// How long the login screen takes to fade to black once told a session
/// started, on the spring its style has it on, before the session is
/// shown.
const FADING: Duration = Duration::from_millis(Spring::SMOOTH.settled_millis());

#[derive(Debug, thiserror::Error)]
enum ManageError {
    #[error("cannot find mdm: {0}")]
    Program(#[source] io::Error),
    #[error("there is no user {GREETER}")]
    NoGreeter,
    #[error("cannot make {RUNTIME}: {0}")]
    Runtime(#[source] io::Error),
    #[error("cannot listen on {}: {source}", .path.display())]
    Listen {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("cannot hand {} over: {source}", .path.display())]
    HandOver {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("cannot hear the login screen: {0}")]
    Unheard(#[source] io::Error),
    #[error("the login screen's user was refused: {0}")]
    GreeterRefused(#[source] LoginError),
    #[error("the login screen's session did not open: {0}")]
    GreeterNotOpened(#[source] LoginError),
    #[error(transparent)]
    GreeterNotStarted(LoginError),
    #[error("{0}")]
    GaveUp(&'static str),
}

#[derive(Debug, thiserror::Error)]
enum ShowError {
    #[error("the session did not start: {0}")]
    NotStarted(#[source] LoginError),
    #[error("the session of {user} ended at once: {status}")]
    Ended { user: String, status: String },
}

fn main() -> ExitCode {
    meridian_malloc::share_arenas();
    log();
    // A password passes through each of mdm's modes. Not dumpable keeps it
    // out of a core and away from tracing, and goes back to dumpable for
    // what mdm executes; a core limit of none would be inherited by every
    // session started from here.
    if let Err(error) =
        rustix::process::set_dumpable_behavior(rustix::process::DumpableBehavior::NotDumpable)
    {
        tracing::warn!("the process can be traced and dumped: {error}");
    }
    let arguments: Vec<String> = env::args().skip(1).collect();
    if arguments
        .first()
        .is_some_and(|argument| argument == "--worker")
    {
        return worker::run(&arguments[1..]);
    }
    if arguments
        .first()
        .is_some_and(|argument| argument == "--verify")
    {
        return pin::verify(&arguments[1..]);
    }
    match manage() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn log() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::builder()
                .with_default_directive(tracing_subscriber::filter::LevelFilter::WARN.into())
                .from_env_lossy(),
        )
        .with_writer(std::io::stderr)
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stderr()))
        .init();
}

fn manage() -> Result<(), ManageError> {
    let program = env::current_exe().map_err(ManageError::Program)?;
    let passwd = fs::read_to_string("/etc/passwd").unwrap_or_default();
    let greeter = users::accounts(&passwd)
        .into_iter()
        .find(|account| account.name == GREETER)
        .ok_or(ManageError::NoGreeter)?;
    let runtime = Path::new(RUNTIME);
    fs::create_dir_all(runtime).map_err(ManageError::Runtime)?;
    if let Err(error) = listen_for_pins(&program) {
        tracing::warn!("PINs do not unlock: {error}");
    }
    let socket = runtime.join("greeter");
    let command = greeter_command(&program);
    let running = Running::default();
    // Set as mdm starts, and as a session in front ends.
    let wanted = Arc::new(AtomicBool::new(true));
    let mut missed = 0;
    loop {
        // Under an existing session, the login screen stays on its own VT
        // without stealing focus from the active session.
        while !wanted.swap(false, Ordering::AcqRel)
            && !vt::active().is_ok_and(|vt| vt == GREETER_VT)
        {
            vt::wait_for_switch(Duration::from_secs(1));
        }
        let _ = fs::remove_file(&socket);
        let listener = UnixListener::bind(&socket).map_err(|source| ManageError::Listen {
            path: socket.clone(),
            source,
        })?;
        std::os::unix::fs::chown(&socket, Some(greeter.uid), Some(greeter.gid))
            .and_then(|()| fs::set_permissions(&socket, fs::Permissions::from_mode(0o600)))
            .map_err(|source| ManageError::HandOver {
                path: socket.clone(),
                source,
            })?;
        // In front before the login screen's session opens, which is then
        // the active one, and gets the displays at once.
        if let Err(error) = vt::activate(GREETER_VT) {
            tracing::warn!("cannot show the login screen: {error}");
        }
        let began = Instant::now();
        let mut login_screen = start_login_screen(&program, &command, &socket)?;
        let Some(stream) =
            reached(&listener, greeter.uid, &mut login_screen).map_err(ManageError::Unheard)?
        else {
            miss(&mut missed, &running, "the login screen does not come up")?;
            continue;
        };
        // Not kept while no one sees it: it ends as its terminal is left,
        // and comes up again as it is gone back to.
        let stream = Arc::new(stream);
        let starting = Arc::new(AtomicBool::new(false));
        let left = vt::end_when_left(GREETER_VT, &stream, &starting);
        let logged_in = serve(&stream, &starting, &program, &running, &wanted);
        // Told the session it started is in front, the login screen ends as
        // mdm goes.
        drop(stream);
        let _ = login_screen.wait();
        // One that ends on its own at once would otherwise come up again and
        // again, taking the display back and forth from the console.
        let left = left.load(Ordering::Acquire);
        if logged_in || left || began.elapsed() >= LASTING {
            missed = 0;
        } else {
            miss(&mut missed, &running, "the login screen keeps ending")?;
        }
        if !logged_in && !left {
            wanted.store(true, Ordering::Release);
        }
    }
}

fn serve(
    stream: &UnixStream,
    starting: &AtomicBool,
    program: &Path,
    running: &Running,
    wanted: &Arc<AtomicBool>,
) -> bool {
    loop {
        let started = greeter::serve(stream, &offer(), || Returning {
            login: WorkerLogin::new(
                program,
                Seat {
                    service: "meridian-login".to_owned(),
                    class: "user".to_owned(),
                    vt: Some(vt::free().unwrap_or_else(|error| {
                        tracing::warn!("no free terminal found, so tty{SESSION_VT}: {error}");
                        SESSION_VT
                    })),
                },
            )
            .with_login_screen_on(GREETER_VT),
            user: None,
            running: Arc::clone(running),
        });
        match started {
            Ok(Some(Opened::Started(session, user))) => {
                starting.store(true, Ordering::Release);
                match show(session, user, running, wanted) {
                    Ok(()) => return true,
                    Err(error) => {
                        tracing::error!("{error}");
                        // The login screen, told the session started,
                        // asks for a login again.
                        let text = error.to_string();
                        let _ = protocol::send(&mut &*stream, &Reply::Failed { text });
                        starting.store(false, Ordering::Release);
                    }
                }
            }
            Ok(Some(Opened::Back)) => return true,
            Ok(None) => return false,
            Err(error) => {
                tracing::warn!("lost the login screen: {error}");
                return false;
            }
        }
    }
}

fn listen_for_pins(program: &Path) -> Result<(), ManageError> {
    let path = Path::new(pin::SOCKET);
    let _ = fs::remove_file(path);
    let listener = UnixListener::bind(path).map_err(|source| ManageError::Listen {
        path: path.to_owned(),
        source,
    })?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o666)).map_err(|source| {
        ManageError::HandOver {
            path: path.to_owned(),
            source,
        }
    })?;
    let program = program.to_owned();
    thread::spawn(move || {
        pin::serve(
            &listener,
            &pin::Pins::new(PINS),
            person,
            |user, password| pin::password_right(&program, user, password),
        );
    });
    Ok(())
}

fn person(uid: u32) -> Option<String> {
    let passwd = fs::read_to_string("/etc/passwd").unwrap_or_default();
    let login_defs = fs::read_to_string("/etc/login.defs").unwrap_or_default();
    let ids = users::people_ids(&login_defs);
    users::accounts(&passwd)
        .into_iter()
        .find(|account| account.uid == uid && users::can_log_in(account, ids))
        .map(|account| account.name)
}

fn miss(missed: &mut u32, running: &Running, why: &'static str) -> Result<(), ManageError> {
    *missed += 1;
    if *missed >= TRIES {
        if lock(running).is_empty() {
            return Err(ManageError::GaveUp(why));
        }
        tracing::warn!("{why}, so it waits for the sessions to end");
        while !lock(running).is_empty() {
            thread::sleep(Duration::from_secs(1));
        }
    }
    thread::sleep(Duration::from_secs(2));
    Ok(())
}

type Running = Arc<Mutex<Vec<(String, u32)>>>;

fn lock(running: &Running) -> MutexGuard<'_, Vec<(String, u32)>> {
    running.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Returning {
    login: WorkerLogin,
    user: Option<String>,
    running: Running,
}

enum Opened {
    Started(Session, String),
    Back,
}

impl Login for Returning {
    type Session = Opened;

    fn authenticate(
        &mut self,
        user: &str,
        conversation: &mut dyn Conversation,
    ) -> Result<(), LoginError> {
        self.login.authenticate(user, conversation)?;
        self.user = Some(user.to_owned());
        Ok(())
    }

    fn start(&mut self, desktop: &Desktop) -> Result<Opened, LoginError> {
        let user = self.user.clone().ok_or(LoginError::NoOneLoggedIn)?;
        let theirs = lock(&self.running)
            .iter()
            .find(|(running, _)| *running == user)
            .map(|&(_, vt)| vt);
        if let Some(vt) = theirs {
            vt::activate(vt).map_err(LoginError::Back)?;
            return Ok(Opened::Back);
        }
        let session = self.login.start(desktop)?;
        if let Err(error) =
            desktops_picked::remember(Path::new(DESKTOPS_PICKED), &user, &desktop.id)
        {
            tracing::warn!("cannot keep the desktop {user} started: {error}");
        }
        Ok(Opened::Started(session, user))
    }
}

fn show(
    mut session: Session,
    user: String,
    running: &Running,
    wanted: &Arc<AtomicBool>,
) -> Result<(), ShowError> {
    let faded = Instant::now() + FADING;
    session.go().map_err(ShowError::NotStarted)?;
    let vt = session.vt().unwrap_or(SESSION_VT);
    if let Err(error) = vt::hand_over(vt, faded, || session.ended()) {
        tracing::warn!("cannot show the session: {error}");
    }
    if session.ended() {
        let _ = vt::activate(GREETER_VT);
        let status = session
            .wait()
            .map_or_else(|error| error.to_string(), |status| status.to_string());
        return Err(ShowError::Ended { user, status });
    }
    lock(running).push((user, vt));
    let running = Arc::clone(running);
    let wanted = Arc::clone(wanted);
    thread::spawn(move || {
        let _ = session.wait();
        lock(&running).retain(|&(_, on)| on != vt);
        if vt::active().is_ok_and(|active| active == vt) {
            wanted.store(true, Ordering::Release);
        }
    });
    Ok(())
}

fn greeter_command(program: &Path) -> String {
    let beside = |name: &str| quoted(&program.with_file_name(name));
    format!(
        "{} --greeter --startup {}",
        beside("meridian"),
        quote(&beside("meridian-greeter"))
    )
}

fn quoted(path: &Path) -> String {
    quote(&path.display().to_string())
}

fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

fn start_login_screen(
    program: &Path,
    command: &str,
    socket: &Path,
) -> Result<Session, ManageError> {
    let mut login = WorkerLogin::new(
        program,
        Seat {
            service: GREETER.to_owned(),
            class: "greeter".to_owned(),
            vt: Some(GREETER_VT),
        },
    );
    login
        .authenticate(GREETER, &mut Unattended)
        .map_err(ManageError::GreeterRefused)?;
    let mut session = login
        .open(
            command,
            vec![
                (SOCKET_VARIABLE.to_owned(), socket.display().to_string()),
                // The login screen opens no files, drives or trash: without
                // these, GIO starts the file daemons and volume monitors in
                // its account, and they stay for as long as it is up.
                ("GIO_USE_VFS".to_owned(), "local".to_owned()),
                ("GVFS_DISABLE_FUSE".to_owned(), "1".to_owned()),
                (
                    "GVFS_REMOTE_VOLUME_MONITOR_IGNORE".to_owned(),
                    "1".to_owned(),
                ),
            ],
        )
        .map_err(ManageError::GreeterNotOpened)?;
    session.go().map_err(ManageError::GreeterNotStarted)?;
    Ok(session)
}

fn reached(
    listener: &UnixListener,
    greeter: u32,
    login_screen: &mut Session,
) -> io::Result<Option<UnixStream>> {
    listener.set_nonblocking(true)?;
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                // The socket's mode lets only that account in, and what is
                // said on it is taken as the login screen's.
                let peer = rustix::net::sockopt::socket_peercred(&stream)?.uid.as_raw();
                if peer != greeter {
                    tracing::warn!("a connection from uid {peer} to the login screen's refused");
                    continue;
                }
                stream.set_nonblocking(false)?;
                return Ok(Some(stream));
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                if login_screen.ended() {
                    return Ok(None);
                }
                thread::sleep(Duration::from_millis(100));
            }
            Err(error) => return Err(error),
        }
    }
}

fn offer() -> Offer {
    let passwd = fs::read_to_string("/etc/passwd").unwrap_or_default();
    let login_defs = fs::read_to_string("/etc/login.defs").unwrap_or_default();
    let picked = desktops_picked::read(Path::new(DESKTOPS_PICKED));
    let users = users::people(&passwd, &login_defs, |name| {
        let icon = Path::new(ICONS).join(name);
        icon.is_file().then(|| icon.display().to_string())
    })
    .into_iter()
    .map(|user| User {
        last_session: picked.get(&user.name).cloned(),
        ..user
    })
    .collect();
    let data_dirs = env::var("XDG_DATA_DIRS").unwrap_or_else(|_| DATA_DIRS.to_owned());
    let desktops = sessions::find(&sessions::directories(&data_dirs), installed);
    Offer { users, desktops }
}

fn installed(program: &str) -> bool {
    if program.contains('/') {
        return Path::new(program).is_file();
    }
    PATH.split(':')
        .map(|directory| PathBuf::from(directory).join(program))
        .any(|path| path.is_file())
}

struct Unattended;

impl Conversation for Unattended {
    fn ask(&mut self, _: &str, _: bool) -> Option<Zeroizing<String>> {
        None
    }

    fn tell(&mut self, text: &str, _: bool) {
        tracing::info!("{text}");
    }
}
