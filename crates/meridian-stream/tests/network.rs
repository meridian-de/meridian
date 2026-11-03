//! A stream between two compositors over the loopback, pairing and all.
//!
//! Connecting needs a PAM service that knows a word; where `/etc/pam.d` has none
//! called `meridian-stream-test`, taking only "right horse", these are skipped.

#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

use std::{
    fs,
    io::{BufRead, BufReader, Write},
    net::UdpSocket,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use glib::prelude::ToVariant;
use meridian::control::{PlugMode, Request};
use meridian_testing::{Compositor, Fake, Input, KeyAction, Service, Session, TouchAction, Window};

#[path = "../../meridian/tests/support/screencopy.rs"]
#[expect(dead_code, reason = "only part of the helper is of use here")]
mod screencopy;

const PROGRAM: &str = env!("CARGO_BIN_EXE_meridian-stream");
const SERVICE: &str = "meridian-stream-test";
const RIGHT: &str = "right horse";
const DEFAULT_SINK: &str = "default.configured.audio.sink";

fn can_check_passwords() -> bool {
    Path::new("/etc/pam.d").join(SERVICE).exists()
}

fn free_port() -> u16 {
    UdpSocket::bind(("127.0.0.1", 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

struct Machine {
    session: Session,
    data: PathBuf,
}

impl Machine {
    fn start(name: &str) -> Self {
        Self::start_with(name, Session::start())
    }

    fn start_with(name: &str, session: Session) -> Self {
        let data = session.directory().join(name);
        fs::create_dir_all(&data).unwrap();
        Self { session, data }
    }

    fn start_with_speakers(name: &str) -> Self {
        let session = Session::builder().pipewire().start();
        let data = session.directory().join(name);
        fs::create_dir_all(&data).unwrap();
        let machine = Self { session, data };
        machine.pipewire(
            "pw-cli",
            &[
                "create-node",
                "adapter",
                "{ factory.name=support.null-audio-sink node.name=speakers \
                 media.class=Audio/Sink object.linger=true audio.position=[FL FR] }",
            ],
        );
        machine.pipewire(
            "pw-metadata",
            &[
                "-n",
                "default",
                "0",
                DEFAULT_SINK,
                "{\"name\":\"speakers\"}",
                "Spa:String:JSON",
            ],
        );
        machine
    }

    fn pipewire(&self, program: &str, args: &[&str]) {
        let status = self
            .session
            .command(program)
            .args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "{program} {args:?} failed");
    }

    fn wait_for_default_sink(&self, wanted: &str) {
        let started = Instant::now();
        let mut said = String::new();
        while started.elapsed() < Duration::from_secs(15) {
            let output = self
                .session
                .command("pw-metadata")
                .args(["-n", "default", "0", DEFAULT_SINK])
                .output()
                .unwrap();
            said = String::from_utf8_lossy(&output.stdout).into_owned();
            if said.contains(&format!("\"name\":\"{wanted}\"")) {
                return;
            }
            thread::sleep(Duration::from_millis(50));
        }
        panic!("the default sink never became {wanted}: {said}");
    }

    fn stream(&self, args: &[&str]) -> Command {
        let mut command = self.session.command(PROGRAM);
        command.env("XDG_DATA_HOME", &self.data).args(args);
        if let Ok(filter) = std::env::var("RUST_LOG") {
            command.env("RUST_LOG", filter);
        }
        command
    }
}

struct Killed(Child);

impl Drop for Killed {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn pair(pc: &Machine, client: &Machine, port: u16) {
    let mut showing = pc
        .stream(&["pair-show", "--port", &port.to_string()])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("showing a code");
    let mut code = String::new();
    BufReader::new(showing.stdout.take().unwrap())
        .read_line(&mut code)
        .unwrap();
    assert_eq!(code.trim().len(), 6, "{code:?}");
    enter(client, port, &code).expect("paired");
    let shown = showing.wait_with_output().unwrap();
    assert!(shown.status.success(), "{shown:?}");
}

fn enter(client: &Machine, port: u16, code: &str) -> Result<(), String> {
    let mut entering = client
        .stream(&["pair-enter", &format!("127.0.0.1:{port}")])
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("entering a code");
    entering
        .stdin
        .take()
        .unwrap()
        .write_all(code.as_bytes())
        .unwrap();
    let output = entering.wait_with_output().unwrap();
    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).into_owned())
    }
}

fn serve(pc: &Machine, port: u16, extra: &[&str]) -> Killed {
    let mut with_display = vec!["--output", "HEADLESS-1"];
    with_display.extend(extra);
    serve_session(pc, port, &with_display)
}

fn serve_session(pc: &Machine, port: u16, extra: &[&str]) -> Killed {
    let log = pc.data.join("serve.log");
    let mut args = vec![
        "serve",
        "--pam-service",
        SERVICE,
        "--log",
        log.to_str().unwrap(),
    ];
    let port = port.to_string();
    args.extend(["--port", &port]);
    args.extend(extra);
    let said = fs::File::create(pc.data.join("said")).unwrap();
    Killed(
        pc.stream(&args)
            .stdout(Stdio::null())
            .stderr(said)
            .spawn()
            .expect("the PC serves"),
    )
}

fn connect(client: &Machine, port: u16, extra: &[&str], password: &str) -> Killed {
    let address = format!("127.0.0.1:{port}");
    let mut args = vec!["connect", &address];
    args.extend(extra);
    let said = fs::File::create(client.data.join("said")).unwrap();
    let mut child = client
        .stream(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(said)
        .spawn()
        .expect("the client connects");
    let input = child.stdin.as_mut().unwrap();
    writeln!(input, "{password}").unwrap();
    // Closed, for a wrong word asked for again to end at no more input.
    if password != RIGHT {
        drop(child.stdin.take());
    }
    Killed(child)
}

fn wait_for_colour(pc: &Machine, client: &Machine, wanted: [u8; 3]) {
    let started = Instant::now();
    let mut last = [0; 3];
    while started.elapsed() < Duration::from_secs(10) {
        let shot = client.session.compositor().screenshot();
        last = shot.pixel(
            i32::try_from(shot.width / 2).unwrap(),
            i32::try_from(shot.height / 2).unwrap(),
        );
        if last
            .iter()
            .zip(wanted)
            .all(|(got, want)| got.abs_diff(want) <= 16)
        {
            return;
        }
        thread::sleep(Duration::from_millis(50));
    }
    let said =
        |machine: &Machine| fs::read_to_string(machine.data.join("said")).unwrap_or_default();
    let log = fs::read_to_string(pc.data.join("serve.log")).unwrap_or_default();
    let tail: Vec<_> = log.lines().rev().take(6).collect();
    panic!(
        "the client's middle stayed {last:?}, not {wanted:?}\nthe PC: {}\nthe client: {}\n{tail:#?}",
        said(pc),
        said(client),
    );
}

fn lines_with(path: &Path, field: &str) -> Vec<String> {
    fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter(|line| line.contains(field))
        .map(str::to_owned)
        .collect()
}

#[test]
fn a_wrong_code_does_not_pair() {
    let (pc, client) = (Machine::start("pc"), Machine::start("client"));
    let port = free_port();
    let mut showing = pc
        .stream(&["pair-show", "--port", &port.to_string()])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("showing a code");
    let mut code = String::new();
    BufReader::new(showing.stdout.take().unwrap())
        .read_line(&mut code)
        .unwrap();
    let wrong = if code.trim() == "000000" {
        "000001"
    } else {
        "000000"
    };
    let said = enter(&client, port, wrong).unwrap_err();
    assert!(said.contains("wrong"), "{said}");
    assert!(!client.data.join("meridian-stream/pcs").exists());
    assert!(!pc.data.join("meridian-stream/devices").exists());
    let _ = showing.kill();
    let _ = showing.wait();
}

#[test]
fn keys_are_kept_where_only_the_user_can_read_them() {
    use std::os::unix::fs::PermissionsExt;
    let (pc, client) = (Machine::start("pc"), Machine::start("client"));
    pair(&pc, &client, free_port());
    for machine in [&pc, &client] {
        let key = machine.data.join("meridian-stream/identity");
        let mode = fs::metadata(key).unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0, "{mode:o}");
    }
}

#[test]
fn a_device_that_was_not_paired_is_not_asked_for_the_password() {
    if !can_check_passwords() {
        return;
    }
    let (pc, stranger) = (Machine::start("pc"), Machine::start("stranger"));
    let port = free_port();
    let _serving = serve(&pc, port, &[]);
    thread::sleep(Duration::from_millis(200));
    let mut connecting = connect(&stranger, port, &[], "anything");
    let status = connecting.0.wait().unwrap();
    let said = fs::read_to_string(stranger.data.join("said")).unwrap();
    assert!(!status.success());
    // It stops at this end: it knows no such PC, and says nothing to it.
    assert!(
        said.contains("not one this device is paired with"),
        "{said}"
    );
}

#[test]
fn a_wrong_password_shows_nothing() {
    if !can_check_passwords() {
        return;
    }
    let (pc, client) = (Machine::start("pc"), Machine::start("client"));
    pair(&pc, &client, free_port());
    let window = Window::open(pc.session.compositor(), "secret");
    window.paint(0xff0000);
    pc.session.compositor().settle();
    let port = free_port();
    let _serving = serve(&pc, port, &[]);
    thread::sleep(Duration::from_millis(200));
    let mut connecting = connect(&client, port, &[], "wrong horse");
    let status = connecting.0.wait().unwrap();
    assert!(!status.success());
    assert!(lines_with(&pc.data.join("serve.log"), "picture").is_empty());
}

fn stream_comes_through(extra: &[&str], connect_extra: &[&str]) -> Option<Vec<String>> {
    if !can_check_passwords() {
        return None;
    }
    let (pc, client) = (Machine::start("pc"), Machine::start("client"));
    pair(&pc, &client, free_port());
    let window = Window::open(pc.session.compositor(), "stream");
    window.paint(0xff0000);
    pc.session.compositor().settle();
    let port = free_port();
    let _serving = serve(&pc, port, extra);
    thread::sleep(Duration::from_millis(200));
    let _connecting = connect(&client, port, connect_extra, RIGHT);
    thread::sleep(Duration::from_millis(500));
    for step in 0..150 {
        window.paint(0xc0_0000 + (step % 16) * 0x04_0000);
        thread::sleep(Duration::from_millis(16));
    }
    window.paint(0x0000ff);
    wait_for_colour(&pc, &client, [0, 0, 255]);
    Some(lines_with(&pc.data.join("serve.log"), "picture"))
}

#[test]
fn a_paired_device_with_the_password_sees_the_display() {
    let Some(lines) = stream_comes_through(&[], &[]) else {
        return;
    };
    assert!(lines.len() > 50, "{} pictures", lines.len());
    assert!(lines[0].contains("key=1"), "{}", lines[0]);
}

#[test]
fn a_stream_comes_through_in_rgb_too() {
    stream_comes_through(&[], &["--rgb"]);
}

#[test]
fn a_still_display_is_coded_finer_until_nothing_is_left_to_add() {
    if !can_check_passwords() {
        return;
    }
    let (pc, client) = (Machine::start("pc"), Machine::start("client"));
    pair(&pc, &client, free_port());
    let window = Window::open(pc.session.compositor(), "stream");
    window.paint(0x0000ff);
    pc.session.compositor().settle();
    let port = free_port();
    let _serving = serve(&pc, port, &[]);
    thread::sleep(Duration::from_millis(200));
    let _connecting = connect(&client, port, &[], RIGHT);
    wait_for_colour(&pc, &client, [0, 0, 255]);
    let log = pc.data.join("serve.log");
    let started = Instant::now();
    let mut lines = lines_with(&log, "picture");
    while started.elapsed() < Duration::from_secs(10) {
        thread::sleep(Duration::from_millis(500));
        let later = lines_with(&log, "picture");
        let still = later.len() == lines.len();
        lines = later;
        if still {
            break;
        }
    }
    let quantizer = |line: &str| -> Option<i32> {
        line.split(' ')
            .find_map(|part| part.strip_prefix("qp="))?
            .parse()
            .ok()
    };
    let refined: Vec<i32> = lines
        .iter()
        .filter(|line| line.contains("refines=1"))
        .filter_map(|line| quantizer(line))
        .collect();
    let (Some(&finest), Some(last)) = (refined.iter().min(), lines.last()) else {
        panic!("nothing was refined: {lines:#?}");
    };
    assert!(last.contains("refines=1"), "{lines:#?}");
    assert_eq!(quantizer(last), Some(finest), "{lines:#?}");
}

fn quality_level(pc: &Machine) -> (u32, u32) {
    let said = fs::read_to_string(pc.data.join("said")).unwrap();
    let line = said
        .lines()
        .rfind(|line| line.contains("quality level"))
        .unwrap_or_else(|| panic!("no quality level was said: {said}"));
    let words: Vec<&str> = line.split_whitespace().collect();
    let at = words.iter().position(|&word| word == "level").unwrap();
    (
        words[at + 1].parse().unwrap(),
        words[at + 3].parse().unwrap(),
    )
}

#[test]
fn pictures_are_coded_at_the_encoders_best_or_quickest_as_asked() {
    if !can_check_passwords() {
        return;
    }
    let (pc, client) = (Machine::start("pc"), Machine::start("client"));
    pair(&pc, &client, free_port());
    let window = Window::open(pc.session.compositor(), "stream");
    window.paint(0x00ff00);
    pc.session.compositor().settle();
    for (asked, best) in [("faster", false), ("sharper", true)] {
        let port = free_port();
        let _serving = serve(&pc, port, &[]);
        thread::sleep(Duration::from_millis(200));
        let _connecting = connect(&client, port, &["--quality", asked], RIGHT);
        wait_for_colour(&pc, &client, [0, 255, 0]);
        let (level, levels) = quality_level(&pc);
        let wanted = if best { levels - 1 } else { 0 };
        assert_eq!(level, wanted, "{asked}: level {level} of {levels}");
    }
}

#[test]
fn a_display_too_tall_to_code_turned_comes_in_its_own_rows() {
    if !can_check_passwords() {
        return;
    }
    let pc = Machine::start_with("pc", Session::builder().size(2880, 1800).start());
    let client = Machine::start("client");
    pair(&pc, &client, free_port());
    let window = Window::open(pc.session.compositor(), "stream");
    window.paint(0x0040_80c0);
    pc.session.compositor().settle();
    let port = free_port();
    let _serving = serve(&pc, port, &[]);
    thread::sleep(Duration::from_millis(200));
    let _connecting = connect(&client, port, &["--turn", "270"], RIGHT);
    wait_for_colour(&pc, &client, [0x40, 0x80, 0xc0]);
    let pc_said = fs::read_to_string(pc.data.join("said")).unwrap_or_default();
    let said = fs::read_to_string(client.data.join("said")).unwrap_or_default();
    if pc_said.contains("pictures go in the display's rows") {
        assert!(said.contains("pictures of 2880x1800"), "{said}");
        assert!(said.contains("they are turned here"), "{said}");
    } else {
        assert!(said.contains("pictures of 1800x2880"), "{said}");
    }
}

#[test]
fn a_loss_too_much_to_recover_from_goes_around_without_a_key_picture() {
    // Half of everything: a picture of one shard and its two recovery shards,
    // as a window of one color comes to, is lost one time in eight.
    let Some(lines) = stream_comes_through(&["--lose-hundredths", "5000"], &[]) else {
        return;
    };
    let around = lines
        .iter()
        .filter(|line| {
            let field = |name: &str| -> Option<i64> {
                line.split(' ')
                    .find_map(|part| part.strip_prefix(name))?
                    .parse()
                    .ok()
            };
            match (field("n="), field("refers=")) {
                (Some(number), Some(refers)) => refers != number - 1,
                _ => false,
            }
        })
        .count();
    assert!(around > 0, "{lines:#?}");
}

struct Streaming {
    pc: Machine,
    client: Machine,
    window: Window,
    _serving: Killed,
    _connecting: Killed,
}

const KEY_A: u32 = 30;
const KEY_B: u32 = 48;
const KEY_C: u32 = 46;
const KEY_LEFTMETA: u32 = 125;
const BTN_LEFT: u32 = 0x110;

fn streaming() -> Option<Streaming> {
    if !can_check_passwords() {
        return None;
    }
    let (pc, client) = (Machine::start("pc"), Machine::start("client"));
    pair(&pc, &client, free_port());
    let window = Window::open(pc.session.compositor(), "stream");
    window.paint(0x0000ff);
    pc.session.compositor().settle();
    let port = free_port();
    let serving = serve(&pc, port, &[]);
    thread::sleep(Duration::from_millis(200));
    let connecting = connect(&client, port, &[], RIGHT);
    client.session.compositor().fake(Fake::Touchscreen(true));
    wait_for_colour(&pc, &client, [0, 0, 255]);
    client.session.compositor().settle();
    Some(Streaming {
        pc,
        client,
        window,
        _serving: serving,
        _connecting: connecting,
    })
}

impl Streaming {
    fn hands(&self) -> &Compositor {
        self.client.session.compositor()
    }

    fn wait_for_input(&self, what: &str, looked_for: impl Fn(&Input) -> bool) {
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(5) {
            if self.window.input().iter().any(&looked_for) {
                return;
            }
            thread::sleep(Duration::from_millis(5));
        }
        let said =
            |machine: &Machine| fs::read_to_string(machine.data.join("said")).unwrap_or_default();
        panic!(
            "{what} never reached the PC: {:#?}\nthe PC said: {}\nthe client said: {}",
            self.window.input(),
            said(&self.pc),
            said(&self.client),
        );
    }

    fn window_place(&self) -> (i32, i32, i32, i32) {
        let info = self.pc.session.compositor().wait_window("stream");
        (info.x, info.y, info.width, info.height)
    }

    fn key_stays_here(&self, keysym: &str, code: u32) {
        self.hands().tap(keysym);
        self.hands().settle();
        thread::sleep(Duration::from_millis(300));
        assert!(
            !self.window.keys().contains(&code),
            "{:?}",
            self.window.input()
        );
    }
}

fn super_insert(streaming: &Streaming) {
    streaming.hands().chord(&["Super_L", "Insert"]);
    streaming.hands().settle();
}

#[test]
fn the_stream_is_a_workspace_of_its_own_after_the_last() {
    let Some(streaming) = streaming() else {
        return;
    };
    let hands = streaming.hands();
    assert_eq!((hands.workspaces(), hands.shown_workspace()), (2, 2));
}

#[test]
fn a_stream_not_shown_is_sent_nothing_until_it_is_shown_again() {
    let Some(streaming) = streaming() else {
        return;
    };
    let hands = streaming.hands();
    hands.show_workspace(1);
    hands.settle();
    thread::sleep(Duration::from_millis(300));
    let log = streaming.pc.data.join("serve.log");
    let before = lines_with(&log, "picture").len();
    for step in 0..30 {
        streaming.window.paint(0x00_8000 + step);
        thread::sleep(Duration::from_millis(16));
    }
    thread::sleep(Duration::from_millis(300));
    let sent = lines_with(&log, "picture").len() - before;
    assert!(sent <= 1, "{sent} pictures sent to a stream not shown");
    streaming.window.paint(0x00ff00);
    hands.show_workspace(2);
    wait_for_colour(&streaming.pc, &streaming.client, [0, 255, 0]);
}

#[test]
fn a_stream_not_shown_plays_on_slowly_with_live_previews() {
    let Some(streaming) = streaming() else {
        return;
    };
    assert!(
        streaming
            .client
            .session
            .command("gsettings")
            .args(["set", "org.meridian.stream", "live-previews", "true"])
            .status()
            .unwrap()
            .success()
    );
    let hands = streaming.hands();
    hands.show_workspace(1);
    hands.settle();
    thread::sleep(Duration::from_millis(300));
    let log = streaming.pc.data.join("serve.log");
    let before = lines_with(&log, "picture").len();
    for step in 0..120 {
        streaming.window.paint(0x00_8000 + step);
        thread::sleep(Duration::from_millis(16));
    }
    let sent = lines_with(&log, "picture").len() - before;
    assert!(
        (3..=40).contains(&sent),
        "{sent} pictures sent for a live preview"
    );
}

#[test]
fn keys_pressed_on_the_client_are_pressed_on_the_pc() {
    let Some(streaming) = streaming() else {
        return;
    };
    streaming.hands().tap("a");
    streaming.window.wait_key(KEY_A);
    streaming.wait_for_input("the key let go of", |input| {
        matches!(
            input,
            Input::Key {
                code: KEY_A,
                pressed: false
            }
        )
    });
}

#[test]
fn the_pointer_goes_where_it_is_on_the_client_and_clicks_there() {
    let Some(streaming) = streaming() else {
        return;
    };
    let (x, y, width, height) = streaming.window_place();
    let (at_x, at_y) = (x + width / 2, y + height / 2);
    streaming.hands().click(at_x, at_y);
    streaming.wait_for_input("the place", |input| {
        matches!(*input, Input::Motion { x: got_x, y: got_y }
            if (got_x - f64::from(width / 2)).abs() <= 2.0
                && (got_y - f64::from(height / 2)).abs() <= 2.0)
    });
    streaming.wait_for_input("the button", |input| {
        matches!(
            input,
            Input::Button {
                code: BTN_LEFT,
                pressed: true
            }
        )
    });
    streaming.wait_for_input("the button let go of", |input| {
        matches!(
            input,
            Input::Button {
                code: BTN_LEFT,
                pressed: false
            }
        )
    });
}

#[test]
fn scrolling_on_the_client_scrolls_on_the_pc() {
    let Some(streaming) = streaming() else {
        return;
    };
    let (x, y, width, height) = streaming.window_place();
    streaming
        .hands()
        .move_pointer(x + width / 2, y + height / 2);
    streaming.hands().settle();
    streaming.hands().scroll(0.0, 30.0);
    streaming.wait_for_input(
        "the scroll",
        |input| matches!(*input, Input::Axis { vertical: true, value } if value > 0.0),
    );
}

#[test]
fn a_finger_on_the_client_touches_the_pc_where_it_is() {
    let Some(streaming) = streaming() else {
        return;
    };
    let (x, y, width, height) = streaming.window_place();
    streaming.hands().tap_touch(x + width / 2, y + height / 2);
    streaming.wait_for_input("the finger", |input| {
        matches!(*input, Input::TouchDown { x: got_x, y: got_y }
            if (got_x - f64::from(width / 2)).abs() <= 2.0
                && (got_y - f64::from(height / 2)).abs() <= 2.0)
    });
    streaming.wait_for_input("the finger lifted", |input| matches!(input, Input::TouchUp));
}

#[test]
fn a_gesture_on_the_client_is_a_gesture_on_the_pc() {
    let Some(streaming) = streaming() else {
        return;
    };
    let hands = streaming.hands();
    let pc = streaming.pc.session.compositor();
    hands.touch_drag(
        &[
            ((300, 500), (300, 200)),
            ((400, 500), (400, 200)),
            ((500, 500), (500, 200)),
        ],
        false,
    );
    let started = Instant::now();
    while !pc.overview_shown() {
        assert!(started.elapsed() < Duration::from_secs(5), "not on the PC");
        thread::sleep(Duration::from_millis(20));
    }
    assert!(!hands.overview_shown());
}

#[test]
fn super_insert_opens_the_overview_here_and_closes_it_onto_the_stream() {
    let Some(streaming) = streaming() else {
        return;
    };
    super_insert(&streaming);
    assert!(streaming.hands().overview_shown());
    streaming.key_stays_here("b", KEY_B);
    super_insert(&streaming);
    assert!(!streaming.hands().overview_shown());
    streaming.hands().tap("c");
    streaming.window.wait_key(KEY_C);
    assert!(
        !streaming.window.keys().contains(&KEY_LEFTMETA),
        "the shortcut itself stays on the client: {:?}",
        streaming.window.input()
    );
}

#[test]
fn super_alone_is_pressed_on_the_pc_and_not_on_the_client() {
    let Some(streaming) = streaming() else {
        return;
    };
    streaming.hands().tap("Super_L");
    streaming.window.wait_key(KEY_LEFTMETA);
    streaming.hands().settle();
    assert!(!streaming.hands().overview_shown());
}

#[test]
fn taking_input_back_lets_go_of_what_is_held_on_the_pc() {
    let Some(streaming) = streaming() else {
        return;
    };
    streaming.hands().key("a", KeyAction::Press);
    streaming.window.wait_key(KEY_A);
    super_insert(&streaming);
    streaming.wait_for_input("the key let go of", |input| {
        matches!(
            input,
            Input::Key {
                code: KEY_A,
                pressed: false
            }
        )
    });
    streaming.hands().key("a", KeyAction::Release);
}

#[test]
fn five_fingers_up_open_the_overview_here() {
    let Some(streaming) = streaming() else {
        return;
    };
    let hands = streaming.hands();
    let x = |finger: u32| f64::from(200 + finger * 100);
    for finger in 0..5 {
        let x = x(finger);
        hands.touch(TouchAction::Down {
            finger,
            x,
            y: 300.0,
        });
    }
    for step in 1..=10 {
        for finger in 0..5 {
            let (x, y) = (x(finger), 300.0 - 25.0 * f64::from(step));
            hands.touch(TouchAction::Move { finger, x, y });
        }
        thread::sleep(Duration::from_millis(10));
    }
    for finger in 0..5 {
        hands.touch(TouchAction::Up { finger });
    }
    hands.settle();
    assert!(hands.overview_shown());
    streaming.key_stays_here("b", KEY_B);
}

#[test]
fn the_pcs_pointer_is_drawn_on_the_client() {
    let Some(streaming) = streaming() else {
        return;
    };
    let (x, y, width, height) = streaming.window_place();
    let (at_x, at_y) = (x + width / 2, y + height / 2);
    let hands = streaming.hands();
    hands.move_pointer(at_x, at_y);
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(5) {
        hands.settle();
        let shot = screencopy::screencopy(hands.connect(), "HEADLESS-1", None, true).unwrap();
        let off_blue = (0..16)
            .flat_map(|down| (0..16).map(move |across| (across, down)))
            .any(|(across, down)| {
                let pixel = shot.pixel(at_x + across, at_y + down);
                pixel[0] > 64 || pixel[1] > 64 || pixel[2] < 192
            });
        if off_blue {
            return;
        }
        thread::sleep(Duration::from_millis(50));
    }
    panic!(
        "no pointer was drawn at {at_x},{at_y}\nthe PC: {}\nthe client: {}",
        fs::read_to_string(streaming.pc.data.join("said")).unwrap_or_default(),
        fs::read_to_string(streaming.client.data.join("said")).unwrap_or_default(),
    );
}

#[test]
fn the_pcs_pointer_taking_another_size_is_drawn_so_on_the_client() {
    let Some(streaming) = streaming() else {
        return;
    };
    let (x, y, width, height) = streaming.window_place();
    let (at_x, at_y) = (x + width / 2, y + height / 2);
    let hands = streaming.hands();
    // Off the blue somewhere in `from..to` right and below the pointer.
    let drawn_within = |from: i32, to: i32| {
        hands.settle();
        let shot = screencopy::screencopy(hands.connect(), "HEADLESS-1", None, true).unwrap();
        (from..to)
            .flat_map(|down| (from..to).map(move |across| (across, down)))
            .any(|(across, down)| {
                let pixel = shot.pixel(at_x + across, at_y + down);
                pixel[0] > 64 || pixel[1] > 64 || pixel[2] < 192
            })
    };
    let wait_for = |what: &str, from: i32, to: i32| {
        let started = Instant::now();
        let mut nudge = 0;
        while !drawn_within(from, to) {
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "{what}\nthe PC: {}\nthe client: {}",
                fs::read_to_string(streaming.pc.data.join("said")).unwrap_or_default(),
                fs::read_to_string(streaming.client.data.join("said")).unwrap_or_default(),
            );
            nudge = 1 - nudge;
            hands.move_pointer(at_x, at_y + nudge);
            thread::sleep(Duration::from_millis(50));
        }
    };
    hands.move_pointer(at_x, at_y);
    wait_for("no pointer was drawn", 0, 16);
    assert!(
        streaming
            .pc
            .session
            .command("gsettings")
            .args(["set", "org.gnome.desktop.interface", "cursor-size", "96"])
            .status()
            .unwrap()
            .success()
    );
    wait_for("the pointer stayed small", 32, 48);
}

