//! meridian-greeter, the login screen, against a stand-in for mdm that
//! knows one password.

#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

use std::{
    collections::HashMap,
    io::BufReader,
    os::unix::net::UnixListener,
    sync::{Arc, Mutex, mpsc},
    thread,
    time::Duration,
};

use meridian_dm::protocol::{self, Reply, Request, Session as Desktop, User};
use meridian_testing::{Client, Fake, Reply as BusReply, Service, Session, value, wait_until};
use zbus::zvariant::OwnedObjectPath;

const GREETER: &str = env!("CARGO_BIN_EXE_meridian-greeter");
const PASSWORD: &str = "secret";

struct Dm {
    heard: Arc<Mutex<Vec<Request>>>,
    release: mpsc::Sender<()>,
}

fn people(alans_desktop: Option<&str>) -> Vec<User> {
    vec![
        User {
            name: "ada".to_owned(),
            real_name: Some("Ada Lovelace".to_owned()),
            icon: None,
            last_session: None,
        },
        User {
            name: "alan".to_owned(),
            real_name: None,
            icon: None,
            last_session: alans_desktop.map(str::to_owned),
        },
    ]
}

impl Dm {
    fn start(session: &Session) -> (Self, std::path::PathBuf) {
        Self::start_with(session, people(None))
    }

