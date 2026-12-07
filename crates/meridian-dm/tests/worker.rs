//! Logins in workers of their own, as mdm runs them: against PAM through
//! `pam_wrapper`, whose `pam_matrix` knows ada's password, with
//! `nss_wrapper` giving ada a home of the test's own and `uid_wrapper`
//! letting the worker be root.

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    sync::{Mutex, MutexGuard},
};

use meridian_dm::{
    greeter::{Conversation, Login},
    sessions::Desktop,
    worker::{Seat, WorkerLogin},
};
use tempfile::TempDir;
use zeroize::Zeroizing;

const MDM: &str = env!("CARGO_BIN_EXE_mdm");
const PASSWORD: &str = "secret";
const WRAPPERS: [&str; 3] = [
    "/usr/lib64/libpam_wrapper.so",
    "/usr/lib64/libnss_wrapper.so",
    "/usr/lib64/libuid_wrapper.so",
];
const PAM_MATRIX: &str = "/usr/lib64/pam_wrapper/pam_matrix.so";

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

struct Setup {
    directory: TempDir,
    _turn: MutexGuard<'static, ()>,
}

impl Setup {
    fn new() -> Option<Self> {
        if !WRAPPERS
            .iter()
            .chain([&PAM_MATRIX])
            .all(|path| Path::new(path).exists())
        {
            eprintln!("pam_wrapper, nss_wrapper or uid_wrapper is not installed; skipped");
            return None;
        }
        let turn = ONE_AT_A_TIME
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let directory = tempfile::tempdir().expect("a directory for the test");
        let root = directory.path();
        let home = root.join("home");
        fs::create_dir(&home).expect("the home directory");
        fs::write(
            root.join("passwd"),
            format!(
                "root:x:0:0:root:/root:/bin/sh\nada:x:1000:1000:Ada:{}:/bin/sh\n",
                home.display()
            ),
        )
        .expect("the passwd file");
        fs::write(
            root.join("group"),
            "root:x:0:\nada:x:1000:\nusers:x:100:ada\n",
        )
        .expect("the group file");
        let services = root.join("pam.d");
        fs::create_dir(&services).expect("the PAM services directory");
        let passdb = root.join("passdb");
        fs::write(&passdb, format!("ada:{PASSWORD}:meridian-login\n"))
            .expect("the password database");
        let module = format!("required {PAM_MATRIX} passdb={}", passdb.display());
        fs::write(
            services.join("meridian-login"),
            format!("auth {module}\naccount {module}\nsession {module}\n"),
        )
        .expect("the PAM service");
        let program = root.join("mdm");
        fs::write(
            &program,
            format!(
                "#!/bin/sh\n\
                 export LD_PRELOAD='{}' PAM_WRAPPER=1 PAM_WRAPPER_SERVICE_DIR='{}' \
                 NSS_WRAPPER_PASSWD='{}' NSS_WRAPPER_GROUP='{}' UID_WRAPPER=1 UID_WRAPPER_ROOT=1\n\
                 exec '{MDM}' \"$@\"\n",
                WRAPPERS.join(" "),
                services.display(),
                root.join("passwd").display(),
                root.join("group").display(),
            ),
        )
        .expect("the wrapper around mdm");
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755))
            .expect("the wrapper made executable");
        Some(Self {
            directory,
            _turn: turn,
        })
    }

    fn login(&self) -> WorkerLogin {
        WorkerLogin::new(
            &self.directory.path().join("mdm"),
            Seat {
                service: "meridian-login".to_owned(),
                class: "user".to_owned(),
                vt: None,
            },
        )
    }

    fn home(&self) -> std::path::PathBuf {
        self.directory.path().join("home")
    }
}

struct Typist {
    answer: Option<&'static str>,
    asked: Vec<(String, bool)>,
}

impl Typist {
    fn typing(answer: Option<&'static str>) -> Self {
        Self {
            answer,
            asked: Vec::new(),
        }
    }
}

impl Conversation for Typist {
    fn ask(&mut self, text: &str, secret: bool) -> Option<Zeroizing<String>> {
        self.asked.push((text.to_owned(), secret));
        self.answer.map(|answer| Zeroizing::new(answer.to_owned()))
    }

    fn tell(&mut self, _: &str, _: bool) {}
}

fn meridian(exec: &str) -> Desktop {
    Desktop {
        id: "meridian".to_owned(),
        name: "Meridian".to_owned(),
        exec: exec.to_owned(),
        desktop_names: Some("meridian;".to_owned()),
    }
}

#[test]
fn the_right_password_opens_the_session_once_let_go_and_runs_it_at_home() {
    let Some(setup) = Setup::new() else {
        return;
    };
    let mut login = setup.login();
    let mut typist = Typist::typing(Some(PASSWORD));
    login.authenticate("ada", &mut typist).unwrap();
    assert!(
        typist.asked.iter().any(|(_, secret)| *secret),
        "the password was asked for hidden: {:?}",
        typist.asked
    );

    let ran = setup.home().join("ran");
    let mut session = login
        .start(&meridian(
            "printf '%s %s %s %s' \"$HOME\" \"$XDG_SESSION_CLASS\" \"$XDG_CURRENT_DESKTOP\" \"$PWD\" > ran",
        ))
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(!ran.exists(), "the session waits to be let go");

    session.go().unwrap();
    assert!(session.wait().unwrap().success());
    assert_eq!(
        fs::read_to_string(&ran).unwrap(),
        format!("{home} user meridian {home}", home = setup.home().display())
    );
}

