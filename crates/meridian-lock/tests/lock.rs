//! meridian-lock against PAM through `pam_wrapper`, whose `pam_matrix` knows
//! one password for the user running the tests, a stand-in for logind, and
//! mdm's PIN service run in the test.

#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

use std::{
    collections::HashMap,
    fs,
    os::{
        fd::OwnedFd,
        unix::fs::{MetadataExt, PermissionsExt},
    },
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU8, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use glib::{prelude::*, variant::Handle};
use meridian_config::groups::{self, DeviceType, Power, Privacy};
use meridian_dm::pin::{self, Pins};
use meridian_testing::{
    Client, Fake, Image, KeyAction, Locker, Locking, PATIENCE, Reply, Request, Service, Session,
    SessionBuilder, Window, close_to, wait_until,
};
use rustix::event::{PollFd, PollFlags, Timespec, poll};

const LOCK: &str = env!("CARGO_BIN_EXE_meridian-lock");
const PASSWORD: &str = "secret";
const PAM_WRAPPER: &str = "libpam_wrapper.so";
const ABANDONED: [u8; 3] = [115, 18, 23];
const KEY_D: u32 = 32;

const LOGIND: &str = "org.freedesktop.login1";
const MANAGER_PATH: &str = "/org/freedesktop/login1";
const MANAGER: &str = "org.freedesktop.login1.Manager";
const SESSION_PATH: &str = "/org/freedesktop/login1/session/c1";
const SESSION: &str = "org.freedesktop.login1.Session";
const MANAGER_XML: &str = r#"<node><interface name="org.freedesktop.login1.Manager">
  <method name="GetSession"><arg type="s" direction="in"/><arg type="o" direction="out"/></method>
  <method name="Inhibit">
    <arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="s" direction="in"/>
    <arg type="s" direction="in"/><arg type="h" direction="out"/>
  </method>
  <method name="Suspend"><arg type="b" direction="in"/></method>
  <signal name="PrepareForSleep"><arg type="b"/></signal>
</interface></node>"#;
const SESSION_XML: &str = r#"<node><interface name="org.freedesktop.login1.Session">
  <method name="SetLockedHint"><arg type="b" direction="in"/></method>
  <property name="LockedHint" type="b" access="read"/>
  <property name="Active" type="b" access="read"/>
  <signal name="Lock"/><signal name="Unlock"/>
</interface></node>"#;

const FPRINT: &str = "net.reactivated.Fprint";
const FPRINT_MANAGER_PATH: &str = "/net/reactivated/Fprint/Manager";
const READER_PATH: &str = "/net/reactivated/Fprint/Device/0";
const READER: &str = "net.reactivated.Fprint.Device";
const FPRINT_MANAGER_XML: &str = r#"<node><interface name="net.reactivated.Fprint.Manager">
  <method name="GetDefaultDevice"><arg type="o" direction="out"/></method>
</interface></node>"#;
const READER_XML: &str = r#"<node><interface name="net.reactivated.Fprint.Device">
  <method name="ListEnrolledFingers">
    <arg type="s" direction="in"/><arg type="as" direction="out"/>
  </method>
  <method name="Claim"><arg type="s" direction="in"/></method>
  <method name="Release"/>
  <method name="VerifyStart"><arg type="s" direction="in"/></method>
  <method name="VerifyStop"/>
  <property name="scan-type" type="s" access="read"/>
  <signal name="VerifyStatus"><arg type="s"/><arg type="b"/></signal>
</interface></node>"#;

const PLAYER_NAME: &str = "org.mpris.MediaPlayer2.tester";
const PLAYER_PATH: &str = "/org/mpris/MediaPlayer2";
const APPLICATION_XML: &str = r#"<node><interface name="org.mpris.MediaPlayer2">
  <property name="Identity" type="s" access="read"/>
</interface></node>"#;
const PLAYER_XML: &str = r#"<node><interface name="org.mpris.MediaPlayer2.Player">
  <method name="PlayPause"/>
  <method name="Next"/>
  <method name="Previous"/>
  <property name="PlaybackStatus" type="s" access="read"/>
  <property name="Metadata" type="a{sv}" access="read"/>
  <property name="CanPlay" type="b" access="read"/>
  <property name="CanPause" type="b" access="read"/>
  <property name="CanGoNext" type="b" access="read"/>
  <property name="CanGoPrevious" type="b" access="read"/>
</interface></node>"#;

fn pam_matrix() -> Option<&'static str> {
    [
        "/usr/lib64/pam_wrapper/pam_matrix.so",
        "/usr/lib/pam_wrapper/pam_matrix.so",
    ]
    .into_iter()
    .find(|path| Path::new(path).exists())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Screen {
    Off,
    Desktop,
    Black,
    Locked,
}

struct Setup {
    session: Session,
    pam: Vec<(&'static str, String)>,
    desktop: [u8; 3],
}

impl Setup {
    fn start(builder: SessionBuilder) -> Option<Self> {
        let Some(matrix) = pam_matrix() else {
            eprintln!("pam_wrapper is not installed; skipped");
            return None;
        };
        let session = builder.start();
        let services = session.directory().join("pam.d");
        fs::create_dir_all(&services).unwrap();
        let passdb = services.join("passdb");
        let user = glib::user_name().to_string_lossy().into_owned();
        fs::write(&passdb, format!("{user}:{PASSWORD}:meridian-lock\n")).unwrap();
        fs::write(
            services.join("meridian-lock"),
            format!("auth required {matrix} passdb={}\n", passdb.display()),
        )
        .unwrap();
        let pam = vec![
            ("LD_PRELOAD", PAM_WRAPPER.to_owned()),
            ("PAM_WRAPPER", "1".to_owned()),
            ("PAM_WRAPPER_SERVICE_DIR", services.display().to_string()),
        ];
        let mut setup = Self {
            session,
            pam,
            desktop: [0; 3],
        };
        setup.look_at_desktop();
        Some(setup)
    }

    fn look_at_desktop(&mut self) {
        let (width, _) = size(&self.session);
        self.session.compositor().settle();
        self.desktop = self.session.compositor().screenshot().pixel(width / 2, 100);
    }

    fn lock(&self, arguments: &[&str]) -> Client {
        let mut command = self.session.command(LOCK);
        command.args(arguments).envs(self.pam.iter().cloned());
        self.session.program(command)
    }

    fn with_pin(&mut self, pin: &str) -> Pins {
        let socket = self.session.directory().join("pin");
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let pins = Pins::new(self.session.directory().join("pins"));
        let user = glib::user_name().to_string_lossy().into_owned();
        let uid = rustix::process::getuid().as_raw();
        let right = |_: &str, password: &str| password == PASSWORD;
        let set = pin::Request::Set {
            password: PASSWORD.to_owned().into(),
            pin: pin.to_owned().into(),
        };
        assert_eq!(pins.answer(uid, &user, set, right), pin::Reply::Done);
        let served = pins.clone();
        thread::spawn(move || {
            pin::serve(
                &listener,
                &served,
                move |asking| (asking == uid).then(|| user.clone()),
                right,
            );
        });
        self.pam
            .push((pin::SOCKET_VARIABLE, socket.display().to_string()));
        pins
    }

    fn pin_tries_left(pins: &Pins) -> u8 {
        let user = glib::user_name().to_string_lossy().into_owned();
        let uid = rustix::process::getuid().as_raw();
        match pins.answer(uid, &user, pin::Request::State, |_, _| false) {
            pin::Reply::State { left, .. } => left,
            other => panic!("{other:?}"),
        }
    }

    fn screen(&self) -> Screen {
        let (width, _) = size(&self.session);
        let Some(shot) = self.session.compositor().try_screenshot() else {
            return Screen::Off;
        };
        match shot.pixel(width / 2, 100) {
            color if color == self.desktop => Screen::Desktop,
            [0, 0, 0] => Screen::Black,
            _ => Screen::Locked,
        }
    }

    #[track_caller]
    fn wait_screen(&self, wanted: Screen) {
        wait_until(&format!("the screen {wanted:?}"), || {
            self.screen() == wanted
        });
    }

    #[track_caller]
    fn awake_screen(&self, wanted: Screen) {
        let mut spot = 0;
        wait_until(&format!("the screen {wanted:?} once woken"), || {
            spot = 1 - spot;
            self.session.compositor().move_pointer(400 + spot, 300);
            self.screen() == wanted
        });
    }

    fn keep_busy(&self, time: Duration) {
        let deadline = Instant::now() + time;
        let mut x = 100;
        while Instant::now() < deadline {
            x = 300 - x;
            self.session.compositor().move_pointer(x, 300);
            thread::sleep(Duration::from_millis(300));
        }
    }

    fn enter(&self, password: &str) {
        let compositor = self.session.compositor();
        compositor.type_text(password);
        compositor.tap("Return");
    }

    fn powered(&self) -> Vec<bool> {
        self.session
            .compositor()
            .outputs()
            .iter()
            .map(|output| output.powered)
            .collect()
    }
}

fn size(session: &Session) -> (i32, i32) {
    let output = &session.compositor().outputs()[0];
    (output.width, output.height)
}

#[track_caller]
fn exits_with(client: &mut Client, code: i32) {
    assert_eq!(
        client.wait().code(),
        Some(code),
        "it said {:?}",
        client.heard()
    );
}

#[test]
fn the_right_password_ends_the_lock_and_a_wrong_one_does_not() {
    let Some(mut locking) = Setup::start(Session::builder()) else {
        return;
    };
    let victim = Window::open(locking.session.compositor(), "victim");
    locking.look_at_desktop();
    let mut first = locking.lock(&[]);
    locking.wait_screen(Screen::Locked);
    locking.session.compositor().settle();

    locking.enter("wrong");
    thread::sleep(Duration::from_millis(1500));
    assert_eq!(locking.screen(), Screen::Locked);
    assert!(victim.keys().is_empty());
    assert!(first.running());

    let mut second = locking.lock(&[]);
    thread::sleep(Duration::from_secs(1));
    assert!(
        second.running(),
        "a second invocation waits for the same lock"
    );

    locking.enter(PASSWORD);
    exits_with(&mut first, 0);
    exits_with(&mut second, 0);
    locking.wait_screen(Screen::Desktop);
    locking.session.compositor().type_text("d");
    victim.wait_key(KEY_D);
}

#[test]
fn a_pin_unlocks_as_its_last_digit_is_typed() {
    let Some(mut locking) = Setup::start(Session::builder()) else {
        return;
    };
    let _pins = locking.with_pin("4711");
    let mut lock = locking.lock(&[]);
    locking.wait_screen(Screen::Locked);
    locking.session.compositor().settle();
    thread::sleep(Duration::from_millis(500));
    locking.session.compositor().type_text("4711");
    exits_with(&mut lock, 0);
    locking.wait_screen(Screen::Desktop);
}

#[test]
fn after_five_wrong_pins_the_password_unlocks_and_lets_the_pin_be_tried_again() {
    let Some(mut locking) = Setup::start(Session::builder()) else {
        return;
    };
    let pins = locking.with_pin("4711");
    let mut lock = locking.lock(&[]);
    locking.wait_screen(Screen::Locked);
    locking.session.compositor().settle();
    thread::sleep(Duration::from_millis(500));
    for tried in 1..=pin::TRIES {
        locking.session.compositor().type_text("0000");
        wait_until("the wrong PIN counted", || {
            Setup::pin_tries_left(&pins) == pin::TRIES - tried
        });
        thread::sleep(Duration::from_millis(300));
    }
    // Asked for the password now, so the PIN typed is a wrong password.
    locking.session.compositor().type_text("4711");
    thread::sleep(Duration::from_millis(800));
    assert!(lock.running(), "the PIN unlocked after five wrong ones");
    locking.session.compositor().tap("Return");
    thread::sleep(Duration::from_millis(1500));
    assert!(lock.running());
    locking.enter(PASSWORD);
    exits_with(&mut lock, 0);
    wait_until("the PIN's tries counted again", || {
        Setup::pin_tries_left(&pins) == pin::TRIES
    });
}

#[test]
fn on_a_touchscreen_the_number_pad_types_the_pin() {
    let Some(mut locking) = Setup::start(Session::builder().size(1440, 900)) else {
        return;
    };
    locking.session.compositor().fake(Fake::Touchscreen(true));
    let _pins = locking.with_pin("4711");
    let mut lock = locking.lock(&[]);
    locking.wait_screen(Screen::Locked);
    locking.session.compositor().settle();
    thread::sleep(Duration::from_millis(500));
    // The keys' middles on the pad under the PIN, 1 at the top left.
    let key = |digit: i32| (644 + (digit - 1) % 3 * 76, 540 + (digit - 1) / 3 * 76);
    for digit in [4, 7, 1, 1] {
        let (x, y) = key(digit);
        locking.session.compositor().tap_touch(x, y);
        thread::sleep(Duration::from_millis(100));
    }
    exits_with(&mut lock, 0);
}

#[test]
fn where_the_number_pad_leaves_no_room_the_clock_gives_way() {
    let Some(mut locking) = Setup::start(Session::builder().size(960, 640)) else {
        return;
    };
    // The hours and the minutes either side of where the avatar comes up.
    let clock = |shot: &Image| {
        (100..160).any(|y| {
            (340..420)
                .chain(540..620)
                .any(|x| shot.pixel(x, y).iter().all(|&channel| channel > 200))
        })
    };
    let _pins = locking.with_pin("4711");
    let mut lock = locking.lock(&[]);
    locking.wait_screen(Screen::Locked);
    locking.session.compositor().settle();
    assert!(
        clock(&locking.session.compositor().screenshot()),
        "no clock over the PIN typed on keys"
    );
    locking.session.compositor().fake(Fake::Touchscreen(true));
    wait_until("the clock gone for the pad", || {
        !clock(&locking.session.compositor().screenshot())
    });
    locking.session.compositor().type_text("4711");
    exits_with(&mut lock, 0);
}

fn lit(locking: &Setup, y: i32) -> Option<(i32, i32)> {
    let (width, _) = size(&locking.session);
    let shot = locking.session.compositor().try_screenshot()?;
    let light = |x: i32| shot.pixel(x, y).iter().map(|&c| i32::from(c)).sum::<i32>();
    let lit: Vec<i32> = (0..width).filter(|&x| light(x) > light(40) + 30).collect();
    let (left, right) = (*lit.first()?, *lit.last()?);
    (usize::try_from(right - left + 1) == Ok(lit.len())).then_some((left, right))
}

#[test]
fn a_wrong_password_shakes_the_field() {
    let Some(locking) = Setup::start(Session::builder().animated(1.0)) else {
        return;
    };
    let mut lock = locking.lock(&[]);
    locking.wait_screen(Screen::Locked);
    locking.session.compositor().settle();
    // The field is the pill lowest on the screen, 308 across: over it the
    // backdrop's glow is as light.
    let (_, height) = size(&locking.session);
    let mut row = None;
    wait_until("the password field", || {
        row = (height / 2..height).rev().find(|&y| {
            lit(&locking, y).is_some_and(|(left, right)| (300..=316).contains(&(right - left)))
        });
        row.is_some()
    });
    let row = row.expect("a row") - 8;
    let left = || lit(&locking, row).map(|(left, _)| left);
    let at_rest = left().expect("the field");

    locking.enter("wrong");
    wait_until("the field shaken", || {
        left().is_some_and(|left| (left - at_rest).abs() >= 4)
    });
    wait_until("the field at rest again", || {
        left().is_some_and(|left| (left - at_rest).abs() <= 1)
    });
    locking.enter(PASSWORD);
    exits_with(&mut lock, 0);
}

#[test]
fn another_locker_holding_the_session_is_left_alone() {
    let Some(locking) = Setup::start(Session::builder()) else {
        return;
    };
    let other = Locker::lock(locking.session.compositor(), 0x26a269);
    other.wait_for(Locking::Locked);
    let mut refused = locking.lock(&[]);
    exits_with(&mut refused, 1);
    refused.wait_for("the compositor refused to lock the session");
    other.unlock();
}

#[test]
fn super_l_locks_and_a_new_locker_can_rescue_a_dead_one() {
    let Some(locking) = Setup::start(Session::builder()) else {
        return;
    };
    // Super+L runs "meridian-lock" from the session's PATH; this one brings
    // PAM along, and tells its process, which a lock closes to its user.
    let wrapper = locking.session.directory().join("bin/meridian-lock");
    let told = locking.session.directory().join("lock.pid");
    let environment: Vec<String> = locking
        .pam
        .iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect();
    fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\necho $$ > {}\nexec env {} {LOCK} \"$@\"\n",
            told.display(),
            environment.join(" ")
        ),
    )
    .unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();

    let compositor = locking.session.compositor();
    compositor.key("Super_L", KeyAction::Press);
    compositor.tap("l");
    compositor.key("Super_L", KeyAction::Release);
    locking.wait_screen(Screen::Locked);
    let mut spawned = None;
    wait_until("the meridian-lock Super+L started", || {
        spawned = fs::read_to_string(&told)
            .ok()
            .and_then(|pid| pid.trim().parse().ok())
            .and_then(rustix::process::Pid::from_raw);
        spawned.is_some()
    });
    rustix::process::kill_process(spawned.unwrap(), rustix::process::Signal::KILL).unwrap();
    wait_until("the abandoned lock shown", || {
        let (width, _) = size(&locking.session);
        compositor
            .try_screenshot()
            .is_some_and(|shot| close_to(shot.pixel(width / 2, 100), ABANDONED, 4))
    });

    let mut rescue = locking.lock(&[]);
    // The abandoned lock counts as locked too.
    wait_until("the new lock shown", || {
        let (width, _) = size(&locking.session);
        compositor
            .try_screenshot()
            .is_some_and(|shot| !close_to(shot.pixel(width / 2, 100), ABANDONED, 4))
    });
    compositor.settle();
    locking.enter(PASSWORD);
    exits_with(&mut rescue, 0);
    locking.wait_screen(Screen::Desktop);
}