#[test]
fn a_window_on_the_pc_holding_the_pointer_hears_how_it_moves_on_the_client() {
    let Some(streaming) = streaming() else {
        return;
    };
    let (x, y, width, height) = streaming.window_place();
    let hands = streaming.hands();
    let pc = streaming.pc.session.compositor();
    pc.focus(pc.wait_window("stream").id);
    streaming.window.lock_pointer();
    pc.settle();
    hands.move_pointer(x + width / 2, y + height / 2);
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(5) {
        hands.move_pointer_by(10.0, 0.0);
        hands.settle();
        if streaming
            .window
            .input()
            .iter()
            .any(|input| matches!(*input, Input::Moved { x, .. } if x > 0.0))
        {
            return;
        }
        thread::sleep(Duration::from_millis(50));
    }
    panic!("no move reached the PC: {:#?}", streaming.window.input());
}

/// Five seconds of 440 Hz at a quarter of full scale.
fn write_tone(path: &Path) {
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 48_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(path, spec).unwrap();
    for n in 0..48_000 * 5 {
        let phase = f64::from(n) * 440.0 * std::f64::consts::TAU / 48_000.0;
        let value = (phase.sin() * 8192.0) as i16;
        writer.write_sample(value).unwrap();
        writer.write_sample(value).unwrap();
    }
    writer.finalize().unwrap();
}

