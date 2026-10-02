//! The `meridian` program as a session starts it.

#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

mod support;

use std::{
    io::{BufRead, BufReader, Write},
    os::unix::{fs::FileTypeExt, net::UnixStream},
    path::Path,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

use support::Solid;

struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait_for(path: &Path) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !path.exists() {
        assert!(
            Instant::now() < deadline,
            "{} never appeared",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn ask(control: &Path, words: &[&str]) -> serde_json::Value {
    let mut stream = UnixStream::connect(control).expect("meridian is listening");
    stream
        .write_all(format!("{}\n", words.join("\x1f")).as_bytes())
        .unwrap();
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).unwrap();
    serde_json::from_str(&line).expect("a line of JSON")
}

#[test]
fn subscribers_hear_of_windows_a_line_each() {
    let directory = tempfile::tempdir().unwrap();
    let control = directory.path().join("control.sock");
    let _meridian = Running(
        Command::new(env!("CARGO_BIN_EXE_meridian"))
            .args(["--headless", "--output-size", "640x480", "--control"])
            .arg(&control)
            .env("XDG_RUNTIME_DIR", directory.path())
            .env_remove("WAYLAND_DISPLAY")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("meridian runs"),
    );
    wait_for(&control);
    let mut events = UnixStream::connect(&control).unwrap();
    events.write_all(b"subscribe\n").unwrap();
    let mut lines = BufReader::new(events).lines();
    let answer: serde_json::Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
    assert_eq!(answer["ok"], true);

    let socket = std::fs::read_dir(directory.path())
        .unwrap()
        .filter_map(Result::ok)
        .find(|entry| {
            entry.file_type().is_ok_and(|kind| kind.is_socket())
                && entry.file_name().to_string_lossy().starts_with("wayland-")
        })
        .expect("a Wayland socket")
        .path();
    let _client = Solid::new("watched", 0xFF0000).run(UnixStream::connect(socket).unwrap());
    let opened: serde_json::Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
    assert_eq!(opened["event"], "window");
    assert_eq!(opened["change"], "open");
    assert_eq!(opened["window"]["app_id"], "watched");
}

#[test]
fn the_startup_command_runs_inside_the_session_and_quit_ends_it() {
    let directory = tempfile::tempdir().unwrap();
    let control = directory.path().join("control.sock");
    let written = directory.path().join("startup.env");
    let mut meridian = Running(
        Command::new(env!("CARGO_BIN_EXE_meridian"))
            .args(["--headless", "--output-size", "640x480", "--control"])
            .arg(&control)
            .arg("--startup")
            .arg(format!(
                "printenv WAYLAND_DISPLAY MERIDIAN_SOCKET > {}",
                written.display()
            ))
            .env("XDG_RUNTIME_DIR", directory.path())
            .env_remove("WAYLAND_DISPLAY")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("meridian runs"),
    );
    wait_for(&control);
    wait_for(&written);
    // Written as the command runs: give it a moment to finish.
    std::thread::sleep(Duration::from_millis(100));
    let lines: Vec<String> = std::fs::read_to_string(&written)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(
        directory.path().join(&lines[0]).exists(),
        "no Wayland socket {}",
        lines[0]
    );
    assert_eq!(Path::new(&lines[1]), control);

    let outputs = ask(&control, &["outputs"]);
    assert_eq!(outputs["ok"], true);
    assert_eq!(outputs["outputs"][0]["width"], 640);
    assert_eq!(
        ask(&control, &["focus"])["error"],
        "focus needs a window id"
    );

    assert_eq!(ask(&control, &["quit"])["ok"], true);
    let status = meridian.0.wait().unwrap();
    assert!(status.success(), "{status}");
    assert!(!control.exists(), "the control socket was left behind");
}

fn msg(control: &Path, words: &[&str]) -> (Option<i32>, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_meridian"))
        .args(["msg", "--json", "-s"])
        .arg(control)
        .args(words)
        .output()
        .expect("meridian runs");
    (
        output.status.code(),
        String::from_utf8(output.stdout).unwrap(),
    )
}

#[test]
fn msg_prints_the_answer_and_says_how_it_went() {
    let directory = tempfile::tempdir().unwrap();
    let control = directory.path().join("control.sock");
    let _meridian = Running(
        Command::new(env!("CARGO_BIN_EXE_meridian"))
            .args(["--headless", "--output-size", "640x480", "--control"])
            .arg(&control)
            .env("XDG_RUNTIME_DIR", directory.path())
            .env_remove("WAYLAND_DISPLAY")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("meridian runs"),
    );
    wait_for(&control);

    let (status, printed) = msg(&control, &["outputs"]);
    assert_eq!(status, Some(0));
    let answer: serde_json::Value = serde_json::from_str(printed.trim()).unwrap();
    assert_eq!(answer["outputs"][0]["width"], 640);

    // The shorter way, to the session's compositor, as text or JSON.
    let ask = |words: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_meridian"))
            .args(words)
            .env("MERIDIAN_SOCKET", &control)
            .output()
            .expect("meridian runs");
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    let outputs = ask(&["outputs"]);
    assert!(outputs.contains("640x480 at 0,0  scale 1"), "{outputs}");
    assert!(ask(&["layers", "--json"]).contains(r#""layers":[]"#));
    assert_eq!(ask(&["workspaces"]).trim(), "Workspace 1 of 1");

    let (status, printed) = msg(&control, &["focus"]);
    assert_eq!(status, Some(1));
    assert!(printed.contains("focus needs a window id"), "{printed}");
    let refused = Command::new(env!("CARGO_BIN_EXE_meridian"))
        .args(["msg", "-s"])
        .arg(&control)
        .arg("focus")
        .output()
        .expect("meridian runs");
    assert_eq!(refused.status.code(), Some(1));
    assert_eq!(
        String::from_utf8_lossy(&refused.stderr).trim(),
        "meridian: focus needs a window id"
    );

    let (status, _) = msg(&directory.path().join("nothing.sock"), &["outputs"]);
    assert_eq!(status, Some(2));

    let (status, printed) = msg(&control, &["--help"]);
    assert_eq!(status, Some(0));
    for request in [
        "windows",
        "move-to-workspace",
        "screenshot",
        "brightness",
        "wait idle",
    ] {
        assert!(
            printed.contains(request),
            "{request} missing from:\n{printed}"
        );
    }

    let mut subscribed = Running(
        Command::new(env!("CARGO_BIN_EXE_meridian"))
            .args(["msg", "-s"])
            .arg(&control)
            .args(["-j", "subscribe"])
            .stdout(Stdio::piped())
            .spawn()
            .expect("meridian runs"),
    );
    let mut lines = BufReader::new(subscribed.0.stdout.take().unwrap()).lines();
    assert_eq!(lines.next().unwrap().unwrap(), r#"{"ok":true}"#);
    let socket = std::fs::read_dir(directory.path())
        .unwrap()
        .filter_map(Result::ok)
        .find(|entry| {
            entry.file_type().is_ok_and(|kind| kind.is_socket())
                && entry.file_name().to_string_lossy().starts_with("wayland-")
        })
        .expect("a Wayland socket")
        .path();
    let _client = Solid::new("watched", 0xFF0000).run(UnixStream::connect(socket).unwrap());
    let heard = lines.next().unwrap().unwrap();
    assert!(heard.contains(r#""app_id":"watched""#), "{heard}");
}

#[test]
fn a_screenshot_being_written_holds_nothing_up() {
    let directory = tempfile::tempdir().unwrap();
    let control = directory.path().join("control.sock");
    // Large enough that writing its picture takes a while.
    let _meridian = Running(
        Command::new(env!("CARGO_BIN_EXE_meridian"))
            .args(["--headless", "--output-size", "3840x2160", "--control"])
            .arg(&control)
            .env("XDG_RUNTIME_DIR", directory.path())
            .env_remove("WAYLAND_DISPLAY")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("meridian runs"),
    );
    wait_for(&control);
    let picture = directory.path().join("shot.png");
    let mut shooting = UnixStream::connect(&control).unwrap();
    writeln!(shooting, "screenshot\x1f{}", picture.display()).unwrap();
    let shot = std::thread::spawn(move || {
        let mut line = String::new();
        BufReader::new(shooting).read_line(&mut line).unwrap();
        (Instant::now(), line)
    });
    // Being written from here on.
    wait_for(&picture);
    let outputs = ask(&control, &["outputs"]);
    let answered = Instant::now();
    assert_eq!(outputs["ok"], true);
    let (written, line) = shot.join().unwrap();
    assert!(line.starts_with(r#"{"ok":true"#), "{line}");
    assert!(
        answered < written,
        "the outputs were told only once the screenshot was written"
    );
}

#[test]
fn the_commands_are_told_and_the_version_given() {
    let run = |argument: &str| {
        let output = Command::new(env!("CARGO_BIN_EXE_meridian"))
            .arg(argument)
            .output()
            .expect("meridian runs");
        assert!(output.status.success(), "{argument}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    for asked in ["--help", "-h", "help"] {
        let told = run(asked);
        for command in [
            "--headless",
            "msg [-s SOCKET]",
            "keyboard-layouts",
            "subscribe [EVENT...]",
            "displays",
            "brightness",
        ] {
            assert!(told.contains(command), "{command} missing from:\n{told}");
        }
    }
    for asked in ["-v", "-V", "--version"] {
        assert_eq!(
            run(asked).trim(),
            format!("meridian {}", env!("CARGO_PKG_VERSION"))
        );
    }
}

#[test]
fn the_login_screen_s_compositor_ends_with_its_startup_command() {
    let directory = tempfile::tempdir().unwrap();
    let control = directory.path().join("control.sock");
    let written = directory.path().join("startup.env");
    let gone = directory.path().join("gone");
    let mut meridian = Running(
        Command::new(env!("CARGO_BIN_EXE_meridian"))
            .args(["--headless", "--greeter", "--control"])
            .arg(&control)
            .arg("--startup")
            .arg(format!(
                "echo \"${{DISPLAY:-none}}\" > {}; while [ ! -e {} ]; do sleep 0.05; done",
                written.display(),
                gone.display()
            ))
            .env("XDG_RUNTIME_DIR", directory.path())
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("DISPLAY")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("meridian runs"),
    );
    wait_for(&written);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(
        std::fs::read_to_string(&written).unwrap().trim(),
        "none",
        "no X11 display for the login screen"
    );
    assert!(meridian.0.try_wait().unwrap().is_none());

    std::fs::write(&gone, "").unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = meridian.0.try_wait().unwrap() {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "still running once its command ended"
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(status.success(), "{status}");
}
