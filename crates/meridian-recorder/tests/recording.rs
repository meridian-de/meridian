//! Recordings of a headless compositor, made the way the shell makes them:
//! the recorder started on a display, then stopped by closing its input.

#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

use std::{
    fs,
    io::{self, Write},
    os::{
        fd::AsFd,
        unix::{fs::MetadataExt, net::UnixStream},
    },
    path::{Path, PathBuf},
    process::{Child, Stdio},
    sync::mpsc,
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use meridian_testing::{Session, Window};
use openh264::{OpenH264API, decoder::Decoder, formats::YUVSource};
use rustix::{
    event::{PollFd, PollFlags, poll},
    fs::{MemfdFlags, memfd_create},
};
use wayland_client::{
    Connection, Dispatch, QueueHandle,
    backend::WaylandError,
    delegate_noop,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_buffer::WlBuffer,
        wl_callback::{self, WlCallback},
        wl_compositor::WlCompositor,
        wl_registry::WlRegistry,
        wl_shm::{self, WlShm},
        wl_shm_pool::WlShmPool,
        wl_surface::WlSurface,
    },
};
use wayland_protocols::xdg::shell::client::{
    xdg_surface::{self, XdgSurface},
    xdg_toplevel::XdgToplevel,
    xdg_wm_base::{self, XdgWmBase},
};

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
            for sample in trun[12..].as_chunks::<12>().0.iter().take(count) {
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

const CHANGE_SIDE: i32 = 64;

struct ChangingClient {
    surface: WlSurface,
    buffers: [WlBuffer; 2],
    next: usize,
    mapped: bool,
    ready: Option<mpsc::Sender<()>>,
}

impl ChangingClient {
    fn commit_next(&mut self, qh: &QueueHandle<Self>) {
        self.surface.attach(Some(&self.buffers[self.next]), 0, 0);
        self.surface.damage_buffer(0, 0, CHANGE_SIDE, CHANGE_SIDE);
        self.surface.frame(qh, ());
        self.surface.commit();
        self.next = 1 - self.next;
    }
}

delegate_noop!(ChangingClient: ignore WlCompositor);
delegate_noop!(ChangingClient: ignore WlShm);
delegate_noop!(ChangingClient: ignore WlShmPool);
delegate_noop!(ChangingClient: ignore WlBuffer);
delegate_noop!(ChangingClient: ignore WlSurface);
delegate_noop!(ChangingClient: ignore XdgToplevel);

impl Dispatch<WlRegistry, GlobalListContents> for ChangingClient {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wayland_client::protocol::wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<XdgWmBase, ()> for ChangingClient {
    fn event(
        _: &mut Self,
        wm_base: &XdgWmBase,
        event: xdg_wm_base::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm_base.pong(serial);
        }
    }
}

impl Dispatch<XdgSurface, ()> for ChangingClient {
    fn event(
        state: &mut Self,
        xdg_surface: &XdgSurface,
        event: xdg_surface::Event,
        (): &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg_surface.ack_configure(serial);
            if !state.mapped {
                state.mapped = true;
                state.commit_next(qh);
            }
        }
    }
}

impl Dispatch<WlCallback, ()> for ChangingClient {
    fn event(
        state: &mut Self,
        _: &WlCallback,
        event: wl_callback::Event,
        (): &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if matches!(event, wl_callback::Event::Done { .. }) {
            if let Some(ready) = state.ready.take() {
                let _ = ready.send(());
            }
            state.commit_next(qh);
        }
    }
}