const HOLD_INHIBIT: u8 = 1;
const HOLDING_INHIBIT: u8 = 2;

struct Daemon {
    locking: Setup,
    logind: Service,
    inhibitors: Arc<Mutex<Vec<OwnedFd>>>,
    inhibit: Arc<AtomicU8>,
    daemon: Client,
    services: Vec<Service>,
}

impl Daemon {
    fn start(idle_delay: u32, lock_delay: u32) -> Option<Self> {
        Self::start_with(idle_delay, lock_delay, |_| Vec::new())
    }

    fn start_with(
        idle_delay: u32,
        lock_delay: u32,
        services: impl FnOnce(&str) -> Vec<Service>,
    ) -> Option<Self> {
        Self::start_in(Session::builder(), idle_delay, lock_delay, services)
    }

    fn start_on(device_type: DeviceType) -> Option<Self> {
        Self::start_in(Session::builder().device(device_type), 60, 0, |_| {
            Vec::new()
        })
    }

    fn start_in(
        builder: SessionBuilder,
        idle_delay: u32,
        lock_delay: u32,
        services: impl FnOnce(&str) -> Vec<Service>,
    ) -> Option<Self> {
        let builder = builder
            .system_bus()
            .config::<Power>(move |power| power.blank_screen_delay = idle_delay)
            .config::<Privacy>(move |privacy| privacy.lock_delay = lock_delay);
        let locking = Setup::start(builder)?;
        let inhibitors = Arc::new(Mutex::new(Vec::new()));
        let handed = Arc::clone(&inhibitors);
        let inhibit = Arc::new(AtomicU8::new(0));
        let held = Arc::clone(&inhibit);
        let logind = Service::builder(LOGIND)
            .object_passing_fds(MANAGER_PATH, MANAGER_XML, move |call| {
                if call.method == "GetSession" {
                    let session = glib::variant::ObjectPath::try_from(SESSION_PATH).unwrap();
                    return Ok(Reply {
                        value: Some((session,).to_variant()),
                        fds: Vec::new(),
                    });
                }
                if call.method == "Suspend" {
                    return Ok(Reply {
                        value: None,
                        fds: Vec::new(),
                    });
                }
                if held
                    .compare_exchange(
                        HOLD_INHIBIT,
                        HOLDING_INHIBIT,
                        Ordering::SeqCst,
                        Ordering::SeqCst,
                    )
                    .is_ok()
                {
                    let until = Instant::now() + PATIENCE + Duration::from_secs(10);
                    while held.load(Ordering::SeqCst) == HOLDING_INHIBIT && Instant::now() < until {
                        thread::sleep(Duration::from_millis(20));
                    }
                }
                let (reader, writer) = rustix::pipe::pipe().unwrap();
                handed.lock().unwrap().push(reader);
                Ok(Reply {
                    value: Some((Handle(0),).to_variant()),
                    fds: vec![writer],
                })
            })
            .object_with_properties(
                SESSION_PATH,
                SESSION_XML,
                &[
                    ("LockedHint", false.to_variant()),
                    ("Active", true.to_variant()),
                ],
                |call, properties| {
                    if let Some((locked,)) = call.parameters.get::<(bool,)>() {
                        properties.set("LockedHint", locked.to_variant());
                    }
                    Ok(None)
                },
            )
            .start(locking.session.system_bus().address());
        let services = services(locking.session.system_bus().address());
        let daemon = locking.lock(&["--daemon"]);
        let daemon = Self {
            locking,
            logind,
            inhibitors,
            inhibit,
            daemon,
            services,
        };
        wait_until("the daemon holding sleep off", || daemon.inhibits() == 1);
        wait_until("the daemon asking for its session", || {
            !daemon.logind.calls_to("GetSession").is_empty()
        });
        Some(daemon)
    }