fn loudest_in(path: &Path) -> i32 {
    let bytes = fs::read(path).unwrap();
    bytes
        .get(1024..)
        .unwrap_or_default()
        .chunks_exact(2)
        .map(|sample| i32::from(i16::from_le_bytes([sample[0], sample[1]])).abs())
        .max()
        .unwrap_or(0)
}

#[test]
fn the_pcs_sound_plays_on_the_client_and_its_speakers_come_back() {
    if !can_check_passwords() {
        return;
    }
    let pc = Machine::start_with_speakers("pc");
    let client = Machine::start_with_speakers("client");
    pair(&pc, &client, free_port());
    let window = Window::open(pc.session.compositor(), "stream");
    window.paint(0x0000ff);
    pc.session.compositor().settle();
    let port = free_port();
    let _serving = serve(&pc, port, &[]);
    thread::sleep(Duration::from_millis(200));
    let connecting = connect(&client, port, &[], RIGHT);
    wait_for_colour(&pc, &client, [0, 0, 255]);
    pc.wait_for_default_sink("meridian-stream");

    let heard = client.data.join("heard.wav");
    let recording = client
        .session
        .command("pw-record")
        .args(["--format", "s16", "--target", "speakers"])
        .args(["-P", "{ stream.capture.sink=true }"])
        .arg(&heard)
        .spawn()
        .unwrap();
    let recording = Killed(recording);
    let tone = pc.data.join("tone.wav");
    write_tone(&tone);
    let playing = Killed(pc.session.command("pw-play").arg(&tone).spawn().unwrap());
    thread::sleep(Duration::from_secs(2));
    drop(playing);
    drop(recording);
    let loudest = loudest_in(&heard);
    // The tone peaks at a quarter of full scale.
    assert!((loudest - 8192).abs() < 1600, "loudest {loudest}");

    drop(connecting);
    pc.wait_for_default_sink("speakers");
}

