//! meridian-lock as the login screen, against a stand-in for mdm that
//! knows one password.

use std::{
    io::BufReader,
    os::unix::net::UnixListener,
    sync::{Arc, Mutex, mpsc},
    thread,
    time::Duration,
};

use meridian_dm::protocol::{self, Reply, Request, Session as Desktop, User};
use meridian_testing::{Client, Session, wait_until};

const LOCK: &str = env!("CARGO_BIN_EXE_meridian-lock");
const PASSWORD: &str = "secret";

struct Dm {
    heard: Arc<Mutex<Vec<Request>>>,
    release: mpsc::Sender<()>,
}

impl Dm {
    fn start(session: &Session) -> (Self, std::path::PathBuf) {
        let path = session.directory().join("mdm");
        let listener = UnixListener::bind(&path).unwrap();
        let heard = Arc::new(Mutex::new(Vec::new()));
        let hearing = Arc::clone(&heard);
        let (release, released) = mpsc::channel();
        thread::spawn(move || {
            let Ok((stream, _)) = listener.accept() else {
                return;
            };
            let mut output = stream.try_clone().unwrap();
            let mut input = BufReader::new(stream);
            while let Ok(Some(request)) = protocol::receive::<Request>(&mut input) {
                hearing.lock().unwrap().push(request.clone());
                let starting = matches!(request, Request::Start { .. });
                let reply = match request {
                    Request::Users => Reply::Users {
                        users: vec![
                            User {
                                name: "ada".to_owned(),
                                real_name: Some("Ada Lovelace".to_owned()),
                                icon: None,
                            },
                            User {
                                name: "alan".to_owned(),
                                real_name: None,
                                icon: None,
                            },
                        ],
                    },
                    Request::Sessions => Reply::Sessions {
                        sessions: vec![
                            Desktop {
                                id: "another".to_owned(),
                                name: "Another".to_owned(),
                            },
                            Desktop {
                                id: "meridian".to_owned(),
                                name: "Meridian".to_owned(),
                            },
                        ],
                    },
                    Request::LogIn { .. } => Reply::Prompt {
                        text: "Password: ".to_owned(),
                        secret: true,
                    },
                    Request::Answer { text } if text == PASSWORD => Reply::Authenticated,
                    Request::Answer { .. } => Reply::Refused {
                        text: "That is not the password".to_owned(),
                    },
                    Request::Start { .. } => Reply::Started,
                    Request::Cancel => continue,
                };
                if protocol::send(&mut output, &reply).is_err() {
                    return;
                }
                if starting {
                    let _ = released.recv();
                    return;
                }
            }
        });
        (Self { heard, release }, path)
    }

    fn let_go(&self) {
        self.release.send(()).unwrap();
    }

    fn heard(&self) -> Vec<Request> {
        self.heard.lock().unwrap().clone()
    }

    #[track_caller]
    fn wait_for(&self, request: &Request) {
        wait_until(&format!("mdm to hear {request:?}"), || {
            self.heard().contains(request)
        });
    }
}

fn greeter(session: &Session, socket: &std::path::Path) -> Client {
    let mut command = session.command(LOCK);
    command
        .arg("--greeter")
        .env(protocol::SOCKET_VARIABLE, socket);
    session.program(command)
}

fn middle(session: &Session) -> [u8; 3] {
    let compositor = session.compositor();
    let width = compositor.outputs()[0].width;
    compositor.screenshot().pixel(width / 2, 100)
}

fn says_what_went_wrong(session: &Session) -> bool {
    let shot = session.compositor().screenshot();
    let (width, height) = (shot.width.cast_signed(), shot.height.cast_signed());
    (height * 84 / 100..height * 92 / 100).any(|y| {
        (width / 3..width * 2 / 3).any(|x| {
            let [red, green, _] = shot.pixel(x, y);
            red > green.saturating_add(60)
        })
    })
}

fn log_in_as_ada() -> Request {
    Request::LogIn {
        user: "ada".to_owned(),
    }
}

#[test]
fn the_right_password_starts_the_desktop_picked_and_a_wrong_one_asks_again() {
    let session = Session::builder().start();
    session.compositor().settle();
    let desktop = middle(&session);
    let (dm, socket) = Dm::start(&session);
    let mut login = greeter(&session, &socket);
    dm.wait_for(&log_in_as_ada());
    wait_until("the login screen", || middle(&session) != desktop);
    session.compositor().settle();

    let compositor = session.compositor();
    compositor.type_text("wrong");
    compositor.tap("Return");
    dm.wait_for(&Request::Answer {
        text: "wrong".to_owned(),
    });
    wait_until("mdm asked to log in again", || {
        dm.heard()
            .iter()
            .filter(|request| **request == log_in_as_ada())
            .count()
            == 2
    });
    thread::sleep(Duration::from_millis(500));
    assert!(login.running());
    assert_ne!(middle(&session), desktop);
    assert!(
        says_what_went_wrong(&session),
        "what went wrong stays up while the password is asked for again"
    );

    compositor.type_text(PASSWORD);
    compositor.tap("Return");
    dm.wait_for(&Request::Start {
        session: "meridian".to_owned(),
    });
    thread::sleep(Duration::from_millis(500));
    assert!(login.running(), "the login screen stays until let go");
    assert_ne!(middle(&session), desktop);
    dm.let_go();
    assert_eq!(login.wait().code(), Some(0), "it said {:?}", login.heard());
    wait_until("the login screen gone", || middle(&session) == desktop);
}

const NAME: (i32, i32) = (480, 472);
const ALAN: (i32, i32) = (480, 555);
const DESKTOP: (i32, i32) = (876, 598);
const ANOTHER: (i32, i32) = (880, 519);

#[test]
fn someone_else_logs_in_to_another_desktop_when_picked() {
    let session = Session::builder().start();
    session.compositor().settle();
    let desktop = middle(&session);
    let (dm, socket) = Dm::start(&session);
    let mut login = greeter(&session, &socket);
    dm.wait_for(&log_in_as_ada());
    wait_until("the login screen", || middle(&session) != desktop);
    let compositor = session.compositor();
    compositor.settle();

    compositor.click(NAME.0, NAME.1);
    thread::sleep(Duration::from_millis(500));
    compositor.click(ALAN.0, ALAN.1);
    dm.wait_for(&Request::LogIn {
        user: "alan".to_owned(),
    });
    compositor.click(DESKTOP.0, DESKTOP.1);
    thread::sleep(Duration::from_millis(500));
    compositor.click(ANOTHER.0, ANOTHER.1);
    thread::sleep(Duration::from_millis(500));

    compositor.type_text(PASSWORD);
    compositor.tap("Return");
    dm.wait_for(&Request::Start {
        session: "another".to_owned(),
    });
    dm.let_go();
    assert_eq!(login.wait().code(), Some(0), "it said {:?}", login.heard());
}

#[test]
fn the_login_screen_goes_and_fails_once_mdm_does() {
    let session = Session::builder().start();
    session.compositor().settle();
    let desktop = middle(&session);
    let socket = session.directory().join("mdm");
    let listener = UnixListener::bind(&socket).unwrap();
    let mut login = greeter(&session, &socket);
    let (stream, _) = listener.accept().unwrap();
    wait_until("the login screen", || middle(&session) != desktop);
    drop(stream);
    assert_eq!(login.wait().code(), Some(1), "it said {:?}", login.heard());
    wait_until("the login screen gone", || middle(&session) == desktop);
}