    fn start_with(session: &Session, users: Vec<User>) -> (Self, std::path::PathBuf) {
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
                        users: users.clone(),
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
    let mut command = session.command(GREETER);
    command.env(protocol::SOCKET_VARIABLE, socket);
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
    // Behind the curtain only the clock changes, nothing spins.
    thread::sleep(Duration::from_secs(1));
    let frames = compositor.frames_drawn();
    assert!(
        frames <= 3,
        "{frames} frames drawn a second behind the curtain"
    );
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

/// Where the keyboard layout shows beside the password, and the second
/// layout in its menu.
const LAYOUT: (i32, i32) = (661, 519);
const SECOND_LAYOUT: (i32, i32) = (662, 469);

#[test]
fn the_layout_beside_the_password_switches_the_keyboard() {
    let session = Session::builder()
        .config(|keyboard: &mut meridian_config::groups::Keyboard| {
            keyboard.layouts = vec!["us".to_owned(), "de".to_owned()];
        })
        .start();
    session.compositor().settle();
    let desktop = middle(&session);
    let (dm, socket) = Dm::start(&session);
    let _login = greeter(&session, &socket);
    dm.wait_for(&log_in_as_ada());
    wait_until("the login screen", || middle(&session) != desktop);
    let compositor = session.compositor();
    compositor.settle();
    compositor.click(LAYOUT.0, LAYOUT.1);
    thread::sleep(Duration::from_millis(500));
    compositor.click(SECOND_LAYOUT.0, SECOND_LAYOUT.1);
    wait_until("the second layout", || {
        compositor.keyboard_layouts(None).1 == 2
    });
}

#[test]
fn someone_picked_starts_the_desktop_they_last_did() {
    let session = Session::builder().start();
    session.compositor().settle();
    let desktop = middle(&session);
    let (dm, socket) = Dm::start_with(&session, people(Some("another")));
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
    // Faded in whole, as the login screen only holds the lock from then
    // on, and lets go of no lock it does not hold.
    let mut last = middle(&session);
    wait_until("the login screen in whole", || {
        thread::sleep(Duration::from_millis(200));
        let now = middle(&session);
        std::mem::replace(&mut last, now) == now
    });
    drop(stream);
    assert_eq!(login.wait().code(), Some(1), "it said {:?}", login.heard());
    wait_until("the login screen gone", || middle(&session) == desktop);
}

#[test]
fn the_login_screen_ends_when_mdm_goes_before_it_is_up() {
    let session = Session::builder().start();
    session.compositor().settle();
    let socket = session.directory().join("mdm");
    let listener = UnixListener::bind(&socket).unwrap();
    let mut login = greeter(&session, &socket);
    drop(listener.accept().unwrap());
    assert_eq!(login.wait().code(), Some(1), "it said {:?}", login.heard());
}

const LOGIND: &str = "org.freedesktop.login1";
const LOGIND_PATH: &str = "/org/freedesktop/login1";
const SESSION_PATH: &str = "/org/freedesktop/login1/session/c1";
const SESSION: &str = "org.freedesktop.login1.Session";
const MANAGER_XML: &str = r#"<node><interface name="org.freedesktop.login1.Manager">
  <method name="GetSession"><arg type="s" direction="in"/><arg type="o" direction="out"/></method>
</interface></node>"#;
const SESSION_XML: &str = r#"<node><interface name="org.freedesktop.login1.Session">
</interface></node>"#;

fn set_active(logind: &Service, active: bool) {
    let changed = HashMap::from([("Active", value(active))]);
    logind.emit(
        SESSION_PATH,
        "org.freedesktop.DBus.Properties",
        "PropertiesChanged",
        &(SESSION, changed, Vec::<&str>::new()),
    );
}

#[test]
fn away_from_the_front_a_login_is_given_up_and_begins_afresh_once_back() {
    let session = Session::builder().system_bus().start();
    session.compositor().settle();
    let desktop = middle(&session);
    let logind = Service::builder(LOGIND)
        .object(LOGIND_PATH, MANAGER_XML, |call| {
            Ok(if call.method == "GetSession" {
                BusReply::with((OwnedObjectPath::try_from(SESSION_PATH).expect("session path"),))
            } else {
                BusReply::empty()
            })
        })
        .object(SESSION_PATH, SESSION_XML, |_| Ok(BusReply::empty()))
        .start(session.system_bus().address());
    let (dm, socket) = Dm::start(&session);
    let _login = greeter(&session, &socket);
    dm.wait_for(&log_in_as_ada());
    wait_until("the login screen asking for its session", || {
        !logind.calls_to("GetSession").is_empty()
    });
    wait_until("the login screen", || middle(&session) != desktop);
    let compositor = session.compositor();
    compositor.settle();
    compositor.type_text("sec");
    thread::sleep(Duration::from_millis(300));

    set_active(&logind, false);
    dm.wait_for(&Request::Cancel);
    set_active(&logind, true);
    wait_until("a login begun afresh", || {
        dm.heard()
            .iter()
            .filter(|request| **request == log_in_as_ada())
            .count()
            == 2
    });
    compositor.settle();
    compositor.type_text("ret");
    compositor.tap("Return");
    dm.wait_for(&Request::Answer {
        text: "ret".to_owned(),
    });
    assert!(
        !dm.heard().contains(&Request::Answer {
            text: PASSWORD.to_owned()
        }),
        "what was typed before going away went with it"
    );
}

#[test]
fn two_taps_on_nothing_turn_the_displays_off() {
    let session = Session::builder().start();
    let compositor = session.compositor();
    compositor.fake(Fake::Touchscreen(true));
    compositor.settle();
    let desktop = middle(&session);
    let (dm, socket) = Dm::start(&session);
    let _login = greeter(&session, &socket);
    dm.wait_for(&log_in_as_ada());
    wait_until("the login screen", || middle(&session) != desktop);
    compositor.settle();
    let lit = || compositor.outputs().iter().any(|output| output.powered);
    // Beside the clock and the prompt.
    compositor.tap_touch(60, 300);
    compositor.tap_touch(60, 300);
    wait_until("the displays off", || !lit());
}

fn shows(session: &Session, color: [u8; 3]) -> bool {
    let shot = session.compositor().screenshot();
    (0..shot.height.cast_signed()).any(|y| {
        (0..shot.width.cast_signed()).any(|x| {
            let pixel = shot.pixel(x, y);
            pixel.iter().zip(color).all(|(&a, b)| a.abs_diff(b) <= 6)
        })
    })
}

#[test]
fn the_login_screen_wears_the_slate_accent() {
    const SLATE: [u8; 3] = [0x5f, 0x6b, 0x7a];
    const TEAL: [u8; 3] = [0x0f, 0x8b, 0x8d];
    let session = Session::builder().start();
    session.compositor().settle();
    let desktop = middle(&session);
    let (dm, socket) = Dm::start(&session);
    let _login = greeter(&session, &socket);
    dm.wait_for(&log_in_as_ada());
    wait_until("the login screen", || middle(&session) != desktop);
    let compositor = session.compositor();
    compositor.settle();

    // The desktop picked is the one thing on it the accent colors.
    compositor.click(DESKTOP.0, DESKTOP.1);
    thread::sleep(Duration::from_millis(800));
    assert!(
        shows(&session, SLATE),
        "the desktop picked is in the accent"
    );
    assert!(!shows(&session, TEAL));
}