const AUDIO_PATH: &str = "/org/meridian/Audio";
const AUDIO_XML: &str = r#"<node><interface name="org.meridian.Audio">
  <method name="SetVolume"><arg type="d" direction="in"/></method>
  <method name="SetMuted"><arg type="b" direction="in"/></method>
  <property name="Volume" type="d" access="read"/>
  <property name="Muted" type="b" access="read"/>
  <property name="DefaultOutput" type="s" access="read"/>
</interface></node>"#;

const BRIGHTNESS_PATH: &str = "/org/meridian/Brightness";
const BRIGHTNESS_XML: &str = r#"<node><interface name="org.meridian.Brightness">
  <method name="SetBrightness"><arg type="d" direction="in"/></method>
  <property name="Available" type="b" access="read"/>
  <property name="Brightness" type="d" access="read"/>
</interface></node>"#;

fn levels_daemon(machine: &Machine, volume: f64, brightness: f64) -> Service {
    Service::builder("org.meridian.Daemon")
        .object_with_properties(
            BRIGHTNESS_PATH,
            BRIGHTNESS_XML,
            &[
                ("Available", true.to_variant()),
                ("Brightness", brightness.to_variant()),
            ],
            |call, properties| {
                if call.method == "SetBrightness" {
                    properties.set("Brightness", call.parameters.child_value(0));
                }
                Ok(None)
            },
        )
        .object_with_properties(
            AUDIO_PATH,
            AUDIO_XML,
            &[
                ("Volume", volume.to_variant()),
                ("Muted", false.to_variant()),
                ("DefaultOutput", "speakers".to_variant()),
            ],
            |call, properties| {
                let property = match call.method.as_str() {
                    "SetVolume" => "Volume",
                    "SetMuted" => "Muted",
                    _ => return Ok(None),
                };
                properties.set(property, call.parameters.child_value(0));
                Ok(None)
            },
        )
        .start(machine.session.session_bus().address())
}