    fn inhibits(&self) -> usize {
        self.logind.calls_to("Inhibit").len()
    }

    fn released(&self) -> bool {
        let inhibitors = self.inhibitors.lock().unwrap();
        let Some(latest) = inhibitors.last() else {
            return false;
        };
        let mut polled = [PollFd::new(latest, PollFlags::IN)];
        poll(&mut polled, Some(&Timespec::default())).unwrap();
        polled[0].revents().contains(PollFlags::HUP)
    }

    fn hints(&self) -> Vec<bool> {
        self.logind
            .calls_to("SetLockedHint")
            .iter()
            .filter_map(|call| call.parameters.get::<(bool,)>())
            .map(|(locked,)| locked)
            .collect()
    }

    #[track_caller]
    fn wait_hint(&self, locked: bool, after: usize) {
        wait_until(&format!("the locked hint set {locked}"), || {
            self.hints().iter().skip(after).any(|&hint| hint == locked)
        });
    }

    fn emit_to_session(&self, signal: &str) {
        self.logind.emit(SESSION_PATH, SESSION, signal, None);
    }

    fn switch_away(&self) {
        let changed = HashMap::from([("Active".to_owned(), false.to_variant())]);
        self.logind.emit(
            SESSION_PATH,
            "org.freedesktop.DBus.Properties",
            "PropertiesChanged",
            Some(&(SESSION, changed, Vec::<String>::new()).to_variant()),
        );
    }

    fn prepare_for_sleep(&self, starting: bool) {
        self.logind.emit(
            MANAGER_PATH,
            MANAGER,
            "PrepareForSleep",
            Some(&(starting,).to_variant()),
        );
    }
}

impl std::ops::Deref for Daemon {
    type Target = Setup;

    fn deref(&self) -> &Setup {
        &self.locking
    }
}

#[test]
fn the_lock_is_not_open_to_tracing_or_a_core_dump() {
    let Some(daemon) = Daemon::start(60, 0) else {
        return;
    };
    // The kernel hands a process that may not be dumped over to root.
    let memory = format!("/proc/{}/mem", daemon.daemon.id());
    wait_until("the lock's memory closed to its user", || {
        fs::metadata(&memory).is_ok_and(|metadata| metadata.uid() == 0)
    });
}

#[test]
fn a_daemon_started_again_while_locked_locks_again() {
    let Some(mut daemon) = Daemon::start(60, 0) else {
        return;
    };
    daemon.emit_to_session("Lock");
    daemon.wait_hint(true, 0);
    daemon.wait_screen(Screen::Locked);
    let pid = rustix::process::Pid::from_raw(daemon.daemon.id().cast_signed()).unwrap();
    rustix::process::kill_process(pid, rustix::process::Signal::KILL).unwrap();
    let abandoned = |locking: &Setup| {
        let (width, _) = size(&locking.session);
        locking
            .session
            .compositor()
            .try_screenshot()
            .is_some_and(|shot| close_to(shot.pixel(width / 2, 100), ABANDONED, 4))
    };
    wait_until("the abandoned lock shown", || abandoned(&daemon));
    daemon.daemon = daemon.lock(&["--daemon"]);
    wait_until("the lock taken up again", || !abandoned(&daemon));
    daemon.session.compositor().settle();
    daemon.enter(PASSWORD);
    daemon.wait_screen(Screen::Desktop);
}

#[test]
fn a_second_daemon_is_refused() {
    let Some(daemon) = Daemon::start(1, 0) else {
        return;
    };
    let mut second = daemon.lock(&["--daemon"]);
    exits_with(&mut second, 1);
    second.wait_for("already running");
}

#[test]
fn idling_locks_and_input_keeps_it_away() {
    let Some(daemon) = Daemon::start(1, 0) else {
        return;
    };
    daemon.keep_busy(Duration::from_millis(2500));
    assert_eq!(daemon.screen(), Screen::Desktop);
    assert!(daemon.hints().is_empty());
    daemon.wait_hint(true, 0);
    daemon.awake_screen(Screen::Locked);
    daemon.enter(PASSWORD);
    daemon.wait_hint(false, 0);
    daemon.awake_screen(Screen::Desktop);
}

#[test]
fn logind_locks_and_unlocks() {
    let Some(daemon) = Daemon::start(1, 0) else {
        return;
    };
    daemon.keep_busy(Duration::from_millis(300));
    daemon.emit_to_session("Lock");
    daemon.awake_screen(Screen::Locked);
    daemon.emit_to_session("Unlock");
    daemon.awake_screen(Screen::Desktop);
}

#[test]
fn only_logind_unlocks() {
    let Some(daemon) = Daemon::start(60, 0) else {
        return;
    };
    let locker = daemon.logind.calls_to("GetSession")[0]
        .sender
        .clone()
        .expect("the daemon's name on the bus");
    let pretender = Service::builder("org.example.Pretender")
        .start(daemon.locking.session.system_bus().address());
    daemon.keep_busy(Duration::from_millis(300));
    daemon.emit_to_session("Lock");
    daemon.awake_screen(Screen::Locked);
    // Sent to the daemon alone, so that no rule of the bus keeps it away.
    pretender
        .connection()
        .emit_signal(Some(&locker), SESSION_PATH, SESSION, "Unlock", None)
        .expect("the signal sent");
    pretender
        .connection()
        .flush_sync(gio::Cancellable::NONE)
        .expect("the signal flushed");
    thread::sleep(Duration::from_secs(1));
    assert_eq!(daemon.screen(), Screen::Locked);
    daemon.emit_to_session("Unlock");
    daemon.awake_screen(Screen::Desktop);
}

#[test]
fn switching_away_locks() {
    let Some(daemon) = Daemon::start(60, 0) else {
        return;
    };
    daemon.keep_busy(Duration::from_millis(300));
    daemon.switch_away();
    daemon.wait_screen(Screen::Locked);
    daemon.wait_hint(true, 0);
}

