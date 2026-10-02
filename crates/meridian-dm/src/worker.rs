//! Each login in a process of its own, `mdm --worker`: PAM's modules see
//! it as the process logging in, so the session they register is the
//! worker's and not mdm's, and its session is the worker's child. mdm
//! passes it the answers of the login screen, then the session to start,
//! then the word to start it once the login screen has gone.

use std::{
    ffi::{CStr, CString},
    fs::OpenOptions,
    io::{self, BufReader, Write},
    os::{
        fd::AsFd,
        unix::{fs::OpenOptionsExt, process::CommandExt},
    },
    path::Path,
    process::{Child, ChildStdin, ChildStdout, Command, ExitCode, ExitStatus, Stdio},
};

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::{
    greeter::{Conversation, Login},
    pam::Pam,
    protocol::{self, LOGIN_VT_VARIABLE, Reply},
    sessions::Desktop,
    users,
};

/// Where a session's programs are looked for, before its login shell's
/// profile says otherwise.
const PATH: &str = "/usr/local/bin:/usr/bin";

/// What mdm tells a worker.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Order {
    /// The answer to the question asked, none when the login is given up.
    Answer { text: Option<String> },
    /// The session to open, running `command` through the user's login
    /// shell, once let go.
    Start {
        command: String,
        environment: Vec<(String, String)>,
    },
    /// Open it and run it.
    Go,
}

/// Who a worker logs in, and where.
#[derive(Debug, Clone)]
pub struct Seat {
    /// The PAM service.
    pub service: String,
    /// The logind session class: greeter or user.
    pub class: String,
    /// The virtual terminal the session is on, none for none.
    pub vt: Option<u32>,
}

impl Seat {
    fn arguments(&self, user: &str) -> Vec<String> {
        let mut arguments = vec![
            "--worker".to_owned(),
            self.service.clone(),
            user.to_owned(),
            self.class.clone(),
        ];
        arguments.extend(self.vt.map(|vt| vt.to_string()));
        arguments
    }
}

/// Runs a worker as `arguments` say: the service, the user, the class and
/// maybe the terminal. Its orders come on stdin, its replies go to stdout.
pub fn run(arguments: &[String]) -> ExitCode {
    let [service, user, class, rest @ ..] = arguments else {
        eprintln!("mdm: a worker takes a service, a user, a class and maybe a terminal");
        return ExitCode::FAILURE;
    };
    let seat = Seat {
        service: service.clone(),
        class: class.clone(),
        vt: rest.first().and_then(|vt| vt.parse().ok()),
    };
    match work(&seat, user) {
        Ok(status) if status.success() => ExitCode::SUCCESS,
        Ok(status) => {
            eprintln!("mdm: the session of {user} ended: {status}");
            ExitCode::FAILURE
        }
        Err(text) => {
            eprintln!("mdm: {text}");
            ExitCode::FAILURE
        }
    }
}

fn work(seat: &Seat, user: &str) -> Result<ExitStatus, String> {
    let mut pam = Pam::start(&seat.service, user, Box::new(Parent))?;
    if let Some(vt) = seat.vt {
        pam.set_tty(&format!("tty{vt}"))?;
        pam.set_env("XDG_VTNR", &vt.to_string())?;
    }
    pam.set_env("XDG_SEAT", "seat0")?;
    pam.set_env("XDG_SESSION_TYPE", "wayland")?;
    pam.set_env("XDG_SESSION_CLASS", &seat.class)?;
    if let Err(text) = pam.authenticate() {
        report(&Reply::Refused { text: text.clone() });
        return Err(format!("{user} was refused: {text}"));
    }
    report(&Reply::Authenticated);
    let Some(Order::Start {
        command,
        environment,
    }) = order()
    else {
        return Err("no session was asked for".to_owned());
    };
    let user = pam.user().unwrap_or_else(|| user.to_owned());
    let account = match prepare(&mut pam, &user, &environment) {
        Ok(account) => {
            report(&Reply::Started);
            account
        }
        Err(text) => {
            report(&Reply::Failed { text: text.clone() });
            return Err(text);
        }
    };
    // The session opens only once mdm lets it go, the login screen told it
    // started.
    let Some(Order::Go) = order() else {
        return Err("the session was never let go".to_owned());
    };
    pam.open_session()?;
    let mut session = spawn(&account, &command, pam.environment(), seat.vt)
        .map_err(|error| format!("cannot start {command}: {error}"))?;
    session
        .wait()
        .map_err(|error| format!("lost {command}: {error}"))
}

fn prepare(pam: &mut Pam, user: &str, environment: &[(String, String)]) -> Result<Account, String> {
    let account = Account::named(user).ok_or_else(|| format!("no user {user}"))?;
    for (name, value) in [
        ("HOME", account.home.as_str()),
        ("USER", user),
        ("LOGNAME", user),
        ("SHELL", account.shell.as_str()),
        ("PATH", PATH),
    ] {
        pam.set_env(name, value)?;
    }
    for (name, value) in environment {
        pam.set_env(name, value)?;
    }
    Ok(account)
}

