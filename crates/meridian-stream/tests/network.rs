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

use meridian_testing::{Session, Window};

const PROGRAM: &str = env!("CARGO_BIN_EXE_meridian-stream");
const SERVICE: &str = "meridian-stream-test";
const RIGHT: &str = "right horse";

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
        let session = Session::start();
        let data = session.directory().join(name);
        fs::create_dir_all(&data).unwrap();
        Self { session, data }
    }

    fn stream(&self, args: &[&str]) -> Command {
        let mut command = self.session.command(PROGRAM);
        command.env("XDG_DATA_HOME", &self.data).args(args);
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
    let log = pc.data.join("serve.log");
    let mut args = vec![
        "serve",
        "--output",
        "HEADLESS-1",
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