#[test]
fn switching_away_can_be_left_unlocked() {
    let Some(daemon) = Daemon::start(60, 0) else {
        return;
    };
    (daemon.session.config())
        .update(|privacy: &mut Privacy| privacy.lock_on_switch_away = false)
        .expect("the privacy settings written");
    daemon.keep_busy(Duration::from_millis(300));
    daemon.switch_away();
    thread::sleep(Duration::from_secs(1));
    assert_eq!(daemon.screen(), Screen::Desktop);
    assert!(!daemon.hints().contains(&true));
}

const SLOW_FADE: Duration = Duration::from_millis(1600);

#[test]
fn it_locks_before_sleep_and_lets_sleep_go_only_then() {
    let Some(daemon) = Daemon::start_in(Session::builder().animated(0.25), 2, 0, |_| Vec::new())
    else {
        return;
    };
    let compositor = daemon.session.compositor();
    let hints = daemon.hints().len();
    // As the power button does: pressed, it asks for sleep, and it is let
    // go of once the displays are dark.
    compositor.key("x", KeyAction::Press);
    let asked = Instant::now();
    daemon.prepare_for_sleep(true);
    wait_until("sleep let go", || {
        if daemon.hints().len() > hints {
            assert!(
                !daemon.powered().contains(&true),
                "the lock held the session over lit displays"
            );
        }
        daemon.released()
    });
    assert!(
        asked.elapsed() < SLOW_FADE,
        "sleep waited {:?} for the lock to fade in",
        asked.elapsed()
    );
    daemon.wait_hint(true, hints);
    compositor.key("x", KeyAction::Release);
    // Woken without input, the displays stay dark.
    daemon.prepare_for_sleep(false);
    wait_until("sleep held off again", || daemon.inhibits() == 2);
    compositor.settle();
    assert_eq!(daemon.screen(), Screen::Off);
    // The press that wakes it shows the lock, never the desktop.
    compositor.key("x", KeyAction::Press);
    wait_until("the displays on", || !daemon.powered().contains(&false));
    assert_eq!(daemon.screen(), Screen::Locked);
    compositor.key("x", KeyAction::Release);
    // Lit by input since sleep, they still go off once idle.
    wait_until("the displays off once idle", || {
        !daemon.powered().contains(&true)
    });
}

#[test]
fn the_lock_answers_while_logind_takes_its_time_on_waking() {
    let Some(daemon) = Daemon::start(60, 0) else {
        return;
    };
    let compositor = daemon.session.compositor();
    daemon.prepare_for_sleep(true);
    wait_until("sleep let go", || daemon.released());
    daemon.inhibit.store(HOLD_INHIBIT, Ordering::SeqCst);
    daemon.prepare_for_sleep(false);
    wait_until("sleep asked to be held off again", || {
        daemon.inhibit.load(Ordering::SeqCst) == HOLDING_INHIBIT
    });
    daemon.awake_screen(Screen::Locked);
    compositor.settle();
    daemon.enter(PASSWORD);
    daemon.wait_screen(Screen::Desktop);
    daemon.inhibit.store(0, Ordering::SeqCst);
    wait_until("sleep held off again", || daemon.inhibits() == 2);
}

#[test]
fn an_invocation_by_hand_goes_to_the_daemon() {
    let Some(daemon) = Daemon::start(1, 0) else {
        return;
    };
    daemon.keep_busy(Duration::from_millis(300));
    let mut invocation = daemon.lock(&[]);
    daemon.awake_screen(Screen::Locked);
    assert!(invocation.running());
    daemon.enter(PASSWORD);
    exits_with(&mut invocation, 0);
    daemon.awake_screen(Screen::Desktop);
}

#[test]
fn with_locking_off_neither_idle_nor_sleep_locks() {
    let Some(daemon) = Daemon::start(1, 0) else {
        return;
    };
    (daemon.session.config())
        .update(|privacy: &mut Privacy| privacy.automatic_screen_lock = false)
        .expect("the privacy settings written");
    daemon.session.compositor().move_pointer(200, 200);
    thread::sleep(Duration::from_millis(2500));
    daemon.awake_screen(Screen::Desktop);
    assert!(!daemon.hints().contains(&true));
    daemon.prepare_for_sleep(true);
    wait_until("sleep let go", || daemon.released());
    assert!(!daemon.hints().contains(&true));
}

#[test]
fn displays_go_off_at_idle_and_the_lock_follows() {
    let Some(daemon) = Daemon::start(1, 2) else {
        return;
    };
    daemon.keep_busy(Duration::from_millis(300));
    wait_until("the displays off", || !daemon.powered().contains(&true));
    daemon.wait_hint(true, 0);
    daemon.session.compositor().move_pointer(330, 330);
    wait_until("the displays on", || !daemon.powered().contains(&false));
    daemon.awake_screen(Screen::Locked);
    daemon.enter(PASSWORD);
    daemon.awake_screen(Screen::Desktop);
}

#[test]
fn the_displays_dim_a_sixth_of_the_delay_before_they_go_off_at_idle() {
    let Some(daemon) = Daemon::start(6, 0) else {
        return;
    };
    let (width, _) = size(&daemon.session);
    let quarter = daemon.desktop.map(|channel| channel / 4);
    daemon.keep_busy(Duration::from_millis(300));
    let started = Instant::now();
    wait_until("the displays dimmed", || {
        daemon
            .session
            .compositor()
            .try_screenshot()
            .is_some_and(|shot| close_to(shot.pixel(width / 2, 100), quarter, 6))
    });
    assert!(
        started.elapsed() > Duration::from_secs(4),
        "dimmed too soon"
    );
    assert!(!daemon.powered().contains(&false), "off before dimmed");
    wait_until("the displays off", || !daemon.powered().contains(&true));
}

#[test]
fn a_visible_inhibitor_keeps_the_displays_on() {
    let Some(daemon) = Daemon::start(1, 2) else {
        return;
    };
    let inhibitor = Window::open(daemon.session.compositor(), "inhibitor");
    inhibitor.inhibit_idle(true);
    daemon.keep_busy(Duration::from_millis(300));
    thread::sleep(Duration::from_millis(1800));
    assert!(!daemon.powered().contains(&false));
    inhibitor.inhibit_idle(false);
    wait_until("the displays off once let go", || {
        !daemon.powered().contains(&true)
    });
}

#[test]
fn the_battery_s_delay_takes_over_once_unplugged() {
    const UPOWER_PATH: &str = "/org/freedesktop/UPower";
    const UPOWER_XML: &str = r#"<node><interface name="org.freedesktop.UPower">
  <property name="OnBattery" type="b" access="read"/>
</interface></node>"#;
    let Some(daemon) = Daemon::start_with(60, 0, |bus| {
        vec![
            Service::builder("org.freedesktop.UPower")
                .properties(
                    UPOWER_PATH,
                    UPOWER_XML,
                    &[("OnBattery", false.to_variant())],
                )
                .start(bus),
        ]
    }) else {
        return;
    };
    (daemon.session.config())
        .update(|power: &mut Power| power.idle_suspend_on_battery = 1)
        .expect("the power settings written");
    let suspends = || daemon.logind.calls_to("Suspend").len();
    daemon.session.compositor().move_pointer(200, 200);
    thread::sleep(Duration::from_secs(2));
    assert_eq!(suspends(), 0, "plugged in, it never suspends");
    daemon.services[0]
        .properties(UPOWER_PATH)
        .set("OnBattery", true.to_variant());
    wait_until("the machine suspended on battery", || suspends() == 1);
}

#[test]
fn what_plays_holds_suspending_off_until_it_stops() {
    let Some(daemon) = Daemon::start(60, 0) else {
        return;
    };
    let player = player(&daemon);
    thread::sleep(Duration::from_millis(500));
    (daemon.session.config())
        .update(|power: &mut Power| power.idle_suspend_plugged_in = 1)
        .expect("the power settings written");
    let suspends = || daemon.logind.calls_to("Suspend").len();
    daemon.session.compositor().move_pointer(200, 200);
    thread::sleep(Duration::from_millis(2500));
    assert_eq!(suspends(), 0, "playing, it stays awake");
    player
        .properties_of(PLAYER_PATH, "org.mpris.MediaPlayer2.Player")
        .set("PlaybackStatus", "Paused".to_variant());
    wait_until("the machine suspended once paused", || suspends() == 1);
}

#[test]
fn idling_suspends_once_asked_to() {
    let Some(daemon) = Daemon::start(60, 0) else {
        return;
    };
    let suspends = || daemon.logind.calls_to("Suspend").len();
    daemon.session.compositor().move_pointer(200, 200);
    thread::sleep(Duration::from_millis(1500));
    assert_eq!(suspends(), 0, "plugged in, it never suspends by default");
    (daemon.session.config())
        .update(|power: &mut Power| power.idle_suspend_plugged_in = 1)
        .expect("the power settings written");
    daemon.keep_busy(Duration::from_millis(1500));
    assert_eq!(suspends(), 0, "input keeps it awake");
    wait_until("the machine suspended", || suspends() == 1);
}