#[expect(
    unsafe_code,
    reason = "the worker drops its privileges between fork and exec"
)]
fn spawn(
    account: &Account,
    command: &str,
    environment: Vec<(String, String)>,
    vt: Option<u32>,
) -> io::Result<Child> {
    let mut shell = if users::is_login_shell(&account.shell) {
        let mut shell = Command::new(&account.shell);
        shell.arg("-l");
        shell
    } else {
        Command::new("/bin/sh")
    };
    shell
        .arg("-c")
        .arg(format!("exec {command}"))
        .env_clear()
        .envs(environment)
        .current_dir(&account.home);
    let terminal = match vt {
        Some(vt) => Some(
            OpenOptions::new()
                .read(true)
                .write(true)
                .custom_flags(libc::O_NOCTTY)
                .open(format!("/dev/tty{vt}"))?,
        ),
        None => None,
    };
    let controlling = terminal.is_some();
    if let Some(terminal) = terminal {
        shell.stdin(Stdio::from(terminal));
    }
    // Standard output is the worker's to mdm; what the session prints goes
    // to the log with its errors.
    shell.stdout(Stdio::from(io::stderr().as_fd().try_clone_to_owned()?));
    let (uid, gid, groups) = (account.uid, account.gid, account.groups.clone());
    // SAFETY: only calls that are safe between fork and exec.
    unsafe {
        shell.pre_exec(move || {
            if libc::setsid() < 0 {
                return Err(io::Error::last_os_error());
            }
            if controlling && libc::ioctl(0, libc::TIOCSCTTY, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::setgroups(groups.len(), groups.as_ptr()) < 0
                || libc::setgid(gid) < 0
                || libc::setuid(uid) < 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    shell.spawn()
}

struct Account {
    uid: libc::uid_t,
    gid: libc::gid_t,
    groups: Vec<libc::gid_t>,
    home: String,
    shell: String,
}

impl Account {
    #[expect(unsafe_code, reason = "the account comes from getpwnam_r")]
    fn named(name: &str) -> Option<Self> {
        let name = CString::new(name).ok()?;
        // SAFETY: a passwd of nulls and zeros is valid, and filled below.
        let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
        let mut found: *mut libc::passwd = std::ptr::null_mut();
        let mut buffer = vec![0 as libc::c_char; 16 * 1024];
        // SAFETY: the entry points into the buffer, both kept until read.
        let result = unsafe {
            libc::getpwnam_r(
                name.as_ptr(),
                &raw mut entry,
                buffer.as_mut_ptr(),
                buffer.len(),
                &raw mut found,
            )
        };
        if result != 0 || found.is_null() {
            return None;
        }
        // SAFETY: getpwnam_r filled the entry with strings in the buffer.
        let (home, shell) = unsafe {
            (
                CStr::from_ptr(entry.pw_dir).to_string_lossy().into_owned(),
                CStr::from_ptr(entry.pw_shell)
                    .to_string_lossy()
                    .into_owned(),
            )
        };
        Some(Self {
            uid: entry.pw_uid,
            gid: entry.pw_gid,
            groups: groups(&name, entry.pw_gid),
            home,
            shell,
        })
    }
}

#[expect(unsafe_code, reason = "the groups come from getgrouplist")]
fn groups(name: &CStr, gid: libc::gid_t) -> Vec<libc::gid_t> {
    let mut count: libc::c_int = 64;
    loop {
        let mut groups = vec![0; usize::try_from(count).unwrap_or_default()];
        let wanted = count;
        // SAFETY: `groups` holds `count` ids, and `count` says how many
        // there are.
        let result =
            unsafe { libc::getgrouplist(name.as_ptr(), gid, groups.as_mut_ptr(), &raw mut count) };
        if result >= 0 {
            groups.truncate(usize::try_from(count).unwrap_or_default());
            return groups;
        }
        if count <= wanted {
            return vec![gid];
        }
    }
}

struct Parent;

impl Conversation for Parent {
    fn ask(&mut self, text: &str, secret: bool) -> Option<Zeroizing<String>> {
        report(&Reply::Prompt {
            text: text.to_owned(),
            secret,
        });
        match order()? {
            Order::Answer { text } => text.map(Zeroizing::new),
            _ => None,
        }
    }

    fn tell(&mut self, text: &str, error: bool) {
        report(&Reply::Message {
            text: text.to_owned(),
            error,
        });
    }
}

fn report(reply: &Reply) {
    let _ = protocol::send(&mut io::stdout().lock(), reply);
}

fn order() -> Option<Order> {
    protocol::receive(&mut io::stdin().lock()).ok().flatten()
}

struct Worker {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl Worker {
    fn spawn(program: &Path, seat: &Seat, user: &str) -> Result<Self, String> {
        let mut child = Command::new(program)
            .args(seat.arguments(user))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|error| format!("cannot start a worker: {error}"))?;
        let (Some(input), Some(output)) = (child.stdin.take(), child.stdout.take()) else {
            return Err("a worker came without its pipes".to_owned());
        };
        Ok(Self {
            child,
            input,
            output: BufReader::new(output),
        })
    }

    fn order(&mut self, order: &Order) -> Result<(), String> {
        protocol::send(&mut self.input, order)
            .and_then(|()| self.input.flush())
            .map_err(|error| format!("the login ended: {error}"))
    }

    fn hear(&mut self) -> Result<Reply, String> {
        match protocol::receive(&mut self.output) {
            Ok(Some(reply)) => Ok(reply),
            Ok(None) => Err("the login ended".to_owned()),
            Err(error) => Err(format!("the login ended: {error}")),
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// A login in a worker started from `program`, which is mdm.
pub struct WorkerLogin {
    program: std::path::PathBuf,
    seat: Seat,
    login_vt: Option<u32>,
    worker: Option<Worker>,
}

impl WorkerLogin {
    pub fn new(program: &Path, seat: Seat) -> Self {
        Self {
            program: program.to_owned(),
            seat,
            login_vt: None,
            worker: None,
        }
    }

    /// Tells the sessions it starts that the login screen is on `vt`.
    #[must_use]
    pub fn with_login_screen_on(mut self, vt: u32) -> Self {
        self.login_vt = Some(vt);
        self
    }

    /// Opens the session of the user authenticated, to run `command` with
    /// `environment` once let go.
    ///
    /// # Errors
    /// Why it was not opened.
    pub fn open(
        &mut self,
        command: &str,
        environment: Vec<(String, String)>,
    ) -> Result<Session, String> {
        let mut worker = self.worker.take().ok_or("no one is logged in")?;
        worker.order(&Order::Start {
            command: command.to_owned(),
            environment,
        })?;
        match worker.hear()? {
            Reply::Started => Ok(Session {
                worker,
                vt: self.seat.vt,
            }),
            Reply::Failed { text } => Err(text),
            other => Err(format!("the login said {other:?}")),
        }
    }
}

impl Login for WorkerLogin {
    type Session = Session;

    fn authenticate(
        &mut self,
        user: &str,
        conversation: &mut dyn Conversation,
    ) -> Result<(), String> {
        let mut worker = Worker::spawn(&self.program, &self.seat, user)?;
        loop {
            match worker.hear()? {
                Reply::Prompt { text, secret } => {
                    let answer = conversation.ask(&text, secret);
                    let text = answer.as_ref().map(|answer| answer.as_str().to_owned());
                    let mut order = Order::Answer { text };
                    let sent = worker.order(&order);
                    if let Order::Answer { text: Some(text) } = &mut order {
                        zeroize::Zeroize::zeroize(text);
                    }
                    sent?;
                }
                Reply::Message { text, error } => conversation.tell(&text, error),
                Reply::Authenticated => {
                    self.worker = Some(worker);
                    return Ok(());
                }
                Reply::Refused { text } | Reply::Failed { text } => return Err(text),
                other => return Err(format!("the login said {other:?}")),
            }
        }
    }

    fn start(&mut self, desktop: &Desktop) -> Result<Session, String> {
        let mut environment = vec![
            ("XDG_SESSION_DESKTOP".to_owned(), desktop.id.clone()),
            ("DESKTOP_SESSION".to_owned(), desktop.id.clone()),
        ];
        if let Some(names) = &desktop.desktop_names {
            let names: Vec<&str> = names.split(';').filter(|name| !name.is_empty()).collect();
            environment.push(("XDG_CURRENT_DESKTOP".to_owned(), names.join(":")));
        }
        if let Some(vt) = self.login_vt {
            environment.push((LOGIN_VT_VARIABLE.to_owned(), vt.to_string()));
        }
        self.open(&desktop.exec, environment)
    }
}

/// A session opened, waiting to be let go.
pub struct Session {
    worker: Worker,
    vt: Option<u32>,
}

impl Session {
    /// The terminal it is on, if any.
    pub fn vt(&self) -> Option<u32> {
        self.vt
    }

    /// Starts what runs in the session.
    ///
    /// # Errors
    /// When the worker has gone.
    pub fn go(&mut self) -> Result<(), String> {
        self.worker.order(&Order::Go)
    }

    /// Whether the session has ended.
    pub fn ended(&mut self) -> bool {
        !matches!(self.worker.child.try_wait(), Ok(None))
    }

    /// Waits for the session to end, which closes it.
    ///
    /// # Errors
    /// When the worker cannot be waited for.
    pub fn wait(mut self) -> io::Result<ExitStatus> {
        self.worker.child.wait()
    }
}
