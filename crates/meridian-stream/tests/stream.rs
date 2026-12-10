//! A headless compositor's display encoded as it is drawn, and what comes of
//! it decoded again.

#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

use std::{
    fs,
    io::Write,
    os::unix::fs::MetadataExt,
    path::PathBuf,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use meridian_testing::{Session, Window};

const RED: u32 = 0xff0000;
const WIDTH: usize = 960;
const HEIGHT: usize = 640;

struct Stream {
    child: Child,
    path: PathBuf,
    log: PathBuf,
}

struct Ended {
    format: &'static str,
    stream: Vec<u8>,
    log: String,
}

impl Stream {
    fn start(session: &Session) -> Self {
        let path = session.directory().join("stream.h265");
        let log = session.directory().join("stream.log");
        let child = session
            .command(env!("CARGO_BIN_EXE_meridian-stream"))
            .args(["encode", "--output", "HEADLESS-1", "--log"])
            .arg(&log)
            .arg(&path)
            .stdin(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("the stream runs");
        Self { child, path, log }
    }

    fn stop(mut self) -> Option<Ended> {
        drop(self.child.stdin.take());
        let asked = Instant::now();
        while self.child.try_wait().unwrap().is_none() {
            assert!(
                asked.elapsed() < Duration::from_secs(30),
                "the stream did not stop"
            );
            thread::sleep(Duration::from_millis(10));
        }
        let output = self.child.wait_with_output().unwrap();
        let said = String::from_utf8_lossy(&output.stderr);
        let without_gpu = std::env::var_os("MERIDIAN_TESTS_WITHOUT_GPU").is_some();
        if said.contains("encodes nothing") || (without_gpu && said.contains("gives no frames")) {
            return None;
        }
        assert!(output.status.success(), "the stream failed: {said}");
        let mode = fs::metadata(&self.path).unwrap().mode();
        assert_eq!(mode & 0o777, 0o600, "the stream is open to others");
        Some(Ended {
            format: if said.contains("H264") {
                "h264"
            } else {
                "hevc"
            },
            stream: fs::read(&self.path).unwrap(),
            log: fs::read_to_string(&self.log).unwrap(),
        })
    }
}

fn decoded(ended: &Ended) -> Vec<Vec<u8>> {
    let mut ffmpeg = Command::new("ffmpeg")
        .args(["-v", "error", "-f", ended.format, "-i", "-"])
        .args(["-f", "rawvideo", "-pix_fmt", "rgb24", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("ffmpeg to decode with");
    let mut input = ffmpeg.stdin.take().unwrap();
    let stream = ended.stream.clone();
    let feeding = thread::spawn(move || input.write_all(&stream));
    let output = ffmpeg.wait_with_output().unwrap();
    feeding.join().unwrap().unwrap();
    assert!(
        output.status.success() && output.stderr.is_empty(),
        "ffmpeg: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
        .stdout
        .as_chunks::<{ WIDTH * HEIGHT * 3 }>()
        .0
        .iter()
        .map(|frame| frame.to_vec())
        .collect()
}

fn middle(picture: &[u8]) -> [u8; 3] {
    let at = (HEIGHT / 2 * WIDTH + WIDTH / 2) * 3;
    [picture[at], picture[at + 1], picture[at + 2]]
}

fn close_to(pixel: [u8; 3], wanted: [u8; 3]) -> bool {
    pixel
        .iter()
        .zip(wanted)
        .all(|(&got, wanted)| got.abs_diff(wanted) <= 16)
}

fn stages(log: &str, name: &str) -> Vec<f64> {
    log.lines()
        .filter_map(|line| {
            line.split(' ')
                .find_map(|field| field.strip_prefix(name)?.strip_prefix('='))
                .and_then(|value| value.parse().ok())
        })
        .collect()
}

#[test]
fn what_the_display_shows_comes_out_of_the_stream() {
    let session = Session::start();
    let window = Window::open(session.compositor(), "red");
    window.paint(RED);
    session.compositor().settle();
    let stream = Stream::start(&session);
    // The window goes dark, then red at the last, frame by frame.
    for step in 0..30 {
        window.paint(0x010101 * (step * 4));
        thread::sleep(Duration::from_millis(20));
    }
    window.paint(RED);
    thread::sleep(Duration::from_millis(300));
    let Some(ended) = stream.stop() else {
        return;
    };
    let pictures = decoded(&ended);
    assert!(
        pictures.len() > 10,
        "{} pictures of a window changing 30 times",
        pictures.len()
    );
    let last = pictures.last().unwrap();
    assert!(
        close_to(middle(last), [255, 0, 0]),
        "the last picture's middle is {:?}",
        middle(last)
    );
    let logged = stages(&ended.log, "encoded");
    assert_eq!(logged.len(), pictures.len(), "{}", ended.log);
    assert!(ended.log.lines().next().unwrap().contains("key=1"));
    assert!(ended.log.lines().skip(1).all(|line| line.contains("key=0")));
    for (encoded, converted) in logged.iter().zip(stages(&ended.log, "converted")) {
        assert!(*encoded >= converted, "{}", ended.log);
    }
}

#[test]
fn a_still_display_writes_only_its_first_picture() {
    let session = Session::start();
    let window = Window::open(session.compositor(), "red");
    window.paint(RED);
    session.compositor().settle();
    let stream = Stream::start(&session);
    thread::sleep(Duration::from_millis(500));
    let Some(ended) = stream.stop() else {
        return;
    };
    assert_eq!(ended.log.lines().count(), 1, "{}", ended.log);
    let pictures = decoded(&ended);
    assert_eq!(pictures.len(), 1);
    assert!(close_to(middle(&pictures[0]), [255, 0, 0]));
}

#[test]
fn a_picture_turned_for_its_panel_is_coded_in_the_panel_s_rows() {
    let session = Session::start();
    let window = Window::open(session.compositor(), "red");
    window.paint(RED);
    session.compositor().settle();
    let path = session.directory().join("turned.h265");
    let mut child = session
        .command(env!("CARGO_BIN_EXE_meridian-stream"))
        .args(["encode", "--output", "HEADLESS-1", "--turn", "90"])
        .arg(&path)
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the stream runs");
    thread::sleep(Duration::from_millis(500));
    drop(child.stdin.take());
    let output = child.wait_with_output().unwrap();
    let said = String::from_utf8_lossy(&output.stderr);
    if said.contains("encodes nothing") {
        return;
    }
    assert!(output.status.success(), "{said}");
    assert!(said.contains(&format!("({HEIGHT}, {WIDTH})")), "{said}");
    let shape = Command::new("ffprobe")
        .args(["-v", "error", "-f", "hevc", "-show_entries"])
        .args(["stream=width,height", "-of", "csv=p=0"])
        .arg(&path)
        .output()
        .expect("ffprobe");
    assert_eq!(
        String::from_utf8_lossy(&shape.stdout).trim(),
        format!("{HEIGHT},{WIDTH}")
    );
}

#[test]
fn a_stream_says_it_is_coded_in_bt601() {
    let session = Session::start();
    let window = Window::open(session.compositor(), "red");
    window.paint(RED);
    session.compositor().settle();
    let stream = Stream::start(&session);
    thread::sleep(Duration::from_millis(300));
    let path = stream.path.clone();
    if stream.stop().is_none() {
        return;
    }
    let matrix = Command::new("ffprobe")
        .args(["-v", "error", "-f", "hevc", "-show_entries"])
        .args(["stream=color_space,color_range", "-of", "csv=p=0"])
        .arg(&path)
        .output()
        .expect("ffprobe");
    assert_eq!(
        String::from_utf8_lossy(&matrix.stdout).trim(),
        "tv,smpte170m"
    );
}

fn plays_red(flags: &[&str]) {
    let session = Session::start();
    let window = Window::open(session.compositor(), "stream");
    window.paint(RED);
    session.compositor().settle();
    let stream = Stream::start(&session);
    for step in 0..120 {
        window.paint(0xc0_0000 + (step % 16) * 0x04_0000);
        thread::sleep(Duration::from_millis(16));
    }
    let path = stream.path.clone();
    if stream.stop().is_none() {
        return;
    }
    window.paint(0x00ff00);
    session.compositor().settle();
    let player = session
        .command(env!("CARGO_BIN_EXE_meridian-stream"))
        .arg("play")
        .args(flags)
        .arg(&path)
        .stderr(Stdio::piped())
        .spawn()
        .expect("the player runs");
    thread::sleep(Duration::from_millis(500));
    let shot = session.compositor().screenshot();
    let output = player.wait_with_output().unwrap();
    let said = String::from_utf8_lossy(&output.stderr);
    if said.contains("no decoder here") {
        return;
    }
    assert!(output.status.success(), "{said}");
    assert!(said.contains("through Vulkan Video"), "{said}");
    assert!(said.contains("pictures shown"), "{said}");
    let [red, green, blue] = shot.pixel(
        i32::try_from(shot.width / 2).unwrap(),
        i32::try_from(shot.height / 2).unwrap(),
    );
    assert!(
        red > 170 && green < 60 && blue < 60,
        "the middle of the picture is {red} {green} {blue}: {said}"
    );
}

#[test]
fn a_stream_plays_from_buffers_of_nv12() {
    plays_red(&[]);
}

#[test]
fn a_stream_plays_from_rgb_where_nv12_is_not_taken() {
    plays_red(&["--rgb"]);
}

#[test]
fn a_picture_kept_without_being_read_can_still_be_predicted_from() {
    let session = Session::start();
    let mut player = session
        .command(env!("CARGO_BIN_EXE_meridian-stream"))
        .arg("play")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/data/going-around.h265"
        ))
        .stderr(Stdio::piped())
        .spawn()
        .expect("the player runs");
    let mut shots = 0;
    while player.try_wait().unwrap().is_none() {
        if let Some(shot) = session.compositor().try_screenshot() {
            let corner = shot.pixel(96, 64);
            assert!(
                close_to(corner, [208, 208, 208]),
                "the corner is {corner:?}"
            );
            shots += 1;
        }
    }
    let output = player.wait_with_output().unwrap();
    let said = String::from_utf8_lossy(&output.stderr);
    if said.contains("no decoder here") {
        return;
    }
    assert!(output.status.success(), "{said}");
    assert!(said.contains("through Vulkan Video"), "{said}");
    assert!(shots > 5, "{shots} screenshots while it played");
}

#[test]
fn a_display_already_taken_is_refused() {
    let session = Session::start();
    let first = Stream::start(&session);
    thread::sleep(Duration::from_millis(300));
    // Its input stays open: closing it would stop it before it hears.
    let mut second = session
        .command(env!("CARGO_BIN_EXE_meridian-stream"))
        .args(["encode", "--output", "HEADLESS-1"])
        .arg(session.directory().join("second.h265"))
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the stream runs");
    let _input = second.stdin.take();
    let asked = Instant::now();
    while second.try_wait().unwrap().is_none() {
        assert!(
            asked.elapsed() < Duration::from_secs(10),
            "the second stream was not refused"
        );
        thread::sleep(Duration::from_millis(10));
    }
    let output = second.wait_with_output().unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("HEADLESS-1 gives no frames"),
        "{output:?}"
    );
    first.stop();
}

#[test]
fn a_display_that_is_not_there_is_said_to_be_missing() {
    let session = Session::start();
    let output = session.run({
        let mut command = session.command(env!("CARGO_BIN_EXE_meridian-stream"));
        command
            .args(["encode", "--output", "NOWHERE-1"])
            .arg(session.directory().join("stream.h265"));
        command
    });
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("there is no display named NOWHERE-1")
            || String::from_utf8_lossy(&output.stderr)
                .contains("there is no display named NOWHERE-1"),
        "{output:?}"
    );
}