#[test]
fn a_tablet_sleeps_soon_after_its_screen_goes_dark() {
    let Some(daemon) = Daemon::start_on(DeviceType::Tablet) else {
        return;
    };
    let suspends = || daemon.logind.calls_to("Suspend").len();
    daemon.session.compositor().request(Request::OutputPower {
        output: None,
        on: false,
    });
    thread::sleep(Duration::from_secs(3));
    assert_eq!(
        suspends(),
        0,
        "it waits for the screen to be lit again at once"
    );
    wait_until("the tablet asleep", || suspends() == 1);
    daemon.logind.emit(
        MANAGER_PATH,
        MANAGER,
        "PrepareForSleep",
        Some(&(false,).to_variant()),
    );
    wait_until("the tablet asleep again", || suspends() == 2);
}

#[test]
fn a_tablet_lit_by_input_after_a_wake_stays_awake() {
    let Some(daemon) = Daemon::start_on(DeviceType::Tablet) else {
        return;
    };
    let suspends = || daemon.logind.calls_to("Suspend").len();
    let compositor = daemon.session.compositor();
    compositor.request(Request::OutputPower {
        output: None,
        on: false,
    });
    wait_until("the tablet asleep", || suspends() == 1);
    for asleep in [true, false] {
        daemon.logind.emit(
            MANAGER_PATH,
            MANAGER,
            "PrepareForSleep",
            Some(&(asleep,).to_variant()),
        );
    }
    thread::sleep(Duration::from_secs(1));
    compositor.move_pointer(200, 200);
    wait_until("the displays on", || !daemon.powered().contains(&false));
    thread::sleep(Duration::from_secs(7));
    assert_eq!(suspends(), 1, "it slept again while lit");
}

#[test]
fn a_computer_s_or_a_tablet_s_screen_lit_again_does_not_sleep() {
    for device in [DeviceType::Desktop, DeviceType::Tablet] {
        let Some(daemon) = Daemon::start_on(device) else {
            return;
        };
        let compositor = daemon.session.compositor();
        compositor.request(Request::OutputPower {
            output: None,
            on: false,
        });
        if device == DeviceType::Tablet {
            thread::sleep(Duration::from_secs(2));
            compositor.move_pointer(200, 200);
        }
        thread::sleep(Duration::from_secs(7));
        assert!(daemon.logind.calls_to("Suspend").is_empty(), "{device:?}");
    }
}

#[test]
fn idling_in_the_background_never_suspends() {
    let Some(daemon) = Daemon::start(60, 0) else {
        return;
    };
    (daemon.session.config())
        .update(|power: &mut Power| power.idle_suspend_plugged_in = 1)
        .expect("the power settings written");
    daemon
        .logind
        .properties(SESSION_PATH)
        .set("Active", false.to_variant());
    daemon.switch_away();
    thread::sleep(Duration::from_millis(2500));
    assert!(daemon.logind.calls_to("Suspend").is_empty());
}

#[test]
fn escape_turns_the_displays_off_once_nothing_is_typed() {
    let Some(daemon) = Daemon::start(60, 0) else {
        return;
    };
    daemon.emit_to_session("Lock");
    daemon.wait_screen(Screen::Locked);
    let compositor = daemon.session.compositor();
    compositor.settle();
    compositor.type_text("x");
    compositor.tap("Escape");
    thread::sleep(Duration::from_millis(500));
    assert!(
        !daemon.powered().contains(&false),
        "the first Escape only clears the password"
    );
    compositor.tap("Escape");
    wait_until("the displays off", || !daemon.powered().contains(&true));
    compositor.move_pointer(310, 310);
    wait_until("the displays on", || !daemon.powered().contains(&false));
    // Lit by input, they go off again on the next Escape.
    compositor.tap("Escape");
    wait_until("the displays off again", || {
        !daemon.powered().contains(&true)
    });
}

#[test]
fn two_taps_on_nothing_turn_the_displays_off() {
    let Some(daemon) = Daemon::start(60, 0) else {
        return;
    };
    let compositor = daemon.session.compositor();
    compositor.fake(Fake::Touchscreen(true));
    daemon.emit_to_session("Lock");
    daemon.wait_screen(Screen::Locked);
    compositor.settle();
    // Beside the clock and the prompt.
    let (x, y) = (60, 300);
    compositor.tap_touch(x, y);
    thread::sleep(Duration::from_millis(600));
    compositor.tap_touch(x, y);
    thread::sleep(Duration::from_millis(600));
    assert!(
        !daemon.powered().contains(&false),
        "taps far apart in time turned them off"
    );
    compositor.tap_touch(x, y);
    compositor.tap_touch(x, y);
    wait_until("the displays off", || !daemon.powered().contains(&true));
    compositor.tap_touch(x, y);
    wait_until("the displays on", || !daemon.powered().contains(&false));
}

#[test]
fn input_wakes_the_displays_after_the_daemon_dies() {
    let Some(mut daemon) = Daemon::start(1, 2) else {
        return;
    };
    daemon.keep_busy(Duration::from_millis(300));
    wait_until("the displays off", || !daemon.powered().contains(&true));
    daemon.daemon.terminate();
    daemon.session.compositor().move_pointer(370, 370);
    wait_until("the displays on", || !daemon.powered().contains(&false));
}

fn fprintd(locking: &Setup, fingers: &'static [&'static str]) -> Service {
    Service::builder(FPRINT)
        .object(FPRINT_MANAGER_PATH, FPRINT_MANAGER_XML, |_| {
            let reader = glib::variant::ObjectPath::try_from(READER_PATH).unwrap();
            Ok(Some((reader,).to_variant()))
        })
        .object_with_properties(
            READER_PATH,
            READER_XML,
            &[("scan-type", "press".to_variant())],
            move |call, _| match call.method.as_str() {
                "ListEnrolledFingers" if fingers.is_empty() => Err((
                    "net.reactivated.Fprint.Error.NoEnrolledPrints".to_owned(),
                    "no prints".to_owned(),
                )),
                "ListEnrolledFingers" => Ok(Some((fingers.to_vec(),).to_variant())),
                _ => Ok(None),
            },
        )
        .start(locking.session.system_bus().address())
}

fn verified(fprintd: &Service, result: &str) {
    fprintd.emit(
        READER_PATH,
        READER,
        "VerifyStatus",
        Some(&(result, true).to_variant()),
    );
}

#[track_caller]
fn wait_verifying(fprintd: &Service, times: usize) {
    wait_until(&format!("the reader verifying {times} times"), || {
        fprintd.calls_to("VerifyStart").len() == times
    });
}

#[test]
fn a_known_finger_ends_the_lock_and_a_stranger_s_does_not() {
    // A lock that exits leaves fprintd to let the reader go once it is off
    // the bus; the daemon stays to let it go itself.
    let Some(locking) = Daemon::start(0, 0) else {
        return;
    };
    let fprintd = fprintd(&locking, &["right-index-finger"]);
    let mut lock = locking.lock(&[]);
    locking.wait_screen(Screen::Locked);
    wait_verifying(&fprintd, 1);
    let user = glib::user_name().to_string_lossy().into_owned();
    assert_eq!(
        fprintd.calls_to("Claim")[0].parameters.get::<(String,)>(),
        Some((user,))
    );

    verified(&fprintd, "verify-no-match");
    wait_verifying(&fprintd, 2);
    assert_eq!(locking.screen(), Screen::Locked);
    assert!(lock.running());

    verified(&fprintd, "verify-match");
    exits_with(&mut lock, 0);
    locking.wait_screen(Screen::Desktop);
    wait_until("the reader let go", || {
        !fprintd.calls_to("Release").is_empty()
    });
}

#[test]
fn three_strange_fingers_leave_only_the_password() {
    let Some(locking) = Setup::start(Session::builder().system_bus()) else {
        return;
    };
    let fprintd = fprintd(&locking, &["right-index-finger"]);
    let mut lock = locking.lock(&[]);
    locking.wait_screen(Screen::Locked);
    for times in 1..=3 {
        wait_verifying(&fprintd, times);
        verified(&fprintd, "verify-no-match");
    }
    wait_until("the reader let go", || {
        !fprintd.calls_to("Release").is_empty()
    });
    assert_eq!(fprintd.calls_to("VerifyStart").len(), 3);
    assert!(lock.running());
    locking.session.compositor().settle();
    locking.enter(PASSWORD);
    exits_with(&mut lock, 0);
}

#[test]
fn the_password_lets_the_reader_go() {
    let Some(locking) = Daemon::start(0, 0) else {
        return;
    };
    let fprintd = fprintd(&locking, &["right-index-finger"]);
    let mut lock = locking.lock(&[]);
    locking.wait_screen(Screen::Locked);
    wait_verifying(&fprintd, 1);
    locking.session.compositor().settle();
    locking.enter(PASSWORD);
    exits_with(&mut lock, 0);
    wait_until("the reader let go", || {
        !fprintd.calls_to("Release").is_empty()
    });
    let methods: Vec<String> = fprintd
        .calls()
        .into_iter()
        .map(|call| call.method)
        .skip_while(|method| method != "VerifyStart")
        .collect();
    assert_eq!(methods, ["VerifyStart", "VerifyStop", "Release"]);
}

#[test]
fn a_user_with_no_prints_is_not_asked_for_a_finger() {
    let Some(locking) = Setup::start(Session::builder().system_bus()) else {
        return;
    };
    let fprintd = fprintd(&locking, &[]);
    let mut lock = locking.lock(&[]);
    locking.wait_screen(Screen::Locked);
    wait_until("the prints looked up", || {
        !fprintd.calls_to("ListEnrolledFingers").is_empty()
    });
    locking.session.compositor().settle();
    locking.enter(PASSWORD);
    exits_with(&mut lock, 0);
    assert!(fprintd.calls_to("Claim").is_empty());
}

