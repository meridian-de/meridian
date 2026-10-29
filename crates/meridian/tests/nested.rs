//! The `meridian` program run inside another compositor: here, meridian.

#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

mod support;

use std::{
    io::{BufRead, BufReader, Write},
    os::{
        fd::AsRawFd,
        unix::{fs::FileTypeExt, net::UnixStream},
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::Mutex,
    time::{Duration, Instant},
};

use rustix::io::{FdFlags, fcntl_setfd};
use support::{
    Heard, RED, Session, Solid, assert_color, close_to, locker::Locker, solid::Running, wait_until,
};
use wayland_protocols::wp::content_type::v1::client::wp_content_type_v1::Type;

const TITLEBAR: i32 = 40;

/// Held while a connection is handed down, so no other child started
/// meanwhile inherits it.
static HANDING_DOWN: Mutex<()> = Mutex::new(());

struct Nested {
    child: Child,
    directory: tempfile::TempDir,
    control: PathBuf,
}

impl Nested {
    fn start(host: &Session, size: &str) -> Self {
        Self::start_with(host, &["--output-size", size], tempfile::tempdir().unwrap())
    }

    fn start_with(host: &Session, arguments: &[&str], directory: tempfile::TempDir) -> Self {
        let control = directory.path().join("control.sock");
        let connection = host.connect();
        let handing_down = HANDING_DOWN.lock().unwrap();
        // Handed down to the child, which takes it as its connection.
        fcntl_setfd(&connection, FdFlags::empty()).unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_meridian"))
            .args(arguments)
            .arg("--control")
            .arg(&control)
            .env("WAYLAND_SOCKET", connection.as_raw_fd().to_string())
            .env("XDG_RUNTIME_DIR", directory.path())
            // Window sizes and screen time kept there, not in the user's.
            .env("XDG_STATE_HOME", directory.path().join("state"))
            .env_remove("WAYLAND_DISPLAY")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("meridian runs");
        drop(connection);
        drop(handing_down);
        wait_for(&control);
        Self {
            child,
            directory,
            control,
        }
    }

    fn ask(&self, words: &[&str]) -> serde_json::Value {
        let mut stream = UnixStream::connect(&self.control).expect("meridian is listening");
        stream
            .write_all(format!("{}\n", words.join("\x1f")).as_bytes())
            .unwrap();
        let mut line = String::new();
        BufReader::new(stream).read_line(&mut line).unwrap();
        let answer: serde_json::Value = serde_json::from_str(&line).expect("a line of JSON");
        assert_eq!(answer["ok"], true, "{words:?}: {answer}");
        answer
    }

    fn connect(&self) -> UnixStream {
        let socket = std::fs::read_dir(self.directory.path())
            .unwrap()
            .filter_map(Result::ok)
            .find(|entry| {
                entry.file_type().is_ok_and(|kind| kind.is_socket())
                    && entry.file_name().to_string_lossy().starts_with("wayland-")
            })
            .expect("a Wayland socket")
            .path();
        UnixStream::connect(socket).unwrap()
    }

    fn ended_well(&mut self) -> bool {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status.success();
            }
            assert!(Instant::now() < deadline, "meridian never ended");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Nested {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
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

#[test]
fn meridian_runs_as_a_window_of_itself() {
    let host = Session::start();
    let mut nested = Nested::start(&host, "500x400");
    let window = host.wait_window("meridian");
    assert_eq!((window.width, window.height), (500, 400 + TITLEBAR));

    let _inner = Solid::new("inner", 0xFF0000)
        .size(200, 100)
        .run(nested.connect());
    nested.ask(&["test", "wait", "window", "inner"]);
    nested.ask(&["test", "wait", "idle"]);
    host.settle();
    // The inner window sits in the middle of the nested output.
    let middle = (window.x + 250, window.y + TITLEBAR + 200);
    wait_until(
        || close_to(host.screenshot().pixel(middle.0, middle.1), RED),
        "the inner window shows through",
    );
    assert_color(&host.screenshot(), middle, RED);

    nested.ask(&["quit"]);
    assert!(nested.ended_well());
}

#[test]
fn closing_the_last_window_ends_it() {
    let host = Session::start();
    let mut nested = Nested::start(&host, "500x400");
    let window = host.wait_window("meridian");
    host.request(meridian::control::Request::Close(window.id));
    assert!(nested.ended_well());
}

#[test]
fn a_click_on_the_window_reaches_the_window_inside() {
    let host = Session::start();
    let nested = Nested::start(&host, "500x400");
    let window = host.wait_window("meridian");
    let mut windows = Vec::new();
    for (app_id, x) in [("left", 0), ("right", 250)] {
        windows.push(
            Solid::new(app_id, 0x0000FF)
                .size(200, 100)
                .run(nested.connect()),
        );
        let id = nested.ask(&["test", "wait", "window", app_id])["window"]["id"].to_string();
        nested.ask(&["window", "move", &id, &x.to_string(), "0"]);
    }
    nested.ask(&["test", "wait", "idle"]);
    let focused = || {
        nested.ask(&["window"])["windows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|window| window["focused"] == true)
            .map(|window| window["app_id"].as_str().unwrap().to_owned())
    };
    assert_eq!(focused().as_deref(), Some("right"));

    host.click(window.x + 50, window.y + TITLEBAR + TITLEBAR + 50);
    wait_until(
        || focused().as_deref() == Some("left"),
        "the click focused left",
    );
}

#[test]
fn the_output_follows_its_window_as_the_host_sizes_it() {
    let host = Session::maximizing();
    let nested = Nested::start(&host, "500x400");
    let window = host.wait_window("meridian");
    host.maximize(window.id, meridian::control::Switch::On);
    let area = host.outputs()[0].usable;
    let size = || {
        let output = &nested.ask(&["output"])["outputs"][0];
        (output["width"].as_i64(), output["height"].as_i64())
    };
    wait_until(
        || {
            size()
                == (
                    Some(area.width.into()),
                    Some((area.height - TITLEBAR).into()),
                )
        },
        "the output took the maximized window's size",
    );
}

#[test]
fn a_window_closed_takes_its_output_and_leaves_the_rest() {
    let host = Session::start();
    let directory = tempfile::tempdir().unwrap();
    let mut nested = Nested::start_with(
        &host,
        &["--output-size", "400x300", "--outputs", "2"],
        directory,
    );
    host.wait_count(2);
    let window = host.wait_window("WL-2");
    host.request(meridian::control::Request::Close(window.id));
    let names = || -> Vec<String> {
        nested.ask(&["output"])["outputs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|output| output["name"].as_str().unwrap().to_owned())
            .collect()
    };
    wait_until(|| names() == ["WL-1"], "WL-2 went away");
    nested.ask(&["quit"]);
    assert!(nested.ended_well());
}

#[test]
fn a_fullscreen_window_of_still_pictures_keeps_the_refresh_rate_steady() {
    let host = Session::start();
    let nested = Nested::start(&host, "500x400");
    host.wait_window("meridian");
    let following = || nested.ask(&["output"])["outputs"][0]["adaptive_sync"] == true;
    let mut clients = Vec::new();
    for (app_id, content, follows) in [("pictures", Type::Photo, false), ("game", Type::Game, true)]
    {
        clients.push(
            Solid::new(app_id, 0x0000FF)
                .content(content)
                .playing()
                .with_input()
                .run(nested.connect()),
        );
        let id = nested.ask(&["test", "wait", "window", app_id])["window"]["id"].to_string();
        nested.ask(&["window", "fullscreen", &id, "on"]);
        wait_until(
            || {
                nested.ask(&["window"])["windows"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|window| window["app_id"] == app_id && window["fullscreen"] == true)
            },
            &format!("{app_id} fullscreen"),
        );
        if follows {
            wait_until(following, &format!("{app_id} followed"));
        } else {
            let heard = clients.last().unwrap().heard();
            for _ in 0..5 {
                heard.wait_since(heard.mark(), "a frame", |heard| {
                    matches!(heard, Heard::Framed(_))
                });
            }
            assert!(!following(), "{app_id} followed");
        }
        nested.ask(&["window", "fullscreen", &id, "off"]);
        wait_until(|| !following(), &format!("{app_id} back in its frame"));
    }
}

#[test]
fn the_refresh_rate_follows_a_fullscreen_window_only_while_it_is_in_sight() {
    let host = Session::start();
    let nested = Nested::start(&host, "500x400");
    host.wait_window("meridian");
    let following = || nested.ask(&["output"])["outputs"][0]["adaptive_sync"] == true;
    let _game = Solid::new("game", 0x0000FF)
        .content(Type::Game)
        .playing()
        .run(nested.connect());
    let id = nested.ask(&["test", "wait", "window", "game"])["window"]["id"].to_string();
    nested.ask(&["window", "fullscreen", &id, "on"]);
    wait_until(following, "game fullscreen");

    nested.ask(&["window", "minimize", &id, "on"]);
    wait_until(|| !following(), "game minimized");
    nested.ask(&["window", "minimize", &id, "off"]);
    wait_until(following, "game back");

    nested.ask(&["window", "workspace", &id, "2"]);
    nested.ask(&["workspace", "go", "1"]);
    wait_until(|| !following(), "game on another workspace");
    nested.ask(&["workspace", "go", "2"]);
    wait_until(following, "game shown again");

    nested.ask(&["overview", "on"]);
    wait_until(|| !following(), "game in the overview");
    nested.ask(&["overview", "off"]);
    wait_until(following, "overview closed");

    let locker = Locker::lock(nested.connect(), 0x000000);
    locker.wait_locked();
    wait_until(|| !following(), "game under the lock");
    locker.unlock();
    wait_until(following, "unlocked");
}

#[test]
fn a_fullscreen_window_that_stops_drawing_lets_the_refresh_rate_go() {
    let host = Session::start();
    let nested = Nested::start(&host, "500x400");
    host.wait_window("meridian");
    let following = || nested.ask(&["output"])["outputs"][0]["adaptive_sync"] == true;
    let _still = Solid::new("still", 0x0000FF)
        .content(Type::Game)
        .run(nested.connect());
    let id = nested.ask(&["test", "wait", "window", "still"])["window"]["id"].to_string();
    nested.ask(&["window", "fullscreen", &id, "on"]);
    wait_until(following, "still fullscreen");
    let drawn = Instant::now();
    wait_until(|| !following(), "still let go");
    let took = drawn.elapsed();
    assert!(took >= Duration::from_millis(500), "let go after {took:?}");
    // Taking a new state, it draws again.
    nested.ask(&["window", "maximize", &id, "on"]);
    wait_until(following, "still drawing again");

    let _game = Solid::new("game", 0x00FF00)
        .content(Type::Game)
        .playing()
        .run(nested.connect());
    let id = nested.ask(&["test", "wait", "window", "game"])["window"]["id"].to_string();
    nested.ask(&["window", "fullscreen", &id, "on"]);
    wait_until(following, "game fullscreen");
    std::thread::sleep(Duration::from_millis(1500));
    assert!(following(), "game drawing let go");
}

fn two_paces(host: &Session) -> (Nested, [Running; 2]) {
    let directory = tempfile::tempdir().unwrap();
    let nested = Nested::start_with(
        host,
        &["--output-size", "400x300", "--outputs", "2"],
        directory,
    );
    host.wait_count(2);
    let second = host.wait_window("WL-2");
    let clients = [("first", "WL-1"), ("second", "WL-2")].map(|(app_id, output)| {
        let client = Solid::new(app_id, 0x0000FF)
            .fullscreen_on(output)
            .playing()
            .with_input()
            .run(nested.connect());
        nested.ask(&["test", "wait", "window", app_id]);
        client
    });
    host.minimize(second.id, meridian::control::Switch::On);
    std::thread::sleep(Duration::from_millis(500));
    (nested, clients)
}

#[test]
fn a_window_draws_at_the_pace_of_its_own_display() {
    let host = Session::start();
    let (_nested, clients) = two_paces(&host);
    let marks = clients.each_ref().map(|client| client.heard().mark());
    std::thread::sleep(Duration::from_secs(2));
    let [first, second] = [0, 1].map(|index| {
        clients[index].heard().heard()[marks[index]..]
            .iter()
            .filter(|heard| matches!(heard, Heard::Framed(_)))
            .count()
    });
    assert!(first >= 30, "the window on WL-1 drew {first} frames");
    assert!(second <= 8, "the window on WL-2 drew {second} frames");
}

#[test]
fn fifo_updates_wait_for_their_own_display() {
    let host = Session::start();
    let (_nested, clients) = two_paces(&host);
    let Heard::Opened { surface, .. } = clients[1]
        .heard()
        .wait_for("a window", |heard| matches!(heard, Heard::Opened { .. }))
    else {
        unreachable!()
    };
    let started = Instant::now();
    let shown = support::pacing::fifo_commits(&surface, 3);
    assert_eq!((shown.presented, shown.discarded), (3, 0), "{shown:?}");
    let took = started.elapsed();
    assert!(took >= Duration::from_millis(1500), "shown within {took:?}");
}

#[test]
fn under_vrr_a_timed_update_is_shown_no_sooner_than_asked() {
    let host = Session::start();
    let nested = Nested::start(&host, "500x400");
    host.wait_window("meridian");
    let following = || nested.ask(&["output"])["outputs"][0]["adaptive_sync"] == true;
    let game = Solid::new("game", 0x0000FF)
        .content(Type::Game)
        .playing()
        .with_input()
        .run(nested.connect());
    let id = nested.ask(&["test", "wait", "window", "game"])["window"]["id"].to_string();
    nested.ask(&["window", "fullscreen", &id, "on"]);
    wait_until(following, "game fullscreen");
    let Heard::Opened { surface, .. } = game
        .heard()
        .wait_for("a window", |heard| matches!(heard, Heard::Opened { .. }))
    else {
        unreachable!()
    };
    let started = Instant::now();
    let shown = support::pacing::timed_commit(&surface, Duration::from_millis(300));
    assert_eq!(shown.presented, 1, "{shown:?}");
    let took = shown.last.expect("shown") - started;
    assert!(took >= Duration::from_millis(300), "shown after {took:?}");
}
