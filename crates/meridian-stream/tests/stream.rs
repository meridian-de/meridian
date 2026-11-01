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
            .args(["--output", "HEADLESS-1", "--log"])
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
        .chunks_exact(WIDTH * HEIGHT * 3)
        .map(<[u8]>::to_vec)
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
fn a_display_already_taken_is_refused() {
    let session = Session::start();
    let first = Stream::start(&session);
    thread::sleep(Duration::from_millis(300));
    // Its input stays open: closing it would stop it before it hears.
    let mut second = session
        .command(env!("CARGO_BIN_EXE_meridian-stream"))
        .args(["--output", "HEADLESS-1"])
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
            .args(["--output", "NOWHERE-1"])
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