fn player(locking: &Setup) -> Service {
    player_with(locking, None)
}

fn player_with(locking: &Setup, cover: Option<&str>) -> Service {
    let mut metadata = std::collections::HashMap::from([
        ("xesam:title", "A Song".to_variant()),
        ("xesam:artist", vec!["Someone"].to_variant()),
    ]);
    if let Some(cover) = cover {
        metadata.insert("mpris:artUrl", cover.to_variant());
    }
    Service::builder(PLAYER_NAME)
        .object_with_properties(
            PLAYER_PATH,
            APPLICATION_XML,
            &[("Identity", "Tester".to_variant())],
            |_, _| Ok(None),
        )
        .object_with_properties(
            PLAYER_PATH,
            PLAYER_XML,
            &[
                ("PlaybackStatus", "Playing".to_variant()),
                ("Metadata", metadata.to_variant()),
                ("CanPlay", true.to_variant()),
                ("CanPause", true.to_variant()),
                ("CanGoNext", true.to_variant()),
                ("CanGoPrevious", true.to_variant()),
            ],
            |_, _| Ok(None),
        )
        .start(locking.session.session_bus().address())
}

const PLAY_PAUSE: (i32, i32) = (576, 281);

#[test]
fn what_is_playing_can_be_paused_while_locked() {
    let Some(locking) = Setup::start(Session::builder()) else {
        return;
    };
    let player = player(&locking);
    let mut lock = locking.lock(&[]);
    locking.wait_screen(Screen::Locked);
    let compositor = locking.session.compositor();
    let (x, y) = PLAY_PAUSE;
    wait_until("the song on the lock", || {
        compositor.click(x, y);
        !player.calls_to("PlayPause").is_empty()
    });
    assert!(lock.running());
    compositor.settle();
    locking.enter(PASSWORD);
    exits_with(&mut lock, 0);
}

const COVER: [u8; 3] = [0xff, 0x00, 0xff];

fn cover_png() -> Vec<u8> {
    let mut png = Vec::new();
    let mut encoder = png::Encoder::new(&mut png, 32, 32);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(&COVER.repeat(32 * 32)).unwrap();
    writer.finish().unwrap();
    png
}

fn serving_cover() -> (String, Arc<AtomicUsize>) {
    let png = cover_png();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let taken = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&taken);
    thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            counted.fetch_add(1, Ordering::SeqCst);
            let mut request = [0; 4096];
            let _ = std::io::Read::read(&mut stream, &mut request);
            let mut answer = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\n\r\n",
                png.len()
            )
            .into_bytes();
            answer.extend_from_slice(&png);
            let _ = std::io::Write::write_all(&mut stream, &answer);
        }
    });
    (format!("http://{address}/cover.png"), taken)
}

#[test]
fn a_cover_in_a_file_of_the_player_is_shown() {
    let Some(locking) = Setup::start(Session::builder()) else {
        return;
    };
    let path = locking.session.directory().join("cover.png");
    fs::write(&path, cover_png()).unwrap();
    let _player = player_with(&locking, Some(&format!("file://{}", path.display())));
    let mut lock = locking.lock(&[]);
    locking.wait_screen(Screen::Locked);
    let (width, height) = size(&locking.session);
    wait_until("the cover on the lock", || {
        let image = locking.session.compositor().screenshot();
        let covered = (0..height)
            .step_by(2)
            .flat_map(|y| (0..width).step_by(2).map(move |x| (x, y)))
            .filter(|&(x, y)| image.pixel(x, y) == COVER)
            .count();
        covered > 100
    });
    locking.enter(PASSWORD);
    exits_with(&mut lock, 0);
}

/// An address a player names is fetched only when it is https, so that no
/// player can have the lock carry what it puts in one to anywhere.
#[test]
fn a_cover_at_a_plain_web_address_is_not_fetched() {
    let Some(locking) = Setup::start(Session::builder()) else {
        return;
    };
    let (url, taken) = serving_cover();
    let player = player_with(&locking, Some(&url));
    let mut lock = locking.lock(&[]);
    locking.wait_screen(Screen::Locked);
    let compositor = locking.session.compositor();
    let (x, y) = PLAY_PAUSE;
    wait_until("the song on the lock", || {
        compositor.click(x, y);
        !player.calls_to("PlayPause").is_empty()
    });
    compositor.settle();
    assert_eq!(taken.load(Ordering::SeqCst), 0, "the cover was fetched");
    locking.enter(PASSWORD);
    exits_with(&mut lock, 0);
}

const NOTIFICATIONS_NAME: &str = "org.freedesktop.Notifications";
const NOTIFICATIONS_PATH: &str = "/org/freedesktop/Notifications";
const NOTIFICATIONS: &str = "org.meridian.Notifications";
const NOTIFICATIONS_XML: &str = r#"<node><interface name="org.meridian.Notifications">
  <method name="LockScreen"><arg type="a(ssu)" direction="out"/></method>
  <signal name="Changed"/>
</interface></node>"#;

type Waiting = Arc<Mutex<Vec<(String, String, u32)>>>;

fn notifications(locking: &Setup, waiting: &Waiting) -> Service {
    let told = Arc::clone(waiting);
    Service::builder(NOTIFICATIONS_NAME)
        .object(NOTIFICATIONS_PATH, NOTIFICATIONS_XML, move |_| {
            Ok(Some((told.lock().unwrap().clone(),).to_variant()))
        })
        .start(locking.session.session_bus().address())
}

fn card_rows(locking: &Setup) -> usize {
    let (width, height) = size(&locking.session);
    let image = locking.session.compositor().screenshot();
    let sum = |pixel: [u8; 3]| pixel.iter().map(|&channel| i32::from(channel)).sum::<i32>();
    (0..height)
        .filter(|&y| {
            sum(image.pixel(width / 2 + 155, y)) > sum(image.pixel(width / 2 + 200, y)) + 20
        })
        .count()
}

#[test]
fn the_notifications_waiting_are_counted_while_locked() {
    let Some(locking) = Setup::start(Session::builder()) else {
        return;
    };
    let waiting = Waiting::default();
    let server = notifications(&locking, &waiting);
    let mut lock = locking.lock(&[]);
    locking.wait_screen(Screen::Locked);
    wait_until("the lock to ask", || {
        !server.calls_to("LockScreen").is_empty()
    });
    locking.session.compositor().settle();
    let none = card_rows(&locking);
    waiting
        .lock()
        .unwrap()
        .push(("Chat".to_owned(), String::new(), 3));
    server.emit(NOTIFICATIONS_PATH, NOTIFICATIONS, "Changed", None);
    wait_until("the count on the lock", || card_rows(&locking) > none + 20);
    locking.enter(PASSWORD);
    exits_with(&mut lock, 0);
}

#[test]
fn the_lock_shows_the_wallpaper_frosted() {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join("lock-wallpaper.png");
    // As large as a wallpaper, which takes a while to load.
    let (width, height) = (2560, 1440);
    // Green, but for a black band across the middle that the blur spreads.
    let pixels = (0..width * height)
        .flat_map(|index| {
            let row = index / width;
            if (640..800).contains(&row) {
                [0, 0, 0, 255]
            } else {
                [40, 200, 60, 255]
            }
        })
        .collect();
    Image {
        width,
        height,
        pixels,
    }
    .write_png(&path)
    .unwrap();
    let uri = format!("file://{}", path.display());
    let Some(locking) = Setup::start(
        Session::builder().config::<groups::Wallpaper>(move |wallpaper| wallpaper.show(&uri, "")),
    ) else {
        return;
    };
    let mut lock = locking.lock(&[]);
    locking.wait_screen(Screen::Locked);
    let (_, height) = size(&locking.session);
    let compositor = locking.session.compositor();
    let green = |[r, g, b]: [u8; 3]| g > r.saturating_add(40) && g > b.saturating_add(40);
    // From the first frame, not faded in over the backdrop.
    let first = compositor.screenshot().pixel(24, height - 24);
    assert!(green(first), "{first:?} before the wallpaper");
    compositor.settle();
    let shot = compositor.screenshot();
    // Dimmed below the desktop's.
    assert!(shot.pixel(24, height - 24)[1] < 200);
    // No hard edge where the band starts: the rows above it darken bit by
    // bit.
    let column: Vec<u8> = (0..height).map(|y| shot.pixel(24, y)[1]).collect();
    let steepest = column
        .windows(2)
        .map(|pair| pair[0].abs_diff(pair[1]))
        .max()
        .unwrap();
    assert!(steepest < 30, "a step of {steepest} in {column:?}");
    locking.enter(PASSWORD);
    exits_with(&mut lock, 0);
}