fn wait_for_sink_volume(pc: &Machine, wanted: f64) {
    let started = Instant::now();
    let mut said = String::new();
    while started.elapsed() < Duration::from_secs(10) {
        let output = pc
            .session
            .command("wpctl")
            .args(["get-volume", "@DEFAULT_AUDIO_SINK@"])
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout)
            .trim()
            .clone_into(&mut said);
        let volume = said
            .strip_prefix("Volume: ")
            .and_then(|volume| volume.split_whitespace().next())
            .and_then(|volume| volume.parse::<f64>().ok());
        if volume.is_some_and(|volume| (volume - wanted).abs() < 0.01) {
            return;
        }
        thread::sleep(Duration::from_millis(50));
    }
    panic!("the sink's volume stayed {said:?}, not {wanted}");
}

fn wait_for_volume_set(daemon: &Service, wanted: f64) {
    wait_for_set(daemon, "SetVolume", wanted);
}

fn wait_for_set(daemon: &Service, method: &str, wanted: f64) {
    let started = Instant::now();
    let mut set = Vec::new();
    while started.elapsed() < Duration::from_secs(10) {
        set = daemon
            .calls_to(method)
            .iter()
            .filter_map(|call| call.parameters.child_value(0).get::<f64>())
            .collect();
        if set.last().is_some_and(|last| (last - wanted).abs() < 0.01) {
            return;
        }
        thread::sleep(Duration::from_millis(20));
    }
    panic!("{method} set {set:?}, not ending at {wanted}");
}

#[test]
fn the_pc_and_the_client_play_at_the_clients_volume() {
    if !can_check_passwords() {
        return;
    }
    let pc = Machine::start_with_speakers("pc");
    let client = Machine::start_with_speakers("client");
    let daemon = levels_daemon(&client, 0.4, 0.5);
    pair(&pc, &client, free_port());
    let window = Window::open(pc.session.compositor(), "stream");
    window.paint(0x0000ff);
    pc.session.compositor().settle();
    let port = free_port();
    let _serving = serve(&pc, port, &[]);
    thread::sleep(Duration::from_millis(200));
    let mut connecting = connect_with_input(&client, port);
    writeln!(connecting.0.stdin.as_mut().unwrap(), "password {RIGHT}").unwrap();
    wait_for_colour(&pc, &client, [0, 0, 255]);
    pc.wait_for_default_sink("meridian-stream");
    wait_for_sink_volume(&pc, 0.4);

    pc.pipewire("wpctl", &["set-volume", "@DEFAULT_AUDIO_SINK@", "0.7"]);
    wait_for_volume_set(&daemon, 0.7);

    // Turned down once, at the client: the sink at the PC lets it all through.
    let heard = client.data.join("heard.wav");
    let recording = client
        .session
        .command("pw-record")
        .args(["--format", "s16", "--target", "speakers"])
        .args(["-P", "{ stream.capture.sink=true }"])
        .arg(&heard)
        .spawn()
        .unwrap();
    let recording = Killed(recording);
    let tone = pc.data.join("tone.wav");
    write_tone(&tone);
    let playing = Killed(pc.session.command("pw-play").arg(&tone).spawn().unwrap());
    thread::sleep(Duration::from_secs(2));
    drop(playing);
    drop(recording);
    let loudest = loudest_in(&heard);
    assert!((loudest - 8192).abs() < 1600, "loudest {loudest}");

    // The client's own keys.
    daemon
        .properties(AUDIO_PATH)
        .set("Volume", 0.25.to_variant());
    wait_for_sink_volume(&pc, 0.25);

    drop(connecting.0.stdin.take());
    assert!(connecting.0.wait().unwrap().success());
    wait_for_volume_set(&daemon, 0.4);
}

const STREAM_DISPLAY: &str = "org.meridian.StreamDisplay";
const STREAM_DISPLAY_PATH: &str = "/org/meridian/StreamDisplay";

