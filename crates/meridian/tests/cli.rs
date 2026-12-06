//! The `meridian` program as a session starts it.

#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

use crate::support;
use std::{
    io::{BufRead, BufReader, Write},
    os::unix::{
        fs::{FileTypeExt, PermissionsExt},
        net::UnixStream,
    },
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
    events.write_all(b"event\n").unwrap();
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

    let outputs = ask(&control, &["output"]);
    assert_eq!(outputs["ok"], true);
    assert_eq!(outputs["outputs"][0]["width"], 640);
    assert_eq!(
        ask(&control, &["window", "focus"])["error"],
        "no window is focused"
    );

    assert_eq!(ask(&control, &["quit"])["ok"], true);
    let status = meridian.0.wait().unwrap();
    assert!(status.success(), "{status}");
    assert!(!control.exists(), "the control socket was left behind");
}

fn msg(control: &Path, words: &[&str]) -> (Option<i32>, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_meridian"))
        .args(["msg", "--json", "--socket"])
        .arg(control)
        .args(words)
        .output()
        .expect("meridian runs");
    (
        output.status.code(),
        String::from_utf8(output.stdout).unwrap(),
    )
}

fn headless(directory: &Path) -> (Running, std::path::PathBuf) {
    let control = directory.join("control.sock");
    let meridian = Running(
        Command::new(env!("CARGO_BIN_EXE_meridian"))
            .args(["--headless", "--output-size", "640x480", "--control"])
            .arg(&control)
            .env("XDG_RUNTIME_DIR", directory)
            .env_remove("WAYLAND_DISPLAY")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("meridian runs"),
    );
    wait_for(&control);
    (meridian, control)
}

fn run(control: &Path, words: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_meridian"))
        .args(words)
        .env("MERIDIAN_SOCKET", control)
        .output()
        .expect("meridian runs")
}

