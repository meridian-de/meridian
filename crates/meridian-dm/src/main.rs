//! mdm, Meridian's display manager, run by root as the display-manager
//! service: the login screen on the first virtual terminal, as the
//! meridian-greeter user in a compositor of its own; the session of whoever
//! logs in on the second, shown once its compositor has taken the terminal,
//! the login screen going only then; and the login screen again once that
//! session ends. The displays go from one compositor to the next without
//! the console showing in between, at the mode they were in.

use std::{
    env, fs, io,
    os::unix::{
        fs::PermissionsExt,
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    process::ExitCode,
    thread,
    time::{Duration, Instant},
};

use meridian_dm::{
    greeter::{self, Conversation, Login, Offer},
    protocol::SOCKET_VARIABLE,
    sessions, users, vt,
    worker::{self, Seat, Session, WorkerLogin},
};
use zeroize::Zeroizing;

const GREETER: &str = "meridian-greeter";
const RUNTIME: &str = "/run/meridian-dm";
const GREETER_VT: u32 = 1;
const SESSION_VT: u32 = 2;
const ICONS: &str = "/var/lib/AccountsService/icons";
const DATA_DIRS: &str = "/usr/local/share:/usr/share";
const PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin";
const TRIES: u32 = 3;
const LASTING: Duration = Duration::from_secs(10);

fn main() -> ExitCode {
    let arguments: Vec<String> = env::args().skip(1).collect();
    if arguments
        .first()
        .is_some_and(|argument| argument == "--worker")
    {
        return worker::run(&arguments[1..]);
    }
    match manage() {
        Ok(()) => ExitCode::SUCCESS,
        Err(text) => {
            eprintln!("mdm: {text}");
            ExitCode::FAILURE
        }
    }
}

fn manage() -> Result<(), String> {
    let program = env::current_exe().map_err(|error| format!("cannot find mdm: {error}"))?;
    let passwd = fs::read_to_string("/etc/passwd").unwrap_or_default();
    let greeter = users::accounts(&passwd)
        .into_iter()
        .find(|account| account.name == GREETER)
        .ok_or_else(|| format!("there is no user {GREETER}"))?;
    let runtime = Path::new(RUNTIME);
    fs::create_dir_all(runtime).map_err(|error| format!("cannot make {RUNTIME}: {error}"))?;
    let socket = runtime.join("greeter");
    let command = greeter_command(&program);
    let mut missed = 0;
    loop {
        let _ = fs::remove_file(&socket);
        let listener = UnixListener::bind(&socket)
            .map_err(|error| format!("cannot listen on {}: {error}", socket.display()))?;
        std::os::unix::fs::chown(&socket, Some(greeter.uid), Some(greeter.gid))
            .and_then(|()| fs::set_permissions(&socket, fs::Permissions::from_mode(0o600)))
            .map_err(|error| format!("cannot hand {} over: {error}", socket.display()))?;
        // In front before the login screen's session opens, which is then
        // the active one, and gets the displays at once.
        if let Err(error) = vt::activate(GREETER_VT) {
            eprintln!("mdm: cannot show the login screen: {error}");
        }
        let began = Instant::now();
        let mut login_screen = start_login_screen(&program, &command, &socket)?;
        let Some(stream) = reached(&listener, &mut login_screen)
            .map_err(|error| format!("cannot hear the login screen: {error}"))?
        else {
            missed += 1;
            if missed == TRIES {
                return Err("the login screen does not come up".to_owned());
            }
            thread::sleep(Duration::from_secs(2));
            continue;
        };
        let started = greeter::serve(&stream, &offer(), || {
            WorkerLogin::new(
                &program,
                Seat {
                    service: "meridian-login".to_owned(),
                    class: "user".to_owned(),
                    vt: Some(vt::free().unwrap_or_else(|error| {
                        eprintln!("mdm: no free terminal found, so tty{SESSION_VT}: {error}");
                        SESSION_VT
                    })),
                },
            )
        });
        let session = match started {
            Ok(Some(mut session)) => match session.go() {
                Ok(()) => {
                    if let Some(vt) = session.vt()
                        && let Err(error) = vt::hand_over(vt, || session.ended())
                    {
                        eprintln!("mdm: cannot show the session: {error}");
                    }
                    Some(session)
                }
                Err(text) => {
                    eprintln!("mdm: the session did not start: {text}");
                    None
                }
            },
            Ok(None) => None,
            Err(error) => {
                eprintln!("mdm: lost the login screen: {error}");
                None
            }
        };
        // Closing its connection is what lets the login screen go, once the
        // session is in front.
        drop(stream);
        let _ = login_screen.wait();
        let logged_in = session.is_some();
        if let Some(session) = session {
            let _ = session.wait();
        }
        // One that ends on its own at once would otherwise come up again and
        // again, taking the display back and forth from the console.
        if logged_in || began.elapsed() >= LASTING {
            missed = 0;
        } else {
            missed += 1;
            if missed == TRIES {
                return Err("the login screen keeps ending".to_owned());
            }
            thread::sleep(Duration::from_secs(2));
        }
    }
}

fn greeter_command(program: &Path) -> String {
    let beside = |name: &str| quoted(&program.with_file_name(name));
    format!(
        "{} --greeter --startup {}",
        beside("meridian"),
        quote(&format!("{} --greeter", beside("meridian-lock")))
    )
}

fn quoted(path: &Path) -> String {
    quote(&path.display().to_string())
}

fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

fn start_login_screen(program: &Path, command: &str, socket: &Path) -> Result<Session, String> {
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
        .map_err(|text| format!("the login screen's user was refused: {text}"))?;
    let mut session = login
        .open(
            command,
            vec![(SOCKET_VARIABLE.to_owned(), socket.display().to_string())],
        )
        .map_err(|text| format!("the login screen's session did not open: {text}"))?;
    session.go()?;
    Ok(session)
}

fn reached(listener: &UnixListener, login_screen: &mut Session) -> io::Result<Option<UnixStream>> {
    listener.set_nonblocking(true)?;
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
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
    let users = users::people(&passwd, &login_defs, |name| {
        let icon = Path::new(ICONS).join(name);
        icon.is_file().then(|| icon.display().to_string())
    });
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
        eprintln!("mdm: {text}");
    }
}
