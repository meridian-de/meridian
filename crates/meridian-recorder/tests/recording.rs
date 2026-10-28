//! Recordings of a headless compositor, made the way the shell makes them:
//! the recorder started on a display, then stopped by closing its input.

#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

use std::{
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::{Child, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use meridian_testing::{Session, Window};
use openh264::{OpenH264API, decoder::Decoder, formats::YUVSource};

const RED: u32 = 0xff0000;

struct Recorder {
    child: Child,
    path: PathBuf,
}

impl Recorder {
    fn start(session: &Session, arguments: &[&str]) -> Self {
        let path = session.directory().join("recording.mp4");
        let child = session
            .command(env!("CARGO_BIN_EXE_meridian-recorder"))
            .args(arguments)
            .arg(&path)
            .stdin(Stdio::piped())
            .spawn()
            .expect("the recorder runs");
        Self { child, path }
    }

    fn stop(self) -> Vec<u8> {
        self.stop_within(Duration::from_secs(30))
    }

    fn stop_within(mut self, most: Duration) -> Vec<u8> {
        drop(self.child.stdin.take());
        let asked = Instant::now();
        let status = loop {
            if let Some(status) = self.child.try_wait().expect("the recorder is there") {
                break status;
            }
            if asked.elapsed() > most {
                let _ = self.child.kill();
                let _ = self.child.wait();
                panic!("the recorder took over {most:?} to stop");
            }
            thread::sleep(Duration::from_millis(10));
        };
        assert!(status.success(), "the recorder failed: {status}");
        let mode = fs::metadata(&self.path).expect("a recording").mode();
        assert_eq!(mode & 0o777, 0o600, "the recording is open to others");
        fs::read(&self.path).expect("the recording is written")
    }
}

fn record(session: &Session, arguments: &[&str]) -> Vec<u8> {
    let recorder = Recorder::start(session, arguments);
    thread::sleep(Duration::from_secs(1));
    recorder.stop()
}

struct Track {
    kind: [u8; 4],
    width: u16,
    height: u16,
    config: Vec<u8>,
    samples: Vec<(Vec<u8>, bool)>,
    durations: Vec<u32>,
}

fn boxes(bytes: &[u8]) -> Vec<([u8; 4], &[u8], usize)> {
    let mut found = Vec::new();
    let mut at = 0;
    while at + 8 <= bytes.len() {
        let size = u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
        let kind = bytes[at + 4..at + 8].try_into().unwrap();
        found.push((kind, &bytes[at + 8..at + size], at));
        at += size;
    }
    found
}

fn child(bytes: &[u8], kind: [u8; 4]) -> &[u8] {
    boxes(bytes)
        .into_iter()
        .find(|(found, _, _)| *found == kind)
        .map_or_else(
            || panic!("no {} box", String::from_utf8_lossy(&kind)),
            |(_, body, _)| body,
        )
}

fn tracks(file: &[u8]) -> Vec<Track> {
    let top = boxes(file);
    let moov = top.iter().find(|(kind, _, _)| kind == b"moov").unwrap().1;
    let mut tracks: Vec<Track> = boxes(moov)
        .into_iter()
        .filter(|(kind, _, _)| kind == b"trak")
        .map(|(_, trak, _)| {
            let stsd = child(
                child(child(child(trak, *b"mdia"), *b"minf"), *b"stbl"),
                *b"stsd",
            );
            let entry = &boxes(&stsd[8..])[0];
            let (kind, body) = (entry.0, entry.1);
            let visual = kind != *b"Opus";
            Track {
                kind,
                width: if visual {
                    u16::from_be_bytes([body[24], body[25]])
                } else {
                    0
                },
                height: if visual {
                    u16::from_be_bytes([body[26], body[27]])
                } else {
                    0
                },
                config: if visual {
                    boxes(&body[78..])[0].1.to_vec()
                } else {
                    Vec::new()
                },
                samples: Vec::new(),
                durations: Vec::new(),
            }
        })
        .collect();
    for (kind, moof, start) in &top {
        if kind != b"moof" {
            continue;
        }
        for (_, traf, _) in boxes(moof)
            .into_iter()
            .filter(|(kind, _, _)| kind == b"traf")
        {
            let tfhd = child(traf, *b"tfhd");
            let track = u32::from_be_bytes(tfhd[4..8].try_into().unwrap()) as usize;
            let trun = child(traf, *b"trun");
            let count = u32::from_be_bytes(trun[4..8].try_into().unwrap()) as usize;
            let mut at = start + u32::from_be_bytes(trun[8..12].try_into().unwrap()) as usize;
            for sample in trun[12..].chunks_exact(12).take(count) {
                let size = u32::from_be_bytes(sample[4..8].try_into().unwrap()) as usize;
                let flags = u32::from_be_bytes(sample[8..12].try_into().unwrap());
                tracks[track - 1]
                    .samples
                    .push((file[at..at + size].to_vec(), flags & 0x0001_0000 == 0));
                tracks[track - 1]
                    .durations
                    .push(u32::from_be_bytes(sample[..4].try_into().unwrap()));
                at += size;
            }
        }
    }
    tracks
}

fn annex_b(config: &[u8], sample: &[u8]) -> Vec<u8> {
    let mut stream = Vec::new();
    let sps_length = u16::from_be_bytes([config[6], config[7]]) as usize;
    let sps = &config[8..8 + sps_length];
    let pps_at = 8 + sps_length + 1;
    let pps_length = u16::from_be_bytes([config[pps_at], config[pps_at + 1]]) as usize;
    let pps = &config[pps_at + 2..pps_at + 2 + pps_length];
    let mut rest = sample;
    let mut units = vec![sps, pps];
    while rest.len() >= 4 {
        let length = u32::from_be_bytes(rest[..4].try_into().unwrap()) as usize;
        units.push(&rest[4..4 + length]);
        rest = &rest[4 + length..];
    }
    for unit in units {
        stream.extend_from_slice(&[0, 0, 0, 1]);
        stream.extend_from_slice(unit);
    }
    stream
}

fn session_with_red_window() -> (Session, Window) {
    let session = Session::start();
    let window = Window::open(session.compositor(), "red");
    window.paint(RED);
    (session, window)
}

#[test]
fn the_display_is_recorded_as_it_shows() {
    let (session, _window) = session_with_red_window();
    let file = record(&session, &["--output", "HEADLESS-1", "--cpu"]);
    let tracks = tracks(&file);
    let video = &tracks[0];
    assert_eq!(&video.kind, b"avc1");
    assert_eq!((video.width, video.height), (960, 640));
    let (first, key) = &video.samples[0];
    assert!(key, "the first picture is decoded on its own");

    // SAFETY: the system's openh264 2.6, as the recorder loads it.
    #[expect(unsafe_code, reason = "openh264 is loaded from the system")]
    let api = unsafe { OpenH264API::from_blob_path_unchecked("libopenh264.so.8") }.unwrap();
    let mut decoder =
        Decoder::with_api_config(api, openh264::decoder::DecoderConfig::new()).unwrap();
    let picture = decoder
        .decode(&annex_b(&video.config, first))
        .unwrap()
        .expect("a picture");
    let (y_stride, u_stride, v_stride) = picture.strides();
    // The window's middle: red in BT.709 limited range.
    let (x, y) = (480, 320);
    let luma = picture.y()[y * y_stride + x];
    let blue = picture.u()[y / 2 * u_stride + x / 2];
    let red = picture.v()[y / 2 * v_stride + x / 2];
    assert!(luma.abs_diff(63) <= 3, "luma {luma}");
    assert!(blue.abs_diff(102) <= 3, "blue difference {blue}");
    assert!(red.abs_diff(240) <= 3, "red difference {red}");
}

#[test]
fn the_gpu_encodes_where_it_can() {
    let (session, window) = session_with_red_window();
    let recorder = Recorder::start(&session, &["--output", "HEADLESS-1"]);
    for step in 0..30 {
        window.paint(0x010101 * (step * 8));
        thread::sleep(Duration::from_millis(30));
    }
    let tracks = tracks(&recorder.stop());
    let video = &tracks[0];
    assert!(matches!(&video.kind, b"hvc1" | b"avc1"));
    assert_eq!((video.width, video.height), (960, 640));
    assert!(video.samples[0].1);
    assert!(
        video.samples.len() > 10,
        "{} pictures of a window changing 30 times",
        video.samples.len()
    );
    assert!(video.samples[1..].iter().any(|(_, key)| !key));
}

#[test]
fn an_area_is_recorded_at_its_own_size() {
    let (session, _window) = session_with_red_window();
    let file = record(
        &session,
        &["--output", "HEADLESS-1", "--area", "301,181,301x99"],
    );
    let video = &tracks(&file)[0];
    // Rounded down to even sizes, which 4:2:0 needs.
    assert_eq!((video.width, video.height), (300, 98));
}

#[test]
fn what_the_output_plays_is_recorded_with_the_picture() {
    let session = Session::builder().pipewire().start();
    let pipewire = |program: &str, arguments: &[&str]| {
        let status = session
            .command(program)
            .args(arguments)
            .stdout(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "{program} failed");
    };
    pipewire(
        "pw-cli",
        &[
            "create-node",
            "adapter",
            "{ factory.name=support.null-audio-sink node.name=speakers \
             media.class=Audio/Sink object.linger=true audio.position=[FL FR] }",
        ],
    );
    let tone = session.directory().join("tone.wav");
    write_tone(&tone);
    let mut player = session.command("pw-play").arg(&tone).spawn().unwrap();
    let _window = Window::open(session.compositor(), "red");
    let file = record(&session, &["--output", "HEADLESS-1", "--system-sound"]);
    player.kill().unwrap();
    player.wait().unwrap();

    let tracks = tracks(&file);
    let sound = tracks
        .iter()
        .find(|track| &track.kind == b"Opus")
        .expect("a sound track");
    assert!(
        sound.samples.len() >= 40,
        "{} packets in a second",
        sound.samples.len()
    );
    let mut opus = opus::Decoder::new(48_000, opus::Channels::Stereo).unwrap();
    let mut heard = vec![0.0f32; 960 * 2];
    let loudest = sound
        .samples
        .iter()
        .map(|(packet, _)| {
            let samples = opus.decode_float(packet, &mut heard, false).unwrap();
            heard[..samples * 2]
                .iter()
                .fold(0.0f32, |most, sample| most.max(sample.abs()))
        })
        .fold(0.0f32, f32::max);
    // The tone peaks at a quarter of full scale.
    assert!((loudest - 0.25).abs() < 0.05, "loudest {loudest}");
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
        let phase = n as f32 * 440.0 * std::f32::consts::TAU / 48_000.0;
        let value = (phase.sin() * 8192.0) as i16;
        writer.write_sample(value).unwrap();
        writer.write_sample(value).unwrap();
    }
    writer.finalize().unwrap();
}

struct Changing {
    session: Session,
    painting: Arc<AtomicBool>,
    painter: Option<JoinHandle<()>>,
}

impl Changing {
    fn start((width, height): (u32, u32), hz: u32) -> Self {
        let session = Session::start();
        let mut randr = session.command("wlr-randr");
        randr.args([
            "--output",
            "HEADLESS-1",
            "--custom-mode",
            &format!("{width}x{height}@{hz}"),
        ]);
        let set = session.run(randr);
        assert!(set.status.success(), "{set:?}");
        session.compositor().settle();
        let window = Window::open(session.compositor(), "changing");
        let painting = Arc::new(AtomicBool::new(true));
        let still = Arc::clone(&painting);
        let painter = thread::spawn(move || {
            let mut shade = 0;
            while still.load(Ordering::Relaxed) {
                window.paint(0x010101 * (shade % 200));
                shade += 1;
                thread::sleep(Duration::from_millis(1));
            }
        });
        Self {
            session,
            painting,
            painter: Some(painter),
        }
    }

    fn durations(&self, arguments: &[&str], seconds: u64) -> Vec<f64> {
        let recorder = Recorder::start(&self.session, arguments);
        thread::sleep(Duration::from_secs(seconds));
        let durations = &tracks(&recorder.stop())[0].durations;
        durations[5..durations.len() - 1]
            .iter()
            .map(|&ticks| f64::from(ticks) / 90.0)
            .collect()
    }
}

impl Drop for Changing {
    fn drop(&mut self) {
        self.painting.store(false, Ordering::Relaxed);
        if let Some(painter) = self.painter.take() {
            let _ = painter.join();
        }
    }
}

fn mean(durations: &[f64]) -> f64 {
    durations.iter().sum::<f64>() / durations.len() as f64
}

#[test]
fn frames_are_timed_by_the_refreshes_that_showed_them() {
    let changing = Changing::start((960, 640), 144);
    let durations = changing.durations(&["--output", "HEADLESS-1"], 2);
    let period = 1000.0 / 144.0;
    let on_refreshes = durations
        .iter()
        .filter(|&&duration| {
            let refreshes = (duration / period).round();
            refreshes >= 1.0 && (duration - refreshes * period).abs() < 1.5
        })
        .count();
    assert!(
        on_refreshes * 10 >= durations.len() * 9,
        "{on_refreshes} of {} frames last whole refreshes: {durations:?}",
        durations.len()
    );
    // Two refreshes and three in turn, sixty a second all the same.
    let rate = 1000.0 / mean(&durations);
    assert!((rate - 60.0).abs() < 2.0, "{rate} frames a second");
}

#[test]
fn at_the_display_s_own_rate_every_refresh_is_kept() {
    let changing = Changing::start((960, 640), 144);
    let durations = changing.durations(&["--output", "HEADLESS-1", "--rate", "144"], 2);
    let rate = 1000.0 / mean(&durations);
    assert!((rate - 144.0).abs() < 5.0, "{rate} frames a second");
}

#[test]
fn a_recording_stops_at_once_while_the_screen_keeps_changing() {
    // Encoded on the CPU, sixty a second come faster than they are
    // encoded.
    let changing = Changing::start((2560, 1440), 60);
    let recorder = Recorder::start(&changing.session, &["--output", "HEADLESS-1", "--cpu"]);
    thread::sleep(Duration::from_secs(1));
    let file = recorder.stop_within(Duration::from_secs(2));
    assert!(!tracks(&file)[0].samples.is_empty());
}