#[test]
fn without_a_runtime_directory_no_socket_is_asked_where_others_can_put_one() {
    let display = format!("wayland-meridian-test-{}", std::process::id());
    let planted = Path::new("/tmp").join(format!("meridian-{display}.sock"));
    let _ = std::fs::remove_file(&planted);
    let listener = std::os::unix::net::UnixListener::bind(&planted).unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut asking = Running(
        Command::new(env!("CARGO_BIN_EXE_meridian"))
            .arg("output")
            .env_remove("MERIDIAN_SOCKET")
            .env_remove("XDG_RUNTIME_DIR")
            .env("WAYLAND_DISPLAY", &display)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("meridian runs"),
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = asking.0.try_wait().unwrap() {
            break Some(status);
        }
        if Instant::now() > deadline {
            break None;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let reached = listener.accept().is_ok();
    std::fs::remove_file(&planted).unwrap();
    assert!(!reached, "the socket in /tmp was asked");
    assert_eq!(status.and_then(|status| status.code()), Some(2));
}

fn said(control: &Path, words: &[&str]) -> String {
    let output = run(control, words);
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn watched(directory: &Path) -> support::solid::Running {
    let socket = std::fs::read_dir(directory)
        .unwrap()
        .filter_map(Result::ok)
        .find(|entry| {
            entry.file_type().is_ok_and(|kind| kind.is_socket())
                && entry.file_name().to_string_lossy().starts_with("wayland-")
        })
        .expect("a Wayland socket")
        .path();
    Solid::new("watched", 0xFF0000).run(UnixStream::connect(socket).unwrap())
}

#[test]
fn msg_prints_the_answer_and_says_how_it_went() {
    let directory = tempfile::tempdir().unwrap();
    let (_meridian, control) = headless(directory.path());

    let (status, printed) = msg(&control, &["output"]);
    assert_eq!(status, Some(0));
    let answer: serde_json::Value = serde_json::from_str(printed.trim()).unwrap();
    assert_eq!(answer["outputs"][0]["width"], 640);

    // The shorter way, to the session's compositor, as text or JSON.
    let outputs = said(&control, &["output"]);
    assert!(outputs.contains("640x480 at 0,0  scale 1"), "{outputs}");
    assert!(said(&control, &["layer", "--json"]).contains(r#""layers":[]"#));
    assert!(said(&control, &["-j", "layer"]).contains(r#""layers":[]"#));
    let workspaces = said(&control, &["workspace"]);
    assert!(workspaces.contains("workspace 1 of 1"), "{workspaces}");
    assert_eq!(
        said(&control, &["workspace", "go", "1"]).trim(),
        "Workspace 1 of 1"
    );
    let batch = said(&control, &["msg", "--batch", "workspace go 1; overview"]);
    assert_eq!(
        batch.lines().collect::<Vec<_>>(),
        ["Workspace 1 of 1", "The overview is closed"]
    );

    let (status, printed) = msg(&control, &["window", "focus"]);
    assert_eq!(status, Some(1));
    assert!(printed.contains("no window is focused"), "{printed}");
    let refused = run(&control, &["window", "close", "app:nothing"]);
    assert_eq!(refused.status.code(), Some(1));
    assert_eq!(
        String::from_utf8_lossy(&refused.stderr).trim(),
        "meridian: no window matches app:nothing"
    );
    let mistaken = run(&control, &["window", "fly"]);
    assert_eq!(mistaken.status.code(), Some(2), "{mistaken:?}");

    let (status, _) = msg(&directory.path().join("nothing.sock"), &["output"]);
    assert_eq!(status, Some(2));

    let told = said(&control, &["window", "--help"]);
    for verb in ["focused", "maximize", "workspace", "app:REGEX"] {
        assert!(told.contains(verb), "{verb} missing from:\n{told}");
    }

    let _client = watched(directory.path());
    session_settles(&control);
    assert_eq!(said(&control, &["window", "app:^watch"]).lines().count(), 1);
    assert_eq!(said(&control, &["window", "close", "app:^watch"]), "");
}

fn session_settles(control: &Path) {
    assert_eq!(
        ask(control, &["test", "wait", "window", "watched"])["ok"],
        true
    );
    assert_eq!(ask(control, &["test", "wait", "idle"])["ok"], true);
}

#[test]
fn events_are_followed_from_the_command_line() {
    let directory = tempfile::tempdir().unwrap();
    let (_meridian, control) = headless(directory.path());
    let follow = |words: &[&str]| {
        let mut following = Running(
            Command::new(env!("CARGO_BIN_EXE_meridian"))
                .args(words)
                .env("MERIDIAN_SOCKET", &control)
                .stdout(Stdio::piped())
                .spawn()
                .expect("meridian runs"),
        );
        let lines = BufReader::new(following.0.stdout.take().unwrap()).lines();
        (following, lines)
    };

    let (_following, mut lines) = follow(&["event", "-j", "window"]);
    assert_eq!(lines.next().unwrap().unwrap(), r#"{"ok":true}"#);
    let _client = watched(directory.path());
    let heard = lines.next().unwrap().unwrap();
    assert!(heard.contains(r#""app_id":"watched""#), "{heard}");

    let (_stated, mut lines) = follow(&["event", "--state", "-j", "window"]);
    assert_eq!(lines.next().unwrap().unwrap(), r#"{"ok":true}"#);
    let told = lines.next().unwrap().unwrap();
    assert!(
        told.contains(r#""change":"open""#) && told.contains(r#""app_id":"watched""#),
        "{told}"
    );
    assert_eq!(run(&control, &["event", "weather"]).status.code(), Some(2));
}

#[test]
fn completions_ask_the_session_running() {
    let directory = tempfile::tempdir().unwrap();
    let (_meridian, control) = headless(directory.path());
    assert!(
        said(&control, &["completions", "fish"]).starts_with("complete --keep-order"),
        "not fish's"
    );
    let offered = Command::new(env!("CARGO_BIN_EXE_meridian"))
        .args(["--", "meridian", "output", ""])
        .env("COMPLETE", "fish")
        .env("MERIDIAN_SOCKET", &control)
        .output()
        .expect("meridian runs");
    let offered = String::from_utf8(offered.stdout).unwrap();
    assert!(
        offered.lines().any(|line| line == "HEADLESS-1"),
        "{offered}"
    );
    assert!(
        offered.lines().any(|line| line.starts_with("mirror\t")),
        "{offered}"
    );

    let home = directory.path().join("home");
    let installed = Command::new(env!("CARGO_BIN_EXE_meridian"))
        .args(["completions", "bash", "--install"])
        .env("HOME", &home)
        .env_remove("XDG_DATA_HOME")
        .output()
        .expect("meridian runs");
    assert!(installed.status.success(), "{installed:?}");
    assert!(
        home.join(".local/share/bash-completion/completions/meridian")
            .exists()
    );
}

#[test]
fn the_version_running_is_told_beside_the_command_s() {
    let directory = tempfile::tempdir().unwrap();
    let (_meridian, control) = headless(directory.path());
    let version = env!("CARGO_PKG_VERSION");
    assert_eq!(
        said(&control, &["version"]),
        format!("meridian {version}\ncompositor {version}\n")
    );
    assert!(
        said(&control, &["action"])
            .lines()
            .any(|line| line == "show-desktop")
    );
    assert_eq!(said(&control, &["action", "show-desktop"]), "");
    assert_eq!(run(&control, &["action", "fly"]).status.code(), Some(1));
}

#[test]
fn the_gpu_drawing_is_told_by_its_name() {
    let directory = tempfile::tempdir().unwrap();
    let (_meridian, control) = headless(directory.path());
    let said = said(&control, &["gpu"]);
    assert_eq!(said.lines().count(), 1, "{said:?}");
    assert!(!said.trim().is_empty());
}

#[test]
fn a_colour_picked_is_printed_in_the_notation_asked_for() {
    let directory = tempfile::tempdir().unwrap();
    let (_meridian, control) = headless(directory.path());
    let _client = watched(directory.path());
    session_settles(&control);
    let window = &ask(&control, &["window"])["windows"][0];
    let middle = |place: &str, size: &str| {
        (window[place].as_i64().unwrap() + window[size].as_i64().unwrap() / 2).to_string()
    };
    let (x, y) = (middle("x", "width"), middle("y", "height"));
    ask(&control, &["input", "pointer", "move", &x, &y]);

    let picking = Command::new(env!("CARGO_BIN_EXE_meridian"))
        .args(["color", "--format", "hsl"])
        .env("MERIDIAN_SOCKET", &control)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut picking = Running(picking);
    // Clicks until one is the pick's, since when it began is not told.
    let deadline = Instant::now() + Duration::from_secs(10);
    while picking.0.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "no colour was picked");
        ask(&control, &["input", "pointer", "button", "left"]);
        std::thread::sleep(Duration::from_millis(100));
    }
    let mut printed = String::new();
    std::io::Read::read_to_string(picking.0.stdout.as_mut().unwrap(), &mut printed).unwrap();
    assert_eq!(printed, "hsl(0, 100%, 50%)\n");
}

#[test]
fn a_request_that_never_ends_is_cut_off_and_others_are_answered() {
    let directory = tempfile::tempdir().unwrap();
    let (_meridian, control) = headless(directory.path());
    let mut endless = UnixStream::connect(&control).unwrap();
    let written = std::thread::spawn(move || {
        let chunk = vec![b'x'; 64 << 10];
        (0..1024).try_for_each(|_| endless.write_all(&chunk))
    });
    assert_eq!(ask(&control, &["output"])["ok"], true);
    assert!(
        written.join().unwrap().is_err(),
        "64 MiB with no end of line were all taken"
    );
    assert_eq!(ask(&control, &["output"])["ok"], true);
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
    let outputs = ask(&control, &["output"]);
    let answered = Instant::now();
    assert_eq!(outputs["ok"], true);
    let (written, line) = shot.join().unwrap();
    let answer: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(answer["ok"], true, "{line}");
    let mode = std::fs::metadata(&picture).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600, "the shot is open to others");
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
            "window",
            "workspace",
            "output",
            "keyboard-layout",
            "event",
            "msg",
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

#[test]
fn the_login_screen_s_compositor_runs_no_shortcuts() {
    let directory = tempfile::tempdir().unwrap();
    let control = directory.path().join("control.sock");
    let spawned = directory.path().join("spawned");
    let _meridian = Running(
        Command::new(env!("CARGO_BIN_EXE_meridian"))
            .args(["--headless", "--greeter", "--control"])
            .arg(&control)
            .args(["--startup", "sleep 30"])
            .env("XDG_RUNTIME_DIR", directory.path())
            .env("TERMINAL", format!("touch {}", spawned.display()))
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("DISPLAY")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("meridian runs"),
    );
    wait_for(&control);
    said(&control, &["input", "key", "Super_L", "press"]);
    said(&control, &["input", "key", "Return"]);
    said(&control, &["input", "key", "Super_L", "release"]);
    std::thread::sleep(Duration::from_secs(1));
    assert!(!spawned.exists(), "Super+Return opened a terminal");
}

fn started(directory: &Path, arguments: &[&str]) -> (Running, std::path::PathBuf) {
    let control = directory.join("control.sock");
    let meridian = Running(
        Command::new(env!("CARGO_BIN_EXE_meridian"))
            .args(["--headless", "--output-size", "640x480", "--control"])
            .arg(&control)
            .args(arguments)
            .env("XDG_RUNTIME_DIR", directory)
            // Settings files of the test's own, none of the real ones.
            .env("XDG_CONFIG_HOME", directory.join("config"))
            .env("XDG_STATE_HOME", directory.join("state"))
            .env_remove("WAYLAND_DISPLAY")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("meridian runs"),
    );
    wait_for(&control);
    (meridian, control)
}

fn png_pixels(path: &Path) -> (Vec<u8>, u32, u32) {
    let mut reader = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(path).unwrap()))
        .read_info()
        .unwrap();
    let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut pixels).unwrap();
    (pixels, info.width, info.height)
}

#[test]
fn settings_come_from_the_configuration_home() {
    let directory = tempfile::tempdir().unwrap();
    let config = directory.path().join("config/meridian");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("wallpaper.toml"),
        "placement = \"none\"\ncolor = \"#ff0000\"\n",
    )
    .unwrap();
    let (_meridian, control) = started(directory.path(), &[]);
    let shot = directory.path().join("shot.png");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        said(&control, &["screenshot", shot.to_str().unwrap()]);
        let (pixels, _, _) = png_pixels(&shot);
        if pixels[..3] == [0xFF, 0, 0] {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the backdrop is {:?}",
            &pixels[..3]
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn holds_x11_socket(pid: u32) -> bool {
    let table = std::fs::read_to_string("/proc/net/unix").unwrap();
    let x11: Vec<&str> = table
        .lines()
        .filter(|line| line.contains(".X11-unix/X") || line.contains("@/tmp/.X11-unix"))
        .filter_map(|line| line.split_whitespace().nth(6))
        .collect();
    let started = std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children")).unwrap();
    std::iter::once(pid.to_string())
        .chain(started.split_whitespace().map(str::to_owned))
        .filter_map(|pid| std::fs::read_dir(format!("/proc/{pid}/fd")).ok())
        .flatten()
        .filter_map(Result::ok)
        .filter_map(|fd| std::fs::read_link(fd.path()).ok())
        .any(|link| {
            let link = link.to_string_lossy().into_owned();
            x11.iter().any(|inode| link == format!("socket:[{inode}]"))
        })
}

#[test]
fn without_x11_there_is_no_display_for_what_is_started() {
    let directory = tempfile::tempdir().unwrap();
    let written = directory.path().join("display");
    let command = format!("echo \"${{DISPLAY-unset}}\" > {}", written.display());
    let control = directory.path().join("control.sock");
    let meridian = Running(
        Command::new(env!("CARGO_BIN_EXE_meridian"))
            .args(["--headless", "--no-x11", "--startup", &command, "--control"])
            .arg(&control)
            .env("XDG_RUNTIME_DIR", directory.path())
            .env("DISPLAY", ":77")
            .env_remove("WAYLAND_DISPLAY")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("meridian runs"),
    );
    wait_for(&written);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(std::fs::read_to_string(&written).unwrap().trim(), "unset");
    assert!(!holds_x11_socket(meridian.0.id()));
}

#[test]
fn with_x11_a_display_is_named_for_what_is_started() {
    let directory = tempfile::tempdir().unwrap();
    let written = directory.path().join("display");
    let command = format!("echo \"${{DISPLAY-unset}}\" > {}", written.display());
    let (meridian, _control) = started(directory.path(), &["--startup", &command]);
    wait_for(&written);
    std::thread::sleep(Duration::from_millis(100));
    let display = std::fs::read_to_string(&written).unwrap();
    assert!(display.starts_with(':'), "{display}");
    assert!(holds_x11_socket(meridian.0.id()));
}

fn ended_with(arguments: &[&str]) -> std::process::ExitStatus {
    let directory = tempfile::tempdir().unwrap();
    let mut meridian = Running(
        Command::new(env!("CARGO_BIN_EXE_meridian"))
            .args(["--headless", "--no-x11", "--control"])
            .arg(directory.path().join("control.sock"))
            .args(arguments)
            .env("XDG_RUNTIME_DIR", directory.path())
            .env_remove("WAYLAND_DISPLAY")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("meridian runs"),
    );
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(status) = meridian.0.try_wait().unwrap() {
            return status;
        }
        assert!(Instant::now() < deadline, "still running");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_headless_run_ends_with_its_startup_command_and_its_status() {
    let run = |command: &str| ended_with(&["--end-with-startup", "--startup", command]).code();
    assert_eq!(run("exit 0"), Some(0));
    assert_eq!(run("exit 3"), Some(3));
    // As a shell tells of a program a signal killed.
    assert_eq!(run("sh -c 'kill -TERM $$'; exit $?"), Some(143));
    assert_eq!(run("exec kill -KILL $$"), Some(137));
}

#[test]
fn ending_with_the_startup_command_needs_one_and_a_headless_run() {
    let mistaken = |arguments: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_meridian"))
            .args(arguments)
            .output()
            .unwrap()
            .status
            .code()
    };
    assert_eq!(mistaken(&["--headless", "--end-with-startup"]), Some(2));
    assert_eq!(
        mistaken(&["--end-with-startup", "--startup", "true"]),
        Some(2)
    );
}

#[test]
fn the_client_options_go_before_or_after_any_noun_and_verb() {
    let directory = tempfile::tempdir().unwrap();
    let (_meridian, control) = headless(directory.path());
    let _client = watched(directory.path());
    session_settles(&control);
    let socket = control.to_str().unwrap();
    let id = ask(&control, &["window"])["windows"][0]["id"].to_string();
    let run = |words: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_meridian"))
            .args(words)
            .env_remove("MERIDIAN_SOCKET")
            .env_remove("WAYLAND_DISPLAY")
            .output()
            .unwrap()
    };
    for words in [
        vec!["--socket", socket, "window", "focused"],
        vec!["window", "--socket", socket, "focused"],
        vec!["window", "focused", "--socket", socket],
        vec!["--socket", socket, "-j", "window", "focused"],
        vec!["-j", "--socket", socket, "window", "focused"],
        vec!["--socket", socket, "window"],
        vec!["--socket", socket, "window", "app:watched"],
        vec![
            "--socket",
            socket,
            "window",
            "resize",
            id.as_str(),
            "300",
            "200",
        ],
        vec![
            "window",
            "--socket",
            socket,
            "-j",
            "move",
            id.as_str(),
            "-5",
            "-6",
        ],
        vec!["--socket", socket, "workspace", "go", "1"],
        vec!["workspace", "--socket", socket, "go", "1"],
        vec!["--socket", socket, "input", "key", "a"],
        vec!["input", "--socket", socket, "key", "a"],
        vec!["--socket", socket, "test", "wait", "idle"],
        vec!["test", "--socket", socket, "wait", "idle"],
        vec!["--socket", socket, "output", "focused"],
        vec!["output", "--socket", socket, "focused"],
        vec!["--socket", socket, "overview"],
        vec!["--socket", socket, "keyboard-layout"],
        vec!["--socket", socket, "msg", "version"],
        vec!["--socket", socket, "spawn", "true"],
    ] {
        let output = run(&words);
        assert!(output.status.success(), "{words:?}: {output:?}");
    }
    // A match and a verb are still no request.
    let both = run(&["--socket", socket, "window", "app:watched", "focused"]);
    assert_eq!(both.status.code(), Some(1), "{both:?}");
    assert_eq!(
        run(&["--socket", socket, "window", "fly"]).status.code(),
        Some(2)
    );
}

#[test]
fn a_window_is_pictured_alone_and_whole_by_its_id() {
    let directory = tempfile::tempdir().unwrap();
    let (_meridian, control) = headless(directory.path());
    let socket = std::fs::read_dir(directory.path())
        .unwrap()
        .filter_map(Result::ok)
        .find(|entry| entry.file_name().to_string_lossy().starts_with("wayland-"))
        .unwrap()
        .path();
    let open =
        |name, color: u32| Solid::new(name, color).run(UnixStream::connect(&socket).unwrap());
    let _red = open("red", 0xFF0000);
    let _blue = open("blue", 0x0000FF);
    for name in ["red", "blue"] {
        assert_eq!(ask(&control, &["test", "wait", "window", name])["ok"], true);
    }
    assert_eq!(ask(&control, &["test", "wait", "idle"])["ok"], true);
    let windows = ask(&control, &["window"]);
    let id_of = |name: &str| {
        windows["windows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|window| window["app_id"] == name)
            .unwrap()["id"]
            .to_string()
    };
    let (red, blue) = (id_of("red"), id_of("blue"));
    said(&control, &["window", "resize", &red, "800", "300"]);
    said(&control, &["window", "resize", &blue, "800", "300"]);
    said(&control, &["window", "move", &red, "0", "0"]);
    said(&control, &["window", "move", &blue, "0", "0"]);
    said(&control, &["window", "focus", &blue]);
    assert_eq!(ask(&control, &["test", "wait", "idle"])["ok"], true);

    let alone = directory.path().join("alone.png");
    let answer = said(
        &control,
        &[
            "screenshot",
            "-j",
            "--window",
            &red,
            "--alone",
            alone.to_str().unwrap(),
        ],
    );
    let answer: serde_json::Value = serde_json::from_str(answer.trim()).unwrap();
    let frame = answer["frame"].as_array().unwrap();
    assert_eq!(frame[2], 800);
    let (left, top) = (frame[0].as_u64().unwrap(), frame[1].as_u64().unwrap());
    let (pixels, width, height) = png_pixels(&alone);
    assert!(width > 800, "cut to the output: {width}x{height}");
    let at = |x: u64, y: u64| (y * u64::from(width) + x) as usize * 4;
    let middle = at(left + 400, top + 200);
    assert_eq!(
        pixels[middle..middle + 3],
        [0xFF, 0, 0],
        "not the window under"
    );
    assert_eq!(pixels[at(0, 0) + 3], 0, "no clear corner");

    let cropped = directory.path().join("cropped.png");
    said(
        &control,
        &["screenshot", "--window", &red, cropped.to_str().unwrap()],
    );
    let (pixels, width, _) = png_pixels(&cropped);
    assert_eq!(width, 640, "the plain shot stays cut to the output");
    assert_eq!(pixels[200 * 640 * 4 + 400 * 4..][..3], [0, 0, 0xFF]);

    assert_eq!(
        run(
            &control,
            &["screenshot", "--alone", alone.to_str().unwrap()]
        )
        .status
        .code(),
        Some(2),
        "--alone without --window"
    );
    assert_eq!(
        run(
            &control,
            &[
                "screenshot",
                "--window",
                "9999",
                "--alone",
                alone.to_str().unwrap()
            ]
        )
        .status
        .code(),
        Some(1)
    );
}

#[test]
fn typed_text_keeps_its_lines_and_chains_of_keys_reach_the_window() {
    let directory = tempfile::tempdir().unwrap();
    let (_meridian, control) = headless(directory.path());
    let socket = std::fs::read_dir(directory.path())
        .unwrap()
        .filter_map(Result::ok)
        .find(|entry| entry.file_name().to_string_lossy().starts_with("wayland-"))
        .unwrap()
        .path();
    let client = Solid::new("typed", 0xFF0000)
        .with_input()
        .run(UnixStream::connect(socket).unwrap());
    assert_eq!(
        ask(&control, &["test", "wait", "window", "typed"])["ok"],
        true
    );
    assert_eq!(ask(&control, &["test", "wait", "idle"])["ok"], true);
    said(&control, &["input", "type", "ö\nz"]);
    client.heard().wait_for(
        "the text",
        |heard| matches!(heard, support::Heard::Text(text) if text == "z"),
    );
    // The keymap typing the text gives z the code S has in the seat's.
    let typed = client.heard().mark();
    said(&control, &["input", "key", "ctrl+s"]);
    client.heard().wait_since(typed, "the chain", |heard| {
        matches!(
            heard,
            support::Heard::Key {
                code: 31,
                pressed: true
            }
        )
    });
    assert_eq!(client.heard().typed(), "öz");
    let pressed = client
        .heard()
        .heard()
        .iter()
        .filter(|heard| matches!(heard, support::Heard::Key { pressed: true, .. }))
        .count();
    // The two characters and Return between them, then Control and S.
    assert_eq!(pressed, 5);
}

#[test]
fn a_newline_in_any_word_arrives_as_one() {
    let directory = tempfile::tempdir().unwrap();
    let (_meridian, control) = headless(directory.path());
    let written = directory.path().join("lines");
    let script = format!(
        "echo one > {path}\necho two >> {path}",
        path = written.display()
    );
    said(&control, &["spawn", "sh", "-c", &script]);
    let deadline = Instant::now() + Duration::from_secs(10);
    while std::fs::read_to_string(&written).map_or(true, |lines| !lines.ends_with("two\n")) {
        assert!(Instant::now() < deadline, "the second line never ran");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(std::fs::read_to_string(&written).unwrap(), "one\ntwo\n");
}

#[test]
fn dim_command_and_event_help_match_compositor() {
    let help = Command::new(env!("CARGO_BIN_EXE_meridian"))
        .args(["event", "--help"])
        .output()
        .expect("meridian event --help runs");
    assert!(help.status.success());
    let text = String::from_utf8_lossy(&help.stdout);
    for kind in meridian::control::EVENT_KINDS {
        assert!(text.contains(kind), "event --help omits {kind}:\n{text}");
    }
    assert!(
        !text.contains("rather than"),
        "event --help contains 'rather than':\n{text}"
    );

    let completions = Command::new(env!("CARGO_BIN_EXE_meridian"))
        .args(["completions", "nushell"])
        .output()
        .expect("meridian completions nushell runs");
    assert!(completions.status.success());
    assert!(
        String::from_utf8_lossy(&completions.stdout).contains("meridian dim"),
        "completions omit `meridian dim`"
    );

    let output_help = Command::new(env!("CARGO_BIN_EXE_meridian"))
        .args(["output", "--help"])
        .output()
        .expect("meridian output --help runs");
    assert!(output_help.status.success());
    assert!(
        !String::from_utf8_lossy(&output_help.stdout).contains("colour"),
        "output --help uses British spelling"
    );

    let invalid = Command::new(env!("CARGO_BIN_EXE_meridian"))
        .args(["dim", "maybe"])
        .output()
        .expect("meridian dim runs");
    assert!(!invalid.status.success());

    let directory = tempfile::tempdir().unwrap();
    let (_meridian, control) = headless(directory.path());
    said(&control, &["dim", "on"]);
    said(&control, &["dim", "off"]);
}