fn create_changing_buffers(shm: &WlShm, qh: &QueueHandle<ChangingClient>) -> [WlBuffer; 2] {
    let stride = CHANGE_SIDE * 4;
    let frame_bytes_i32 = stride * CHANGE_SIDE;
    let frame_bytes = usize::try_from(frame_bytes_i32).expect("positive frame bytes");
    let fd = memfd_create("meridian-recorder-changing", MemfdFlags::CLOEXEC).expect("memfd");
    let mut file = fs::File::from(fd);
    let mut pixels = Vec::with_capacity(frame_bytes * 2);
    for color in [0xFF20_2020u32, 0xFFD0_D0D0u32] {
        for _ in 0..(CHANGE_SIDE * CHANGE_SIDE) {
            pixels.extend_from_slice(&color.to_le_bytes());
        }
    }
    file.write_all(&pixels).expect("write changing buffers");
    let pool = shm.create_pool(file.as_fd(), frame_bytes_i32 * 2, qh, ());
    let buffers = [
        pool.create_buffer(
            0,
            CHANGE_SIDE,
            CHANGE_SIDE,
            stride,
            wl_shm::Format::Xrgb8888,
            qh,
            (),
        ),
        pool.create_buffer(
            frame_bytes_i32,
            CHANGE_SIDE,
            CHANGE_SIDE,
            stride,
            wl_shm::Format::Xrgb8888,
            qh,
            (),
        ),
    ];
    pool.destroy();
    buffers
}

fn poll_changing_client(
    queue: &mut wayland_client::EventQueue<ChangingClient>,
    client: &mut ChangingClient,
    stop_rx: &UnixStream,
) {
    loop {
        if queue.flush().is_err() {
            break;
        }
        let Some(guard) = queue.prepare_read() else {
            if queue.dispatch_pending(client).is_err() {
                break;
            }
            continue;
        };
        let (wayland_ready, stopped) = {
            let wayland_fd = guard.connection_fd();
            let mut fds = [
                PollFd::new(&wayland_fd, PollFlags::IN),
                PollFd::new(stop_rx, PollFlags::IN),
            ];
            match poll(&mut fds, None) {
                Ok(_) | Err(rustix::io::Errno::INTR) => {}
                Err(_) => break,
            }
            (!fds[0].revents().is_empty(), !fds[1].revents().is_empty())
        };
        if stopped {
            drop(guard);
            break;
        }
        if wayland_ready {
            match guard.read() {
                Ok(_) => {}
                Err(WaylandError::Io(err)) if err.kind() == io::ErrorKind::WouldBlock => {}
                Err(_) => break,
            }
            if queue.dispatch_pending(client).is_err() {
                break;
            }
        } else {
            drop(guard);
        }
    }
}

fn run_changing_client(stream: UnixStream, stop_rx: &UnixStream, ready: mpsc::Sender<()>) {
    let connection = Connection::from_socket(stream).expect("wayland connection");
    let (globals, mut queue) = registry_queue_init::<ChangingClient>(&connection).expect("globals");
    let qh = queue.handle();
    let compositor: WlCompositor = globals.bind(&qh, 1..=6, ()).expect("wl_compositor");
    let shm: WlShm = globals.bind(&qh, 1..=1, ()).expect("wl_shm");
    let wm_base: XdgWmBase = globals.bind(&qh, 1..=6, ()).expect("xdg_wm_base");
    let buffers = create_changing_buffers(&shm, &qh);

    let surface = compositor.create_surface(&qh, ());
    let xdg_surface = wm_base.get_xdg_surface(&surface, &qh, ());
    let toplevel = xdg_surface.get_toplevel(&qh, ());
    toplevel.set_title("changing".to_owned());
    surface.commit();

    let mut client = ChangingClient {
        surface,
        buffers,
        next: 0,
        mapped: false,
        ready: Some(ready),
    };
    poll_changing_client(&mut queue, &mut client, stop_rx);
    toplevel.destroy();
    xdg_surface.destroy();
    for buffer in client.buffers {
        buffer.destroy();
    }
    client.surface.destroy();
}

struct Changing {
    session: Session,
    stop: Option<UnixStream>,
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
        let stream = session.compositor().connect();
        let (stop_rx, stop_tx) = UnixStream::pair().expect("stop socket pair");
        let (ready_tx, ready_rx) = mpsc::channel();
        let painter = thread::spawn(move || run_changing_client(stream, &stop_rx, ready_tx));
        session.compositor().wait_window("changing");
        ready_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("changing surface started frame-paced refreshes");
        Self {
            session,
            stop: Some(stop_tx),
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
        drop(self.stop.take());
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