fn wait_for_stream_display(pc: &Machine, wanted: f64) -> String {
    let bus = pc.session.session_bus().connect();
    let started = Instant::now();
    let mut said = None;
    while started.elapsed() < Duration::from_secs(10) {
        said = bus
            .call_sync(
                Some(STREAM_DISPLAY),
                STREAM_DISPLAY_PATH,
                "org.freedesktop.DBus.Properties",
                "GetAll",
                Some(&(STREAM_DISPLAY,).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                1000,
                gio::Cancellable::NONE,
            )
            .ok()
            .map(|all| glib::VariantDict::new(Some(&all.child_value(0))))
            .and_then(|all| {
                Some((
                    all.lookup::<String>("Display").ok()??,
                    all.lookup::<f64>("Brightness").ok()??,
                ))
            });
        if let Some((display, level)) = &said
            && (level - wanted).abs() < 0.01
        {
            return display.clone();
        }
        thread::sleep(Duration::from_millis(50));
    }
    panic!("the PC's bus had the stream display as {said:?}, not at {wanted}");
}

#[test]
fn the_pcs_brightness_controls_light_the_clients_screen() {
    let Some((pc, client, port, _window)) =
        can_check_passwords().then(|| paired_with_window(0x00_00ff))
    else {
        return;
    };
    let daemon = levels_daemon(&client, 0.4, 0.5);
    let _serving = serve(&pc, port, &[]);
    let mut connecting = connect_with_input(&client, port);
    writeln!(connecting.0.stdin.as_mut().unwrap(), "password {RIGHT}").unwrap();
    wait_for_colour(&pc, &client, [0, 0, 255]);
    assert_eq!(wait_for_stream_display(&pc, 0.5), "HEADLESS-1");

    let bus = pc.session.session_bus().connect();
    bus.call_sync(
        Some(STREAM_DISPLAY),
        STREAM_DISPLAY_PATH,
        STREAM_DISPLAY,
        "SetBrightness",
        Some(&(0.8,).to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        1000,
        gio::Cancellable::NONE,
    )
    .unwrap();
    wait_for_set(&daemon, "SetBrightness", 0.8);

    // The client's own keys.
    daemon
        .properties(BRIGHTNESS_PATH)
        .set("Brightness", 0.3.to_variant());
    wait_for_stream_display(&pc, 0.3);

    drop(connecting.0.stdin.take());
    assert!(connecting.0.wait().unwrap().success());
    wait_for_set(&daemon, "SetBrightness", 0.5);
    let started = Instant::now();
    while pc.session.session_bus().has_owner(&bus, STREAM_DISPLAY) {
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the stream display stayed on the PC's bus"
        );
        thread::sleep(Duration::from_millis(20));
    }
}

fn wait_for_output(machine: &Machine, name: &str) -> meridian::control::OutputInfo {
    let started = Instant::now();
    loop {
        if let Some(output) = machine
            .session
            .compositor()
            .outputs()
            .into_iter()
            .find(|output| output.name == name && output.width > 0)
        {
            return output;
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "no display {name} came, the PC said: {}",
            fs::read_to_string(machine.data.join("said")).unwrap_or_default()
        );
        thread::sleep(Duration::from_millis(50));
    }
}

fn paired_with_window(colour: u32) -> (Machine, Machine, u16, Window) {
    let pc = Machine::start("pc");
    let client = Machine::start("client");
    let port = free_port();
    pair(&pc, &client, port);
    let window = Window::open(pc.session.compositor(), "stream");
    window.paint(colour);
    pc.session.compositor().settle();
    (pc, client, port, window)
}

#[test]
fn the_session_moves_to_a_display_the_size_of_the_clients() {
    if !can_check_passwords() {
        return;
    }
    let (pc, client, port, _window) = paired_with_window(0x00c0_2040);
    let _serving = serve_session(&pc, port, &[]);
    let _connected = connect(&client, port, &["--size", "native"], RIGHT);
    let display = wait_for_output(&pc, "STREAM-1");
    let there = client.session.compositor().outputs().remove(0);
    assert_eq!(
        (display.width, display.height),
        (there.width, there.height),
        "the same layout on both"
    );
    let left: Vec<String> = pc
        .session
        .compositor()
        .outputs()
        .into_iter()
        .filter(|output| output.width > 0)
        .map(|output| output.name)
        .collect();
    assert_eq!(left, ["STREAM-1"], "the monitors left the layout");
    wait_for_colour(&pc, &client, [0xc0, 0x20, 0x40]);
}

#[test]
fn half_the_size_keeps_the_layout_as_the_scale_follows() {
    if !can_check_passwords() {
        return;
    }
    let pc = Machine::start("pc");
    let client = Machine {
        session: Session::builder().size(1600, 1000).start(),
        data: pc.session.directory().join("client"),
    };
    fs::create_dir_all(&client.data).unwrap();
    let port = free_port();
    pair(&pc, &client, port);
    let _serving = serve_session(&pc, port, &[]);
    let _connected = connect(
        &client,
        port,
        &["--size", "half", "--millihertz", "30000"],
        RIGHT,
    );
    let display = wait_for_output(&pc, "STREAM-1");
    assert_eq!((display.width, display.height), (1600, 1000));
    assert!((display.scale - 0.5).abs() < 0.01, "{}", display.scale);
    let started = Instant::now();
    while !fs::read_to_string(client.data.join("said"))
        .unwrap_or_default()
        .contains("pictures of 800x500, 30 a second")
    {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "{}",
            fs::read_to_string(client.data.join("said")).unwrap_or_default()
        );
        thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn automatic_keeps_the_size_two_machines_keep_up_with() {
    if !can_check_passwords() {
        return;
    }
    let (pc, client, port, _window) = paired_with_window(0x0020_c040);
    let _serving = serve_session(&pc, port, &[]);
    let _connected = connect(&client, port, &[], RIGHT);
    wait_for_output(&pc, "STREAM-1");
    wait_for_colour(&pc, &client, [0x20, 0xc0, 0x40]);
    let started = Instant::now();
    loop {
        let said = fs::read_to_string(client.data.join("said")).unwrap_or_default();
        if said.contains("of the panel, in") {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "no trial: {said}"
        );
        thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn pictures_go_on_after_automatic_settles_on_a_smaller_size() {
    const PANEL: &str = "QUICK-1";
    if !can_check_passwords() {
        return;
    }
    let (pc, client, port, window) = paired_with_window(0xff_0000);
    // Far too fast a panel for either machine to keep up at its whole size.
    client.session.compositor().request(Request::Plug {
        name: Some(PANEL.to_owned()),
        mode: Some(PlugMode {
            width: 3840,
            height: 2400,
            millihertz: 480_000,
        }),
    });
    let _serving = serve_session(&pc, port, &[]);
    let _connected = connect(&client, port, &["--on", PANEL], RIGHT);
    wait_for_output(&pc, "STREAM-1");
    let said = client.data.join("said");
    wait_for_line_in(&said, "trying", Duration::from_secs(20));
    wait_for_line_in(&said, "of the panel, in", Duration::from_secs(20));
    let compositor = pc.session.compositor();
    let display = compositor.output("STREAM-1");
    let shown = compositor.wait_window("stream");
    compositor.move_window(
        shown.id,
        display.x + (display.width - shown.width) / 2,
        display.y + (display.height - shown.height) / 2,
    );
    // Each new color has to come through what follows the last picture tried.
    for colour in [(0x0000ff, [0, 0, 255]), (0x00ff00, [0, 255, 0])] {
        window.paint(colour.0);
        let started = Instant::now();
        loop {
            let shot = client.session.compositor().screenshot_of(PANEL);
            let middle = shot.pixel(
                i32::try_from(shot.width / 2).unwrap(),
                i32::try_from(shot.height / 2).unwrap(),
            );
            if middle
                .iter()
                .zip(colour.1)
                .all(|(got, want)| got.abs_diff(want) <= 16)
            {
                break;
            }
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "the client's middle stayed {middle:?}, not {:?}\n{}",
                colour.1,
                fs::read_to_string(&said).unwrap_or_default(),
            );
            thread::sleep(Duration::from_millis(50));
        }
    }
}

#[test]
fn the_stream_ending_leaves_the_session_and_the_next_picks_it_up() {
    if !can_check_passwords() {
        return;
    }
    let (pc, client, port, _window) = paired_with_window(0x0040_20c0);
    let _serving = serve_session(&pc, port, &[]);
    let first = connect(&client, port, &["--size", "native"], RIGHT);
    wait_for_output(&pc, "STREAM-1");
    wait_for_colour(&pc, &client, [0x40, 0x20, 0xc0]);
    drop(first);
    thread::sleep(Duration::from_secs(1));
    wait_for_output(&pc, "STREAM-1");
    let _second = connect(&client, port, &["--size", "native"], RIGHT);
    wait_for_colour(&pc, &client, [0x40, 0x20, 0xc0]);
}

fn connect_with_input(client: &Machine, port: u16) -> Killed {
    let address = format!("127.0.0.1:{port}");
    let said = fs::File::create(client.data.join("said")).unwrap();
    let status = fs::File::create(client.data.join("status")).unwrap();
    Killed(
        client
            .stream(&["connect", &address, "--status"])
            .stdin(Stdio::piped())
            .stdout(status)
            .stderr(said)
            .spawn()
            .expect("the client connects"),
    )
}

fn wait_for_lines(path: &Path, wanted: &str, times: usize) {
    let started = Instant::now();
    let count = || {
        fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .filter(|line| *line == wanted)
            .count()
    };
    while count() < times {
        assert!(
            started.elapsed() < Duration::from_secs(15),
            "{} never said {wanted} {times} times: {}",
            path.display(),
            fs::read_to_string(path).unwrap_or_default(),
        );
        thread::sleep(Duration::from_millis(20));
    }
}

fn wait_for_colour_at(client: &Machine, at: (i32, i32), wanted: [u8; 3]) {
    let started = Instant::now();
    loop {
        let got = client.session.compositor().screenshot().pixel(at.0, at.1);
        if got
            .iter()
            .zip(wanted)
            .all(|(got, want)| got.abs_diff(want) <= 16)
        {
            return;
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the client's {at:?} stayed {got:?}, not {wanted:?}"
        );
        thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_stream_lost_waits_darkened_and_connects_again_in_its_window() {
    let Some((pc, client, port, window)) =
        can_check_passwords().then(|| paired_with_window(0xff_0000))
    else {
        return;
    };
    let serving = serve(&pc, port, &[]);
    let mut connecting = connect_with_input(&client, port);
    let mut input = connecting.0.stdin.take().unwrap();
    writeln!(input, "password {RIGHT}").unwrap();
    wait_for_colour(&pc, &client, [255, 0, 0]);
    let windows = client.session.compositor().windows();
    let corner = client.session.compositor().screenshot().pixel(10, 10);
    drop(serving);
    let status = client.data.join("status");
    wait_for_lines(&status, "lost", 1);
    // Darkened by the shade of a stream lost, 58% black.
    let darkened = corner.map(|channel| (f64::from(channel) * 0.42).round() as u8);
    wait_for_colour_at(&client, (10, 10), darkened);

    let _serving = serve(&pc, port, &[]);
    thread::sleep(Duration::from_millis(200));
    window.paint(0x0000ff);
    writeln!(input, "connect").unwrap();
    wait_for_lines(&status, "password", 2);
    writeln!(input, "password {RIGHT}").unwrap();
    wait_for_colour(&pc, &client, [0, 0, 255]);
    wait_for_colour_at(&client, (10, 10), corner);
    let again = client.session.compositor().windows();
    assert_eq!(
        again.iter().map(|window| window.id).collect::<Vec<_>>(),
        windows.iter().map(|window| window.id).collect::<Vec<_>>(),
    );
}

#[test]
fn a_stream_lost_ends_by_its_close_button() {
    let Some((pc, client, port, _window)) =
        can_check_passwords().then(|| paired_with_window(0xff_0000))
    else {
        return;
    };
    let serving = serve(&pc, port, &[]);
    let mut connecting = connect_with_input(&client, port);
    let mut input = connecting.0.stdin.take().unwrap();
    writeln!(input, "password {RIGHT}").unwrap();
    wait_for_colour(&pc, &client, [255, 0, 0]);
    let shot = client.session.compositor().screenshot();
    let middle = (
        i32::try_from(shot.width / 2).unwrap(),
        i32::try_from(shot.height / 2).unwrap(),
    );
    let darken = |colour: [u8; 3]| colour.map(|channel| (f64::from(channel) * 0.42).round() as u8);
    let (corner, window) = (shot.pixel(10, 10), shot.pixel(middle.0, middle.1));
    drop(serving);
    wait_for_lines(&client.data.join("status"), "lost", 1);
    wait_for_colour_at(&client, (10, 10), darken(corner));
    let [close, _connect] = buttons_over(&client, darken(window));
    client.session.compositor().click(close.0, close.1);
    let started = Instant::now();
    let status = loop {
        if let Some(status) = connecting.0.try_wait().unwrap() {
            break status;
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the stream went on after Close"
        );
        thread::sleep(Duration::from_millis(50));
    };
    assert!(status.success(), "{status:?}");
    let said = fs::read_to_string(client.data.join("status")).unwrap();
    assert!(!said.contains("disconnect-asked"), "{said}");
}

fn buttons_over(client: &Machine, darkened: [u8; 3]) -> [(i32, i32); 2] {
    let shot = client.session.compositor().screenshot();
    let near = |got: [u8; 3]| {
        got.iter()
            .zip(darkened)
            .all(|(got, want)| got.abs_diff(want) <= 16)
    };
    let (width, height) = (
        i32::try_from(shot.width).unwrap(),
        i32::try_from(shot.height).unwrap(),
    );
    let rows: Vec<(i32, Vec<i32>)> = (height / 2..height)
        .map(|y| {
            let mut middles = Vec::new();
            let mut from = None;
            for x in 0..width {
                match (near(shot.pixel(x, y)), from) {
                    (false, None) => from = Some(x),
                    (true, Some(start)) => {
                        if start > 0 && x - start > 40 {
                            middles.push(i32::midpoint(start, x));
                        }
                        from = None;
                    }
                    _ => {}
                }
            }
            (y, middles)
        })
        .filter(|(_, middles)| middles.len() == 2)
        .collect();
    let Some((y, middles)) = rows.get(rows.len() / 2) else {
        panic!("no two buttons over the lost picture");
    };
    [(middles[0], *y), (middles[1], *y)]
}

#[test]
fn closing_the_stream_asks_first_and_bye_ends_it() {
    let Some((pc, client, port, window)) =
        can_check_passwords().then(|| paired_with_window(0xff_0000))
    else {
        return;
    };
    let _serving = serve(&pc, port, &[]);
    let mut connecting = connect_with_input(&client, port);
    let mut input = connecting.0.stdin.take().unwrap();
    writeln!(input, "password {RIGHT}").unwrap();
    wait_for_colour(&pc, &client, [255, 0, 0]);
    let compositor = client.session.compositor();
    let stream = compositor.windows()[0].id;
    compositor.close(stream);
    wait_for_lines(&client.data.join("status"), "disconnect-asked", 1);
    window.paint(0x0000ff);
    wait_for_colour(&pc, &client, [0, 0, 255]);
    writeln!(input, "bye").unwrap();
    let status = connecting.0.wait().unwrap();
    assert!(status.success(), "{status:?}");
    wait_for_line_in(
        &pc.data.join("said"),
        "the client left",
        Duration::from_secs(2),
    );
}

fn wait_for_line_in(path: &Path, wanted: &str, patience: Duration) {
    let started = Instant::now();
    while !fs::read_to_string(path).is_ok_and(|said| said.contains(wanted)) {
        assert!(
            started.elapsed() < patience,
            "{} never said {wanted}: {}",
            path.display(),
            fs::read_to_string(path).unwrap_or_default(),
        );
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_password_taking_long_to_type_still_gets_through() {
    let Some((pc, client, port, window)) =
        can_check_passwords().then(|| paired_with_window(0xff_0000))
    else {
        return;
    };
    let _serving = serve(&pc, port, &[]);
    let mut connecting = connect_with_input(&client, port);
    thread::sleep(Duration::from_secs(7));
    let input = connecting.0.stdin.as_mut().unwrap();
    writeln!(input, "password {RIGHT}").unwrap();
    window.paint(0x0000ff);
    wait_for_colour(&pc, &client, [0, 0, 255]);
}

#[test]
fn closing_its_input_ends_the_stream_at_once_on_both_ends() {
    let Some((pc, client, port, window)) =
        can_check_passwords().then(|| paired_with_window(0xff_0000))
    else {
        return;
    };
    let _serving = serve(&pc, port, &[]);
    let mut connecting = connect_with_input(&client, port);
    let input = connecting.0.stdin.as_mut().unwrap();
    writeln!(input, "password {RIGHT}").unwrap();
    window.paint(0x0000ff);
    wait_for_colour(&pc, &client, [0, 0, 255]);
    drop(connecting.0.stdin.take());
    let status = connecting.0.wait().unwrap();
    assert!(status.success(), "{status:?}");
    wait_for_line_in(
        &pc.data.join("said"),
        "the client left",
        Duration::from_secs(2),
    );
}

const NOTIFICATIONS_PATH: &str = "/org/freedesktop/Notifications";
const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
const NOTIFICATIONS_XML: &str = r#"<node><interface name="org.freedesktop.Notifications">
  <method name="Notify">
    <arg type="s" direction="in"/><arg type="u" direction="in"/><arg type="s" direction="in"/>
    <arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="as" direction="in"/>
    <arg type="a{sv}" direction="in"/><arg type="i" direction="in"/>
    <arg type="u" direction="out"/>
  </method>
  <method name="CloseNotification"><arg type="u" direction="in"/></method>
  <signal name="ActionInvoked"><arg type="u"/><arg type="s"/></signal>
  <signal name="NotificationClosed"><arg type="u"/><arg type="u"/></signal>
</interface></node>"#;

fn asked_at_pc() -> Option<(Machine, Machine, Killed, Killed, Service, Window)> {
    if !can_check_passwords() {
        return None;
    }
    let (pc, client, port, window) = paired_with_window(0xff_0000);
    assert!(
        pc.session
            .command("gsettings")
            .args(["set", "org.meridian.stream", "confirm-connections", "true"])
            .status()
            .unwrap()
            .success()
    );
    let notifications = Service::builder(NOTIFICATIONS)
        .object(NOTIFICATIONS_PATH, NOTIFICATIONS_XML, |call| {
            Ok((call.method == "Notify").then(|| (7_u32,).to_variant()))
        })
        .start(pc.session.session_bus().address());
    let serving = serve(&pc, port, &[]);
    let connecting = connect(&client, port, &[], RIGHT);
    let started = Instant::now();
    while notifications.calls_to("Notify").is_empty() {
        assert!(started.elapsed() < Duration::from_secs(10), "nobody asked");
        thread::sleep(Duration::from_millis(20));
    }
    Some((pc, client, serving, connecting, notifications, window))
}

#[test]
fn someone_at_the_pc_lets_a_device_in() {
    let Some((pc, client, _serving, _connecting, notifications, window)) = asked_at_pc() else {
        return;
    };
    window.paint(0x0000ff);
    thread::sleep(Duration::from_millis(500));
    assert!(
        lines_with(&pc.data.join("serve.log"), "picture").is_empty(),
        "pictures before anyone allowed it"
    );
    // A click on a notification's button hands over a token before the action.
    notifications.emit(
        NOTIFICATIONS_PATH,
        NOTIFICATIONS,
        "ActivationToken",
        Some(&(7_u32, "a token").to_variant()),
    );
    notifications.emit(
        NOTIFICATIONS_PATH,
        NOTIFICATIONS,
        "ActionInvoked",
        Some(&(7_u32, "allow").to_variant()),
    );
    wait_for_colour(&pc, &client, [0, 0, 255]);
}

#[test]
fn someone_at_the_pc_keeps_a_device_out() {
    let Some((_pc, client, _serving, mut connecting, notifications, _window)) = asked_at_pc()
    else {
        return;
    };
    notifications.emit(
        NOTIFICATIONS_PATH,
        NOTIFICATIONS,
        "ActionInvoked",
        Some(&(7_u32, "refuse").to_variant()),
    );
    let status = connecting.0.wait().unwrap();
    assert!(!status.success());
    wait_for_line_in(
        &client.data.join("said"),
        "nobody at the PC allowed this",
        Duration::from_secs(2),
    );
}

fn open_app(client: &Machine) -> Killed {
    let said = fs::File::create(client.data.join("app-said")).unwrap();
    let app = Killed(
        client
            .stream(&["app"])
            .stdout(Stdio::null())
            .stderr(said)
            .spawn()
            .expect("the app starts"),
    );
    let compositor = client.session.compositor();
    let window = compositor.wait_window("org.meridian.Stream");
    compositor.move_window(window.id, 0, 0);
    compositor.settle();
    app
}

const PAIR_ROW: (i32, i32) = (260, 170);
const FIRST_PC: (i32, i32) = (260, 170);
const STOP_ROW: (i32, i32) = (260, 151);

#[test]
fn the_app_pairs_connects_and_stops() {
    if !can_check_passwords() {
        return;
    }
    let (pc, client) = (Machine::start("pc"), Machine::start("client"));
    let window = Window::open(pc.session.compositor(), "stream");
    window.paint(0x0000ff);
    let mut showing = pc
        .stream(&["pair-show"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("showing a code");
    let mut code = String::new();
    BufReader::new(showing.stdout.take().unwrap())
        .read_line(&mut code)
        .unwrap();
    let _app = open_app(&client);
    let compositor = client.session.compositor();
    compositor.click(PAIR_ROW.0, PAIR_ROW.1);
    compositor.settle();
    compositor.type_text("127.0.0.1");
    compositor.settle();
    compositor.tap("Tab");
    compositor.type_text(code.trim());
    compositor.settle();
    compositor.tap("Return");
    assert!(showing.wait().unwrap().success(), "not paired");
    let started = Instant::now();
    let known = client.data.join("meridian-stream/pcs");
    while fs::read_dir(&known).map_or(true, |mut pcs| pcs.next().is_none()) {
        assert!(started.elapsed() < Duration::from_secs(5), "no PC kept");
        thread::sleep(Duration::from_millis(20));
    }
    compositor.settle();
    thread::sleep(Duration::from_millis(300));
    let said = fs::File::create(pc.data.join("said")).unwrap();
    let _serving = Killed(
        pc.stream(&["serve", "--pam-service", SERVICE])
            .stdout(Stdio::null())
            .stderr(said)
            .spawn()
            .expect("the PC serves"),
    );
    compositor.click(FIRST_PC.0, FIRST_PC.1);
    compositor.settle();
    thread::sleep(Duration::from_millis(300));
    compositor.type_text(RIGHT);
    compositor.tap("Return");
    wait_for_colour(&pc, &client, [0, 0, 255]);
    let app_window = compositor.wait_window("org.meridian.Stream").id;
    compositor.focus(app_window);
    compositor.settle();
    thread::sleep(Duration::from_millis(300));
    compositor.click(STOP_ROW.0, STOP_ROW.1);
    wait_for_line_in(
        &pc.data.join("said"),
        "the client left",
        Duration::from_secs(2),
    );
}