#[test]
fn the_wallpaper_follows_the_style_as_it_changes() {
    let solid = |name: &str, pixel: [u8; 4]| {
        let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        Image {
            width: 64,
            height: 64,
            pixels: vec![pixel; 64 * 64].into_iter().flatten().collect(),
        }
        .write_png(&path)
        .unwrap();
        format!("file://{}", path.display())
    };
    let light = solid("lock-light.png", [40, 200, 60, 255]);
    let dark = solid("lock-dark.png", [200, 40, 60, 255]);
    let Some(locking) = Setup::start(
        Session::builder()
            .config::<groups::Wallpaper>(move |wallpaper| wallpaper.show(&light, &dark)),
    ) else {
        return;
    };
    let mut lock = locking.lock(&[]);
    locking.wait_screen(Screen::Locked);
    let (width, height) = size(&locking.session);
    let compositor = locking.session.compositor();
    let green = |[r, g, b]: [u8; 3]| g > r.saturating_add(40) && g > b.saturating_add(40);
    let red = |[r, g, b]: [u8; 3]| r > g.saturating_add(40) && r > b.saturating_add(40);
    wait_until("the light picture", || {
        green(compositor.screenshot().pixel(width / 2, height / 2))
    });

    (locking.session.config())
        .update(|appearance: &mut groups::Appearance| appearance.style = groups::Style::Dark)
        .unwrap();
    wait_until("the dark picture", || {
        red(compositor.screenshot().pixel(width / 2, height / 2))
    });
    locking.enter(PASSWORD);
    exits_with(&mut lock, 0);
}

const BACKDROP: [u8; 3] = [0x1e, 0x1e, 0x24];

#[test]
fn without_a_wallpaper_the_backdrop_is_one_flat_colour() {
    let Some(locking) = Setup::start(Session::builder()) else {
        return;
    };
    let mut lock = locking.lock(&[]);
    locking.wait_screen(Screen::Locked);
    locking.session.compositor().settle();
    let (width, height) = size(&locking.session);
    let shot = locking.session.compositor().screenshot();
    for (x, y) in [
        (24, 24),
        (width / 2, height / 2 - 40),
        (width - 24, height / 3),
    ] {
        let pixel = shot.pixel(x, y);
        assert!(close_to(pixel, BACKDROP, 1), "{pixel:?} at {x},{y}");
    }
    locking.enter(PASSWORD);
    exits_with(&mut lock, 0);
}

/// Where the keyboard layout shows beside the password, and the second
/// layout in its menu, on the one display.
const LAYOUT: (i32, i32) = (661, 519);
const SECOND_LAYOUT: (i32, i32) = (662, 469);

fn two_layouts() -> SessionBuilder {
    Session::builder().config(|keyboard: &mut meridian_config::groups::Keyboard| {
        keyboard.layouts = vec!["us".to_owned(), "de".to_owned()];
    })
}

#[test]
fn the_layout_beside_the_password_switches_the_keyboard() {
    let Some(locking) = Setup::start(two_layouts()) else {
        return;
    };
    let mut lock = locking.lock(&[]);
    locking.wait_screen(Screen::Locked);
    let compositor = locking.session.compositor();
    compositor.settle();
    assert_eq!(compositor.keyboard_layouts(None).1, 1);
    compositor.click(LAYOUT.0, LAYOUT.1);
    thread::sleep(Duration::from_millis(500));
    compositor.click(SECOND_LAYOUT.0, SECOND_LAYOUT.1);
    wait_until("the second layout", || {
        compositor.keyboard_layouts(None).1 == 2
    });
    locking.enter(PASSWORD);
    exits_with(&mut lock, 0);
}

fn says_under_the_password(locking: &Setup) -> bool {
    let shot = locking.session.compositor().screenshot();
    let light = |[r, g, b]: [u8; 3]| u32::from(r) + u32::from(g) + u32::from(b);
    (548..578).any(|y| (380..580).any(|x| light(shot.pixel(x, y)) > light(BACKDROP) + 120))
}

#[test]
fn caps_lock_on_is_said_under_the_password() {
    let Some(locking) = Setup::start(Session::builder()) else {
        return;
    };
    let mut lock = locking.lock(&[]);
    locking.wait_screen(Screen::Locked);
    let compositor = locking.session.compositor();
    compositor.settle();
    assert!(!says_under_the_password(&locking));
    compositor.tap("Caps_Lock");
    wait_until("Caps Lock said", || says_under_the_password(&locking));
    compositor.tap("Caps_Lock");
    wait_until("Caps Lock no longer said", || {
        !says_under_the_password(&locking)
    });
    locking.enter(PASSWORD);
    exits_with(&mut lock, 0);
}

const UPOWER: &str = "org.freedesktop.UPower";
const DISPLAY_DEVICE_PATH: &str = "/org/freedesktop/UPower/devices/DisplayDevice";
const DEVICE_XML: &str = r#"<node><interface name="org.freedesktop.UPower.Device">
  <property name="IsPresent" type="b" access="read"/>
  <property name="Percentage" type="d" access="read"/>
  <property name="State" type="u" access="read"/>
</interface></node>"#;

fn shows_battery(locking: &Setup) -> bool {
    let shot = locking.session.compositor().screenshot();
    let light = |[r, g, b]: [u8; 3]| u32::from(r) + u32::from(g) + u32::from(b);
    (586..612).any(|y| (760..896).any(|x| light(shot.pixel(x, y)) > light(BACKDROP) + 120))
}

#[test]
fn the_battery_shows_in_the_corner_where_there_is_one() {
    let Some(locking) = Setup::start(Session::builder().system_bus()) else {
        return;
    };
    let mut lock = locking.lock(&[]);
    locking.wait_screen(Screen::Locked);
    locking.session.compositor().settle();
    assert!(!shows_battery(&locking));
    locking.enter(PASSWORD);
    exits_with(&mut lock, 0);

    let upower = Service::builder(UPOWER)
        .object_with_properties(
            DISPLAY_DEVICE_PATH,
            DEVICE_XML,
            &[
                ("IsPresent", true.to_variant()),
                ("Percentage", 80.0.to_variant()),
                // Discharging.
                ("State", 2u32.to_variant()),
            ],
            |_, _| Ok(None),
        )
        .start(locking.session.system_bus().address());
    let mut lock = locking.lock(&[]);
    locking.wait_screen(Screen::Locked);
    wait_until("the battery", || shows_battery(&locking));
    // Taken out while the lock is up.
    upower
        .properties(DISPLAY_DEVICE_PATH)
        .set("IsPresent", false.to_variant());
    wait_until("the battery gone", || !shows_battery(&locking));
    locking.enter(PASSWORD);
    exits_with(&mut lock, 0);
}

const POWER: (i32, i32) = (918, 599);
const POWER_MENU: (i32, i32) = (850, 549);
const POWER_ROWS: [(i32, i32); 3] = [(885, 549), (885, 513), (885, 477)];
const POWER_XML: &str = r#"<node><interface name="org.freedesktop.login1.Manager">
  <method name="Suspend"><arg type="b" direction="in"/></method>
  <method name="Reboot"><arg type="b" direction="in"/></method>
  <method name="PowerOff"><arg type="b" direction="in"/></method>
</interface></node>"#;

#[test]
fn the_lock_offers_only_suspend_and_never_lets_logind_ask() {
    let Some(locking) = Setup::start(Session::builder().system_bus()) else {
        return;
    };
    let logind = Service::builder(LOGIND)
        .object(MANAGER_PATH, POWER_XML, |_| Ok(None))
        .start(locking.session.system_bus().address());
    let mut lock = locking.lock(&[]);
    locking.wait_screen(Screen::Locked);
    let compositor = locking.session.compositor();
    compositor.settle();
    compositor.click(POWER.0, POWER.1);
    thread::sleep(Duration::from_millis(500));
    // Suspend comes last, so whatever else the rows asked for is in by then.
    for (x, y) in POWER_ROWS {
        compositor.click(x, y);
    }
    wait_until("asked to suspend", || {
        !logind.calls_to("Suspend").is_empty()
    });
    assert!(logind.calls_to("Reboot").is_empty());
    assert!(logind.calls_to("PowerOff").is_empty());
    let asked = logind.calls_to("Suspend")[0].parameters.get::<(bool,)>();
    assert_eq!(asked, Some((false,)));
    locking.enter(PASSWORD);
    exits_with(&mut lock, 0);
}

#[test]
fn a_menu_is_there_at_once_and_fades_out() {
    let Some(locking) = Setup::start(Session::builder().animated(1.0)) else {
        return;
    };
    let mut lock = locking.lock(&[]);
    locking.wait_screen(Screen::Locked);
    let compositor = locking.session.compositor();
    compositor.settle();
    let menu = || compositor.screenshot().pixel(POWER_MENU.0, POWER_MENU.1);
    compositor.click(POWER.0, POWER.1);
    let mut first = BACKDROP;
    wait_until("the power menu", || {
        first = menu();
        first != BACKDROP
    });
    thread::sleep(Duration::from_millis(500));
    let open = menu();
    assert_eq!(first, open, "the menu came in over time");
    compositor.click(POWER.0, POWER.1);
    let mut seen = Vec::new();
    wait_until("the power menu gone", || {
        seen.push(menu());
        seen.last() == Some(&BACKDROP)
    });
    assert!(
        seen.iter()
            .any(|&colour| colour != open && colour != BACKDROP),
        "the menu went at once: {seen:?}"
    );
    locking.enter(PASSWORD);
    exits_with(&mut lock, 0);
}

const SENSORS_PATH: &str = "/net/hadess/SensorProxy";
const SENSORS_XML: &str = r#"<node><interface name="net.hadess.SensorProxy">
  <method name="ClaimAccelerometer"/>
  <method name="ReleaseAccelerometer"/>
  <property name="HasAccelerometer" type="b" access="read"/>
  <property name="AccelerometerOrientation" type="s" access="read"/>
