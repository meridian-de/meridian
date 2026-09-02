//! The `meridian` program as a session starts it.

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