#[test]
fn a_session_whose_home_cannot_be_entered_runs_at_the_top_folder() {
    let Some(setup) = Setup::new() else {
        return;
    };
    fs::remove_dir(setup.home()).expect("the home gone");
    let mut login = setup.login();
    login
        .authenticate("ada", &mut Typist::typing(Some(PASSWORD)))
        .unwrap();
    let ran = setup.directory.path().join("ran");
    let mut session = login
        .start(&meridian(&format!(
            "printf '%s' \"$PWD\" > '{}'",
            ran.display()
        )))
        .unwrap();
    session.go().unwrap();
    assert!(session.wait().unwrap().success());
    assert_eq!(fs::read_to_string(&ran).unwrap(), "/");
}

#[test]
fn a_wrong_password_is_refused_and_opens_nothing() {
    let Some(setup) = Setup::new() else {
        return;
    };
    let mut login = setup.login();
    assert!(
        login
            .authenticate("ada", &mut Typist::typing(Some("wrong")))
            .is_err()
    );
    assert!(login.start(&meridian("true")).is_err());
}

#[test]
fn a_login_given_up_is_refused() {
    let Some(setup) = Setup::new() else {
        return;
    };
    let mut typist = Typist::typing(None);
    assert!(setup.login().authenticate("ada", &mut typist).is_err());
    assert_eq!(typist.asked.len(), 1);
}

struct KillOnDrop(Option<i32>);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        if let Some(raw) = self.0.take()
            && let Some(pid) = rustix::process::Pid::from_raw(raw)
        {
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
        }
    }
}

fn write_blocked_worker(root: &Path, pid_file: &Path) -> std::path::PathBuf {
    let stub = root.join("blocked-worker");
    fs::write(
        &stub,
        format!(
            "#!/bin/sh\n\
             printf '%s\\n' \"$$\" > '{}'\n\
             printf '{{\"message\":{{\"text\":\"Place your finger on the reader\",\"error\":false}}}}\\n'\n\
             exec sleep 30\n",
            pid_file.display()
        ),
    )
    .expect("stub worker script writes");
    fs::set_permissions(&stub, fs::Permissions::from_mode(0o755))
        .expect("stub worker made executable");
    stub
}

fn blocked_offer() -> meridian_dm::greeter::Offer {
    meridian_dm::greeter::Offer {
        users: vec![meridian_dm::protocol::User {
            name: "ada".to_owned(),
            real_name: None,
            icon: None,
            last_session: None,
        }],
        desktops: vec![meridian("true")],
    }
}

#[test]
fn canceling_a_blocked_worker_terminates_it_and_unblocks_greeter() {
    use std::{
        io::BufReader,
        os::unix::net::UnixStream,
        sync::mpsc,
        thread,
        time::{Duration, Instant},
    };

    use meridian_dm::{
        greeter::serve,
        protocol::{self, Reply, Request},
    };

    let directory = tempfile::tempdir().expect("tempdir creates");
    let pid_file = directory.path().join("worker.pid");
    let stub = write_blocked_worker(directory.path(), &pid_file);
    let seat = Seat {
        service: "meridian-login".to_owned(),
        class: "user".to_owned(),
        vt: None,
    };
    let offer = blocked_offer();
    let (mut screen, mdm_stream) = UnixStream::pair().expect("socket pair creates");
    let mut reader = BufReader::new(screen.try_clone().expect("stream clones"));
    let mdm = thread::spawn(move || {
        serve(&mdm_stream, &offer, || {
            WorkerLogin::new(&stub, seat.clone())
        })
    });

    protocol::send(
        &mut screen,
        &Request::LogIn {
            user: "ada".to_owned(),
        },
    )
    .expect("LogIn sends");
    assert_eq!(
        protocol::receive::<Reply>(&mut reader).expect("reply reads"),
        Some(Reply::Message {
            text: "Place your finger on the reader".to_owned(),
            error: false,
        })
    );
    let worker_pid: i32 = fs::read_to_string(&pid_file)
        .expect("worker pid written")
        .trim()
        .parse()
        .expect("numeric worker pid");
    let mut cleanup = KillOnDrop(Some(worker_pid));

    let started = Instant::now();
    protocol::send(&mut screen, &Request::Cancel).expect("Cancel sends");
    protocol::send(&mut screen, &Request::Users).expect("Users sends");
    let (reply_tx, reply_rx) = mpsc::channel();
    let reader_thread = thread::spawn(move || {
        let _ = reply_tx.send(protocol::receive::<Reply>(&mut reader));
    });
    let reply = reply_rx.recv_timeout(Duration::from_secs(3));
    assert!(
        matches!(reply, Ok(Ok(Some(Reply::Users { .. })))),
        "greeter did not answer Users promptly after Cancel: {reply:?} ({:?})",
        started.elapsed()
    );
    cleanup.0 = None;
    assert!(
        !Path::new(&format!("/proc/{worker_pid}")).exists(),
        "canceled worker pid {worker_pid} still exists"
    );

    screen
        .shutdown(std::net::Shutdown::Both)
        .expect("screen shuts down");
    reader_thread.join().expect("reader thread joins");
    assert!(
        mdm.join()
            .expect("mdm thread joins")
            .expect("serve ok")
            .is_none()
    );
}