</interface></node>"#;

#[test]
fn the_lock_turns_with_the_display_and_still_unlocks() {
    let Some(locking) = Setup::start(Session::builder().system_bus()) else {
        return;
    };
    let sensors = Service::builder("net.hadess.SensorProxy")
        .object_with_properties(
            SENSORS_PATH,
            SENSORS_XML,
            &[
                ("HasAccelerometer", true.to_variant()),
                ("AccelerometerOrientation", "normal".to_variant()),
            ],
            |_, _| Ok(None),
        )
        .start(locking.session.system_bus().address());
    let mut lock = locking.lock(&[]);
    locking.wait_screen(Screen::Locked);

    let compositor = locking.session.compositor();
    sensors
        .properties(SENSORS_PATH)
        .set("AccelerometerOrientation", "left-up".to_variant());
    wait_until("the display standing", || {
        let (width, height) = size(&locking.session);
        width < height
    });
    // Drawn at the new size, it covers the display to every corner.
    wait_until("the lock fitted", || {
        compositor.try_screenshot().is_some_and(|shot| {
            let (right, bottom) = (shot.width.cast_signed() - 1, shot.height.cast_signed() - 1);
            [(0, 0), (right, 0), (0, bottom), (right, bottom)]
                .into_iter()
                .all(|(x, y)| shot.pixel(x, y) != [0, 0, 0])
        })
    });
    thread::sleep(Duration::from_millis(500));
    assert!(lock.running(), "it said {:?}", lock.heard());

    locking.enter(PASSWORD);
    exits_with(&mut lock, 0);
}

#[test]
fn screensaver_inhibit_holds_off_idle_until_uninhibit_or_caller_exit() {
    let Some(daemon) = Daemon::start(1, 0) else {
        return;
    };
    let bus = daemon.locking.session.session_bus();
    let observer = bus.connect();
    wait_until("org.freedesktop.ScreenSaver on the session bus", || {
        bus.has_owner(&observer, "org.freedesktop.ScreenSaver")
    });

    let caller = bus.connect();
    let (cookie,): (u32,) = caller
        .call_sync(
            Some("org.freedesktop.ScreenSaver"),
            "/org/freedesktop/ScreenSaver",
            "org.freedesktop.ScreenSaver",
            "Inhibit",
            Some(&("player", "playing").to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            5_000,
            gio::Cancellable::NONE,
        )
        .unwrap()
        .get()
        .unwrap();
    assert_ne!(cookie, 0);

    thread::sleep(Duration::from_millis(1_500));
    assert_eq!(daemon.locking.screen(), Screen::Desktop);

    // Another bus connection cannot release someone else's cookie.
    assert!(
        observer
            .call_sync(
                Some("org.freedesktop.ScreenSaver"),
                "/org/freedesktop/ScreenSaver",
                "org.freedesktop.ScreenSaver",
                "UnInhibit",
                Some(&(cookie,).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                5_000,
                gio::Cancellable::NONE,
            )
            .is_err()
    );

    // Take a second inhibition via the short /ScreenSaver path on a connection
    // that will leave the bus without calling UnInhibit.
    let transient = bus.connect();
    let (cookie2,): (u32,) = transient
        .call_sync(
            Some("org.freedesktop.ScreenSaver"),
            "/ScreenSaver",
            "org.freedesktop.ScreenSaver",
            "Inhibit",
            Some(&("video", "playback").to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            5_000,
            gio::Cancellable::NONE,
        )
        .unwrap()
        .get()
        .unwrap();
    assert_ne!(cookie2, 0);

    caller
        .call_sync(
            Some("org.freedesktop.ScreenSaver"),
            "/org/freedesktop/ScreenSaver",
            "org.freedesktop.ScreenSaver",
            "UnInhibit",
            Some(&(cookie,).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            5_000,
            gio::Cancellable::NONE,
        )
        .unwrap();

    // Still inhibited by `transient`.
    thread::sleep(Duration::from_millis(1_500));
    assert_eq!(daemon.locking.screen(), Screen::Desktop);

    // Dropping the caller's connection releases its inhibition automatically.
    transient.close_sync(gio::Cancellable::NONE).unwrap();
    drop(transient);
    daemon.locking.wait_screen(Screen::Off);
}

struct GatedFprintd {
    in_scan_type: std::sync::mpsc::Receiver<()>,
    released: std::sync::mpsc::Receiver<()>,
    verify_starts: Arc<std::sync::atomic::AtomicUsize>,
    _thread: thread::JoinHandle<()>,
}

fn serve_gated_fprintd(
    address: &str,
    ready_tx: &std::sync::mpsc::Sender<()>,
    scan_tx: &std::sync::mpsc::Sender<()>,
    rel_tx: &std::sync::mpsc::Sender<()>,
    starts: &std::sync::atomic::AtomicUsize,
) {
    let connection = zbus::blocking::connection::Builder::address(address)
        .expect("valid bus address")
        .build()
        .expect("gated fprintd connects");
    let messages = zbus::blocking::MessageIterator::from(&connection);
    connection
        .request_name(FPRINT)
        .expect("gated fprintd takes name");
    let _ = ready_tx.send(());
    let mut pending_scan_type: Option<zbus::Message> = None;
    for message in messages {
        let Ok(message) = message else {
            break;
        };
        if message.message_type() != zbus::message::Type::MethodCall {
            continue;
        }
        let member = message
            .header()
            .member()
            .map(|name| name.as_str().to_owned())
            .unwrap_or_default();
        match member.as_str() {
            "GetDefaultDevice" => {
                let path = zbus::zvariant::ObjectPath::from_static_str_unchecked(READER_PATH);
                let _ = connection.reply(&message.header(), &(path,));
            }
            "ListEnrolledFingers" => {
                let _ = connection.reply(&message.header(), &(vec!["right-index-finger"],));
            }
            "Get" => {
                pending_scan_type = Some(message);
                let _ = scan_tx.send(());
            }
            "Release" => {
                let _ = connection.reply(&message.header(), &());
                if let Some(pending) = pending_scan_type.take() {
                    let value = zbus::zvariant::Value::from("press");
                    let _ = connection.reply(&pending.header(), &(value,));
                }
                let _ = rel_tx.send(());
            }
            "VerifyStart" => {
                starts.fetch_add(1, Ordering::SeqCst);
                let _ = connection.reply(&message.header(), &());
            }
            _ => {
                let _ = connection.reply(&message.header(), &());
            }
        }
    }
}

fn spawn_gated_fprintd(address: &str) -> GatedFprintd {
    let address = address.to_owned();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let (scan_tx, scan_rx) = std::sync::mpsc::channel();
    let (rel_tx, rel_rx) = std::sync::mpsc::channel();
    let verify_starts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let starts = Arc::clone(&verify_starts);
    let handle = thread::spawn(move || {
        serve_gated_fprintd(&address, &ready_tx, &scan_tx, &rel_tx, &starts);
    });
    ready_rx
        .recv_timeout(PATIENCE)
        .expect("gated fprintd ready");
    GatedFprintd {
        in_scan_type: scan_rx,
        released: rel_rx,
        verify_starts,
        _thread: handle,
    }
}

#[test]
fn stopping_reader_during_scan_type_does_not_call_verify_start() {
    let Some(daemon) = Daemon::start(0, 0) else {
        return;
    };
    let fprintd = spawn_gated_fprintd(daemon.locking.session.system_bus().address());

    daemon.emit_to_session("Lock");
    daemon.locking.wait_screen(Screen::Locked);
    fprintd
        .in_scan_type
        .recv_timeout(PATIENCE)
        .expect("reader asked for scan-type");

    daemon.emit_to_session("Unlock");
    daemon.locking.wait_screen(Screen::Desktop);
    fprintd
        .released
        .recv_timeout(PATIENCE)
        .expect("reader released");

    thread::sleep(Duration::from_millis(200));
    assert_eq!(
        fprintd.verify_starts.load(Ordering::SeqCst),
        0,
        "VerifyStart must not run after stop/Release"
    );
}

#[test]
fn stale_fingerprint_match_does_not_unlock_next_lock() {
    let Some(daemon) = Daemon::start(0, 0) else {
        return;
    };
    let fprintd = fprintd(&daemon.locking, &["right-index-finger"]);

    for round in 0..8 {
        let starts_before = fprintd.calls_to("VerifyStart").len();
        daemon.emit_to_session("Lock");
        daemon.locking.wait_screen(Screen::Locked);
        wait_verifying(&fprintd, starts_before + 1);

        // Emit Unlock, Lock, and VerifyStatus back-to-back so a stale match
        // from the ended lock can arrive after the next lock has started.
        daemon.emit_to_session("Unlock");
        daemon.emit_to_session("Lock");
        for _ in 0..4 {
            verified(&fprintd, "verify-match");
        }

        thread::sleep(Duration::from_millis(300));
        assert_eq!(
            daemon.locking.screen(),
            Screen::Locked,
            "stale fingerprint match from round {round} unlocked the following lock"
        );

        daemon.emit_to_session("Unlock");
        daemon.locking.wait_screen(Screen::Desktop);
    }
}
