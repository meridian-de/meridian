//! The daemon's sound, against PipeWire and WirePlumber of the test's own,
//! with null sinks standing in for speakers.

#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

use std::{
    fs,
    io::{BufRead, BufReader},
    path::PathBuf,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use gio::{DBusCallFlags, DBusConnection, DBusConnectionFlags, prelude::*};
use glib::Variant;
use tempfile::TempDir;

const NAME: &str = "org.meridian.Daemon";
const PATH: &str = "/org/meridian/Audio";
const INTERFACE: &str = "org.meridian.Audio";
const PRIVACY_PATH: &str = "/org/meridian/Privacy";
const PRIVACY: &str = "org.meridian.Privacy";
const BOXED_APP: &str = "org.example.Boxed";

struct Killed(Child);

impl Drop for Killed {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(50));
    }
}

struct Session {
    processes: Vec<Killed>,
    bus: DBusConnection,
    address: String,
    directory: TempDir,
}

fn bus(directory: &std::path::Path, name: &str) -> (Killed, String) {
    let config = directory.join(format!("{name}.conf"));
    fs::write(
        &config,
        format!(
            "<busconfig>\n<type>session</type>\n<listen>unix:dir={}</listen>\n\
             <auth>EXTERNAL</auth>\n<policy context=\"default\">\
             <allow send_destination=\"*\" eavesdrop=\"true\"/>\
             <allow eavesdrop=\"true\"/><allow own=\"*\"/></policy>\n</busconfig>\n",
            directory.display()
        ),
    )
    .unwrap();
    let mut bus = Command::new("dbus-daemon")
        .arg(format!("--config-file={}", config.display()))
        .args(["--nofork", "--print-address"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("dbus-daemon runs");
    let mut address = String::new();
    BufReader::new(bus.stdout.take().unwrap())
        .read_line(&mut address)
        .unwrap();
    (Killed(bus), address.trim().to_owned())
}

impl Session {
    fn start() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        for name in ["runtime", "config", "state", "data"] {
            fs::create_dir_all(root.join(name)).unwrap();
        }
        let (bus, address) = bus(root, "bus");
        let connection = DBusConnection::for_address_sync(
            &address,
            DBusConnectionFlags::AUTHENTICATION_CLIENT
                | DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
            None,
            gio::Cancellable::NONE,
        )
        .unwrap();
        Self {
            processes: vec![bus],
            bus: connection,
            address,
            directory,
        }
    }

    fn runtime(&self) -> PathBuf {
        self.directory.path().join("runtime")
    }

    fn command(&self, program: impl AsRef<std::ffi::OsStr>) -> Command {
        let root = self.directory.path();
        let mut command = Command::new(program);
        command
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", root)
            .env("XDG_RUNTIME_DIR", self.runtime())
            .env("XDG_CONFIG_HOME", root.join("config"))
            .env("XDG_STATE_HOME", root.join("state"))
            .env("XDG_DATA_HOME", root.join("data"))
            .env("DBUS_SESSION_BUS_ADDRESS", &self.address)
            .env("DBUS_SYSTEM_BUS_ADDRESS", "disabled:")
            // No displays, so none of the machine's is touched.
            .env("MERIDIAN_SYSFS", root.join("sys"))
            .env("MERIDIAN_DEV", root.join("dev"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command
    }

    fn spawn(&mut self, program: impl AsRef<std::ffi::OsStr>) {
        let child = self.command(program).spawn().expect("the program runs");
        self.processes.push(Killed(child));
    }

    fn run(&self, program: &str, arguments: &[&str]) -> String {
        let output = self
            .command(program)
            .args(arguments)
            .stdout(Stdio::piped())
            .output()
            .unwrap_or_else(|error| panic!("{program} does not run: {error}"));
        assert!(output.status.success(), "{program} {arguments:?} failed");
        String::from_utf8(output.stdout).unwrap()
    }

    fn start_sound(&mut self) {
        self.spawn("pipewire");
        let socket = self.runtime().join("pipewire-0");
        wait_until("PipeWire's socket", || socket.exists());
        self.spawn("wireplumber");
        wait_until("WirePlumber", || {
            self.run("pw-dump", &[]).contains("\"sm-settings\"")
        });
        for name in ["one", "two"] {
            self.run(
                "pw-cli",
                &[
                    "create-node",
                    "adapter",
                    &format!(
                        "{{ factory.name=support.null-audio-sink node.name={name} \
                         node.description=Speakers-{name} media.class=Audio/Sink \
                         object.linger=true audio.position=[FL FR] }}"
                    ),
                ],
            );
        }
        self.run(
            "pw-cli",
            &[
                "create-node",
                "adapter",
                "{ factory.name=support.null-audio-sink node.name=microphone \
                 node.description=Microphone media.class=Audio/Source/Virtual \
                 object.linger=true audio.position=[MONO] }",
            ],
        );
    }

    fn start_daemon(&mut self) {
        self.start_daemon_with(&[]);
    }

    fn start_daemon_with(&mut self, environment: &[(&str, &std::ffi::OsStr)]) {
        let child = self
            .command(env!("CARGO_BIN_EXE_meridian-daemon"))
            .envs(environment.iter().copied())
            .spawn()
            .expect("the daemon runs");
        self.processes.push(Killed(child));
        wait_until("the daemon's name", || {
            self.bus
                .call_sync(
                    Some("org.freedesktop.DBus"),
                    "/org/freedesktop/DBus",
                    "org.freedesktop.DBus",
                    "NameHasOwner",
                    Some(&(NAME,).to_variant()),
                    None,
                    DBusCallFlags::NONE,
                    -1,
                    gio::Cancellable::NONE,
                )
                .is_ok_and(|reply| reply.get() == Some((true,)))
        });
    }

    fn with_sound() -> Self {
        let mut session = Self::start();
        session.start_sound();
        session.start_daemon();
        wait_until("an output", || {
            session.get("Available") == true.to_variant()
        });
        session
    }

    fn get(&self, property: &str) -> Variant {
        self.get_of(PATH, INTERFACE, property)
    }

    fn privacy(&self, property: &str) -> Variant {
        self.get_of(PRIVACY_PATH, PRIVACY, property)
    }

    fn get_of(&self, path: &str, interface: &str, property: &str) -> Variant {
        let reply = self
            .bus
            .call_sync(
                Some(NAME),
                path,
                "org.freedesktop.DBus.Properties",
                "Get",
                Some(&(interface, property).to_variant()),
                None,
                DBusCallFlags::NONE,
                -1,
                gio::Cancellable::NONE,
            )
            .unwrap();
        reply.child_value(0).as_variant().unwrap()
    }

    fn volume(&self) -> f64 {
        self.get("Volume").get().unwrap()
    }

    fn try_call(&self, method: &str, arguments: &Variant) -> Result<Variant, glib::Error> {
        self.bus.call_sync(
            Some(NAME),
            PATH,
            INTERFACE,
            method,
            Some(arguments),
            None,
            DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
        )
    }

    fn call(&self, method: &str, arguments: &Variant) {
        self.try_call(method, arguments).unwrap();
    }

    fn play(&mut self, app: &str) {
        let file = self.directory.path().join("silence.wav");
        fs::write(&file, silence(60)).unwrap();
        let mut command = self.command("pw-play");
        command
            .arg("-P")
            .arg(format!("{{ application.name={app} }}"))
            .arg(file);
        let child = command.spawn().expect("pw-play runs");
        self.processes.push(Killed(child));
    }

    fn add_video_source(&self, name: &str, properties: &str) {
        self.run(
            "pw-cli",
            &[
                "create-node",
                "adapter",
                &format!(
                    "{{ factory.name=support.null-audio-sink node.name={name} \
                     media.class=Video/Source object.linger=true audio.position=[MONO] \
                     adapter.auto-port-config={{ mode=dsp monitor=true }} {properties} }}"
                ),
            ],
        );
    }

    fn record(&mut self, app: &str, target: &str) {
        self.record_with(app, target, "");
    }

    fn record_with(&mut self, app: &str, target: &str, properties: &str) {
        let file = self.directory.path().join(format!("{app}.wav"));
        let mut command = self.command("pw-record");
        command
            .args(["--target", target, "-P"])
            .arg(format!(
                "{{ application.name={app} node.name={app} {properties} }}"
            ))
            .arg(file);
        let child = command.spawn().expect("pw-record runs");
        self.processes.push(Killed(child));
    }

    fn record_sandboxed(&mut self, app: &str, target: &str) {
        let info = self.directory.path().join("flatpak-info");
        fs::write(&info, format!("[Application]\nname={BOXED_APP}\n")).unwrap();
        let runtime = self.runtime();
        let mut command = self.command("bwrap");
        command
            .args(["--ro-bind", "/usr", "/usr"])
            .args(["--symlink", "usr/lib64", "/lib64"])
            .args(["--symlink", "usr/lib", "/lib"])
            .args(["--symlink", "usr/bin", "/bin"])
            .args(["--proc", "/proc", "--dev", "/dev"])
            .arg("--bind")
            .args([&runtime, &runtime])
            .arg("--ro-bind")
            .arg(&info)
            .arg("/.flatpak-info")
            .args(["pw-record", "--target", target, "-P"])
            .arg(format!(
                "{{ application.name={app} node.name={app} \
                 pipewire.access.portal.app_id=org.example.Other }}"
            ))
            .arg(runtime.join(format!("{app}.wav")));
        let child = command.spawn().expect("bwrap runs");
        self.processes.push(Killed(child));
    }

    fn filter(&mut self, name: &str, target: &str, source: Option<&str>) {
        let mut command = self.command("pw-loopback");
        command
            .args(["--capture-props"])
            .arg(format!("node.name={name} target.object={target}"));
        if let Some(source) = source {
            command
                .arg("--playback-props")
                .arg(format!("node.name={source} media.class=Audio/Source"));
        }
        let child = command.spawn().expect("pw-loopback runs");
        self.processes.push(Killed(child));
    }

    fn running(&self, name: &str) -> bool {
        self.command("pw-cli")
            .args(["info", name])
            .stdout(Stdio::piped())
            .output()
            .is_ok_and(|output| String::from_utf8_lossy(&output.stdout).contains("\"running\""))
    }

    fn port(&self, flag: &str, node: &str) -> Option<String> {
        let output = self
            .command("pw-link")
            .arg(flag)
            .stdout(Stdio::piped())
            .output()
            .ok()?;
        let prefix = format!("{node}:");
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .find(|line| line.starts_with(&prefix))
            .map(str::to_owned)
    }

    fn link(&self, from: &str, to: &str) -> bool {
        let Some(output) = self.port("-o", from) else {
            return false;
        };
        let Some(input) = self.port("-i", to) else {
            return false;
        };
        self.command("pw-link")
            .args([&output, &input])
            .status()
            .is_ok_and(|status| status.success())
    }

    fn watch(&mut self, app: &str, source: &str) {
        self.record(app, source);
        wait_until("the app linked", || {
            self.command("pw-link")
                .args([
                    format!("{source}:monitor_MONO"),
                    format!("{app}:input_MONO"),
                ])
                .status()
                .is_ok_and(|status| status.success())
        });
    }

    fn wpctl_volume(&self) -> (f64, bool) {
        let told = self.run("wpctl", &["get-volume", "@DEFAULT_AUDIO_SINK@"]);
        let volume = told
            .split_whitespace()
            .nth(1)
            .and_then(|volume| volume.parse().ok())
            .unwrap_or_else(|| panic!("wpctl said {told:?}"));
        (volume, told.contains("[MUTED]"))
    }
}

fn silence(seconds: u32) -> Vec<u8> {
    const RATE: u32 = 8000;
    let length = RATE * 2 * seconds;
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + length).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&RATE.to_le_bytes());
    wav.extend_from_slice(&(RATE * 2).to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&length.to_le_bytes());
    wav.resize(wav.len() + length as usize, 0);
    wav
}

impl Session {
    fn add_sound(&self, name: &str, seconds: u32) {
        let folder = self.directory.path().join("data/sounds/freedesktop/stereo");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join(format!("{name}.wav")), silence(seconds)).unwrap();
    }

    fn nodes(&self) -> Vec<(String, serde_json::Value)> {
        let dump: Vec<serde_json::Value> = serde_json::from_str(&self.run("pw-dump", &[])).unwrap();
        dump.into_iter()
            .filter(|object| object["type"] == "PipeWire:Interface:Node")
            .map(|object| {
                let info = &object["info"];
                (
                    info["state"].as_str().unwrap_or_default().to_owned(),
                    info["props"].clone(),
                )
            })
            .collect()
    }

    fn add_tone(&self, name: &str, seconds: u32) {
        let folder = self.directory.path().join("data/sounds/freedesktop/stereo");
        fs::create_dir_all(&folder).unwrap();
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 48000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer =
            hound::WavWriter::create(folder.join(format!("{name}.wav")), spec).unwrap();
        for at in 0..48000 * seconds {
            writer
                .write_sample(if at / 48 % 2 == 0 { 16384_i16 } else { -16384 })
                .unwrap();
        }
        writer.finalize().unwrap();
    }

    fn record_output(&mut self, output: &str, file: &std::path::Path) -> u32 {
        let child = self
            .command("pw-record")
            .args(["--target", output, "-P", "{ stream.capture.sink=true }"])
            .arg(file)
            .spawn()
            .expect("pw-record runs");
        let pid = child.id();
        self.processes.push(Killed(child));
        pid
    }

    fn sound_ids(&self) -> Vec<u64> {
        let dump: Vec<serde_json::Value> = serde_json::from_str(&self.run("pw-dump", &[])).unwrap();
        dump.into_iter()
            .filter(|object| {
                object["type"] == "PipeWire:Interface:Node"
                    && object["info"]["props"]["node.name"] == "meridian-sound"
            })
            .filter_map(|object| object["id"].as_u64())
            .collect()
    }

    fn sounds_playing(&self) -> Vec<String> {
        self.nodes()
            .into_iter()
            .filter(|(_, props)| props["node.name"] == "meridian-sound")
            .map(|(_, props)| props["media.role"].as_str().unwrap_or_default().to_owned())
            .collect()
    }

    fn linked(&self, id: u32) -> Vec<String> {
        let dump: Vec<serde_json::Value> = serde_json::from_str(&self.run("pw-dump", &[])).unwrap();
        let mut names: Vec<String> = dump
            .iter()
            .filter(|object| {
                object["type"] == "PipeWire:Interface:Link"
                    && object["info"]["output-node-id"] == id
            })
            .filter_map(|link| {
                let to = &link["info"]["input-node-id"];
                dump.iter().find(|object| object["id"] == *to)?["info"]["props"]["node.name"]
                    .as_str()
                    .map(str::to_owned)
            })
            .collect();
        names.sort();
        names.dedup();
        names
    }

    fn channel_volumes(&self, name: &str) -> Vec<f64> {
        let dump: Vec<serde_json::Value> = serde_json::from_str(&self.run("pw-dump", &[])).unwrap();
        let node = dump
            .iter()
            .find(|object| object["info"]["props"]["node.name"] == name)
            .unwrap_or_else(|| panic!("no node {name}"));
        node["info"]["params"]["Props"][0]["channelVolumes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|volume| volume.as_f64().unwrap())
            .collect()
    }

    fn meters(&self) -> usize {
        self.nodes()
            .iter()
            .filter(|(_, props)| props["node.name"] == "meridian-level")
            .count()
    }

    fn app_running(&self, app: &str) -> bool {
        self.nodes()
            .iter()
            .any(|(state, props)| state == "running" && props["application.name"] == app)
    }
}

type Streams = Vec<(u32, String, String, String, f64, bool, String)>;

fn loudest_recorded(pid: u32, file: &std::path::Path) -> Vec<f32> {
    let stopped = Command::new("kill")
        .args(["-INT", &pid.to_string()])
        .status()
        .unwrap();
    assert!(stopped.success());
    wait_until("the recording kept", || {
        hound::WavReader::open(file).is_ok_and(|reader| reader.duration() > 0)
    });
    let mut reader = hound::WavReader::open(file).unwrap();
    let spec = reader.spec();
    let samples: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => reader
            .samples::<f32>()
            .map(|sample| sample.unwrap_or_default().abs())
            .collect(),
        hound::SampleFormat::Int => {
            let full = (1_i64 << (spec.bits_per_sample - 1)) as f32;
            reader
                .samples::<i32>()
                .map(|sample| sample.unwrap_or_default().unsigned_abs() as f32 / full)
                .collect()
        }
    };
    let mut loudest = vec![0.0_f32; usize::from(spec.channels)];
    for frame in samples.chunks_exact(loudest.len()) {
        for (channel, sample) in loudest.iter_mut().zip(frame) {
            *channel = channel.max(*sample);
        }
    }
    loudest
}

fn streams(session: &Session) -> Streams {
    session.get("Streams").get().unwrap()
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 0.02
}

#[test]
fn the_outputs_are_listed_by_description_with_the_default_first_chosen() {
    let session = Session::with_sound();
    assert_eq!(
        session.get("Outputs"),
        vec![("one", "Speakers-one"), ("two", "Speakers-two")].to_variant()
    );
    assert_eq!(session.get("DefaultOutput"), "one".to_variant());
}

#[test]
fn a_volume_set_is_the_default_outputs() {
    let session = Session::with_sound();
    session.call("SetVolume", &(0.25,).to_variant());
    wait_until("the volume set", || close(session.volume(), 0.25));
    let (volume, muted) = session.wpctl_volume();
    assert!(close(volume, 0.25), "wpctl tells {volume}");
    assert!(!muted);
}

#[test]
fn the_volume_follows_what_others_set() {
    let session = Session::with_sound();
    session.run("wpctl", &["set-volume", "@DEFAULT_AUDIO_SINK@", "0.5"]);
    wait_until("the volume wpctl set", || close(session.volume(), 0.5));
}

#[test]
fn muting_keeps_the_volume_and_turning_it_up_unmutes() {
    let session = Session::with_sound();
    session.call("SetVolume", &(0.4,).to_variant());
    wait_until("the volume set", || close(session.volume(), 0.4));
    session.call("SetMuted", &(true,).to_variant());
    wait_until("muted", || session.get("Muted") == true.to_variant());
    assert!(close(session.volume(), 0.4));
    session.call("SetVolume", &(0.6,).to_variant());
    wait_until("unmuted", || session.get("Muted") == false.to_variant());
    assert!(close(session.volume(), 0.6));
}

#[test]
fn the_balance_leans_to_one_side_and_holds_as_the_volume_changes() {
    let session = Session::with_sound();
    assert_eq!(session.get("Channels"), vec!["FL", "FR"].to_variant());
    session.call("SetBalance", &(-0.5,).to_variant());
    let balance = || session.get("Balance").get::<f64>().unwrap();
    wait_until("the balance set", || close(balance(), -0.5));
    let channels = session.channel_volumes("one");
    assert!(
        close(channels[0], 1.0) && close(channels[1], 0.5_f64.powi(3)),
        "{channels:?}"
    );
    session.call("SetVolume", &(0.4,).to_variant());
    wait_until("the volume set", || close(session.volume(), 0.4));
    assert!(close(balance(), -0.5), "{}", balance());
}

#[test]
fn the_default_output_is_chosen() {
    let session = Session::with_sound();
    session.call("SetDefaultOutput", &("two",).to_variant());
    wait_until("the second output", || {
        session.get("DefaultOutput") == "two".to_variant()
    });
}

#[test]
fn the_default_input_is_muted() {
    let session = Session::with_sound();
    wait_until("an input", || session.get("HasInput") == true.to_variant());
    assert_eq!(session.get("InputMuted"), false.to_variant());
    session.call("SetInputMuted", &(true,).to_variant());
    wait_until("the input muted", || {
        session.get("InputMuted") == true.to_variant()
    });
}

#[test]
fn the_inputs_are_listed_and_the_default_one_chosen() {
    let session = Session::with_sound();
    session.run(
        "pw-cli",
        &[
            "create-node",
            "adapter",
            "{ factory.name=support.null-audio-sink node.name=headset \
             node.description=Headset media.class=Audio/Source/Virtual \
             object.linger=true audio.position=[MONO] }",
        ],
    );
    wait_until("both inputs", || {
        session.get("Inputs")
            == vec![("headset", "Headset"), ("microphone", "Microphone")].to_variant()
    });
    session.call("SetDefaultInput", &("headset",).to_variant());
    wait_until("the headset chosen", || {
        session.get("DefaultInput") == "headset".to_variant()
    });
}

#[test]
fn the_default_inputs_volume_is_set() {
    let session = Session::with_sound();
    wait_until("an input", || session.get("HasInput") == true.to_variant());
    session.call("SetInputVolume", &(0.3,).to_variant());
    wait_until("the input's volume set", || {
        session
            .get("InputVolume")
            .get::<f64>()
            .is_some_and(|volume| close(volume, 0.3))
    });
    let told = session.run("wpctl", &["get-volume", "@DEFAULT_AUDIO_SOURCE@"]);
    assert!(told.contains("0.30"), "wpctl said {told:?}");
}

#[test]
fn an_app_playing_is_listed_and_its_volume_set() {
    let mut session = Session::with_sound();
    session.play("Player");
    let mut id = 0;
    wait_until("the app playing", || {
        streams(&session)
            .into_iter()
            .find(|stream| stream.1 == "Player")
            .is_some_and(|stream| {
                id = stream.0;
                true
            })
    });
    // Named by its program, which pw-play is a link to, as it gives no id
    // of its own.
    wait_until("the app named", || streams(&session)[0].3 == "pw-cat");
    session.call("SetStreamVolume", &(id, 0.4).to_variant());
    wait_until("the app's volume set", || {
        streams(&session)
            .iter()
            .any(|stream| stream.0 == id && close(stream.4, 0.4))
    });
    session.call("SetStreamMuted", &(id, true).to_variant());
    wait_until("the app muted", || {
        streams(&session)
            .iter()
            .any(|stream| stream.0 == id && stream.5)
    });
    session.processes.pop();
    wait_until("the app gone", || streams(&session).is_empty());
}

#[test]
fn an_app_sent_to_another_output_plays_there_until_sent_back() {
    let mut session = Session::with_sound();
    session.play("Player");
    let mut id = 0;
    wait_until("the app playing", || {
        streams(&session)
            .into_iter()
            .find(|stream| stream.1 == "Player")
            .is_some_and(|stream| {
                id = stream.0;
                true
            })
    });
    let target = |session: &Session| streams(session)[0].6.clone();
    assert_eq!(target(&session), "");
    session.call("SetStreamTarget", &(id, "two").to_variant());
    wait_until("the app sent", || target(&session) == "two");
    wait_until("the app playing there", || session.linked(id) == ["two"]);
    session.processes.pop();
    wait_until("the app gone", || streams(&session).is_empty());
    session.play("Player");
    wait_until("the app back", || {
        streams(&session).first().is_some_and(|stream| {
            id = stream.0;
            true
        })
    });
    wait_until("the app playing there again", || {
        session.linked(id) == ["two"]
    });
    session.call("SetStreamTarget", &(id, "").to_variant());
    wait_until("the app sent back", || target(&session).is_empty());
    wait_until("the app playing on the default", || {
        session.linked(id) == ["one"]
    });
}

#[test]
fn an_app_recording_is_listed_and_its_volume_set() {
    let mut session = Session::with_sound();
    session.record("Recorder", "microphone");
    let recording = || -> Streams { session.get("RecordingStreams").get().unwrap() };
    wait_until("the app recording", || {
        recording().iter().any(|stream| stream.1 == "Recorder")
    });
    let id = recording()[0].0;
    session.call("SetStreamVolume", &(id, 0.4).to_variant());
    wait_until("the app's volume set", || close(recording()[0].4, 0.4));
    assert!(streams(&session).is_empty(), "{:?}", streams(&session));
}

#[test]
fn sound_that_starts_later_is_found() {
    let mut session = Session::start();
    session.start_daemon();
    assert_eq!(session.get("Available"), false.to_variant());
    session.start_sound();
    wait_until("an output", || {
        session.get("Available") == true.to_variant()
    });
}

#[test]
fn sound_that_goes_away_is_announced_gone() {
    let mut session = Session::with_sound();
    // PipeWire, after the bus.
    session.processes.remove(1);
    wait_until("no output", || {
        session.get("Available") == false.to_variant()
    });
    assert_eq!(
        session.get("Outputs"),
        Vec::<(String, String)>::new().to_variant()
    );
}

#[test]
fn apps_recording_sound_are_named_until_they_stop() {
    let mut session = Session::with_sound();
    assert_eq!(
        session.privacy("Recording"),
        Vec::<String>::new().to_variant()
    );
    session.record("Recorder", "microphone");
    wait_until("the app recording", || {
        session.privacy("Recording") == vec!["Recorder"].to_variant()
    });
    session.processes.pop();
    wait_until("no app recording", || {
        session.privacy("Recording") == Vec::<String>::new().to_variant()
    });
}

#[test]
fn a_filter_taking_the_microphone_is_not_an_app_recording() {
    let mut session = Session::with_sound();
    session.filter("filter.capture", "microphone", Some("filter.source"));
    session.record("Recorder", "filter.source");
    wait_until("the filter running", || session.running("filter.capture"));
    wait_until("the app recording", || {
        session.privacy("Recording") == vec!["Recorder"].to_variant()
    });
    let streams: Vec<(u32, String, String, String, f64, bool, String)> =
        session.get("RecordingStreams").get().unwrap();
    assert_eq!(
        streams
            .iter()
            .map(|stream| stream.1.as_str())
            .collect::<Vec<_>>(),
        ["Recorder"]
    );
}

#[test]
fn a_filter_taking_the_microphone_for_no_app_is_recording() {
    let mut session = Session::with_sound();
    session.filter("filter.capture", "microphone", None);
    wait_until("the filter recording", || {
        session.privacy("Recording") == vec!["filter.capture"].to_variant()
    });
}

#[test]
fn filters_reading_each_other_are_recording() {
    let mut session = Session::with_sound();
    session.filter("first.capture", "microphone", Some("first.source"));
    session.filter("second.capture", "first.source", Some("second.source"));
    wait_until("the second filter linked back to the first", || {
        session
            .command("pw-link")
            .args(["second.source:capture_FL", "first.capture:input_MONO"])
            .status()
            .is_ok_and(|status| status.success())
    });
    wait_until("the filters recording", || {
        session.privacy("Recording") == vec!["first.capture", "second.capture"].to_variant()
    });
}

#[test]
fn an_app_recording_is_named_whatever_it_says_of_its_stream() {
    let mut session = Session::with_sound();
    session.record_with("Grouped", "microphone", "node.link-group=group");
    session.record_with("Monitoring", "microphone", "stream.monitor=true");
    wait_until("the apps recording", || {
        session.privacy("Recording") == vec!["Grouped", "Monitoring"].to_variant()
    });
}

#[test]
fn a_recording_node_is_reported_regardless_of_its_media_class() {
    let mut session = Session::with_sound();
    let cases = [
        ("InternalSpy", "Stream/Input/Audio/Internal"),
        ("SinkSpy", "Audio/Sink"),
        ("HiddenSpy", "Custom/Hidden"),
    ];
    for (name, class) in cases {
        let file = session.directory.path().join(format!("{name}.wav"));
        let child = session
            .command("pw-record")
            .args(["--channels", "1", "-P"])
            .arg(format!(
                "{{ application.name={name} node.name={name} media.class={class} \
                 node.autoconnect=false adapter.auto-port-config={{ mode=dsp }} }}"
            ))
            .arg(file)
            .spawn()
            .expect("pw-record runs");
        session.processes.push(Killed(child));
        wait_until("the spy linked", || session.link("microphone", name));
        wait_until("the spy running", || session.running(name));
    }
    wait_until("non-standard recording nodes", || {
        session.privacy("Recording") == vec!["HiddenSpy", "InternalSpy", "SinkSpy"].to_variant()
    });
}

#[test]
fn recording_from_an_audio_duplex_node_is_reported_while_playback_is_not() {
    let mut session = Session::with_sound();
    session.run(
        "pw-cli",
        &[
            "create-node",
            "adapter",
            "{ factory.name=support.null-audio-sink node.name=duplex \
             node.description=Duplex media.class=Audio/Duplex object.linger=true \
             audio.position=[MONO] adapter.auto-port-config={ mode=dsp monitor=true } }",
        ],
    );
    let tone = session.directory.path().join("duplex-play.wav");
    fs::write(&tone, silence(30)).unwrap();
    let player = session
        .command("pw-play")
        .args([
            "-P",
            "{ application.name=Player node.name=duplex-player node.autoconnect=false }",
        ])
        .arg(&tone)
        .spawn()
        .expect("pw-play runs");
    session.processes.push(Killed(player));
    wait_until("player linked to duplex", || {
        session.link("duplex-player", "duplex")
    });
    wait_until("player running", || session.running("duplex-player"));
    thread::sleep(Duration::from_millis(200));
    assert_eq!(
        session.privacy("Recording"),
        Vec::<String>::new().to_variant()
    );

    let capture = session.directory.path().join("duplex-rec.wav");
    let recorder = session
        .command("pw-record")
        .args([
            "--channels",
            "1",
            "-P",
            "{ application.name=DuplexRecorder node.name=duplex-rec node.autoconnect=false }",
        ])
        .arg(&capture)
        .spawn()
        .expect("pw-record runs");
    session.processes.push(Killed(recorder));
    wait_until("recorder linked from duplex", || {
        session.link("duplex", "duplex-rec")
    });
    wait_until("recorder running", || session.running("duplex-rec"));
    wait_until("duplex recording reported", || {
        session.privacy("Recording") == vec!["DuplexRecorder"].to_variant()
    });
}

#[test]
fn a_nameless_recording_node_still_reports_recording() {
    let mut session = Session::with_sound();
    let file = session.directory.path().join("nameless.wav");
    let child = session
        .command("pw-record")
        .args([
            "--target",
            "microphone",
            "--channels",
            "1",
            "-P",
            "{ application.name=\"\" node.name=\"\" node.description=\"\" }",
        ])
        .arg(&file)
        .spawn()
        .expect("pw-record runs");
    session.processes.push(Killed(child));
    wait_until("nameless stream running", || {
        session.nodes().iter().any(|(state, props)| {
            state == "running" && props["media.class"] == "Stream/Input/Audio"
        })
    });
    wait_until("non-empty recording label", || {
        let recording: Vec<String> = session.privacy("Recording").get().unwrap();
        recording.len() == 1 && !recording[0].is_empty()
    });
}

#[test]
fn what_is_played_and_the_levels_are_not_recording() {
    let mut session = Session::with_sound();
    session.record_with("Played", "one", "stream.capture.sink=true");
    session.call("WatchLevels", &().to_variant());
    wait_until("the meters and the recording running", || {
        let running = |name: &str| {
            session
                .nodes()
                .iter()
                .filter(|(state, props)| state == "running" && props["node.name"] == name)
                .count()
        };
        running("meridian-level") == 2 && running("Played") == 1
    });
    session.record("Recorder", "microphone");
    wait_until("the app recording", || {
        session.privacy("Recording") == vec!["Recorder"].to_variant()
    });
}

#[test]
fn a_sandboxed_app_recording_is_named_by_its_sandbox() {
    let mut session = Session::with_sound();
    session.record_sandboxed("Other", "microphone");
    wait_until("the app recording", || {
        session.privacy("Recording") == vec![BOXED_APP].to_variant()
    });
    let streams: Streams = session.get("RecordingStreams").get().unwrap();
    assert_eq!(
        streams
            .iter()
            .map(|stream| stream.3.as_str())
            .collect::<Vec<_>>(),
        [BOXED_APP]
    );
}

#[test]
fn a_camera_in_use_is_filming() {
    let mut session = Session::with_sound();
    session.add_video_source("camera", "device.api=v4l2");
    assert_eq!(session.privacy("Filming"), false.to_variant());
    session.watch("Meeting", "camera");
    wait_until("the camera filming", || {
        session.privacy("Filming") == true.to_variant()
    });
    assert_eq!(session.privacy("SharingScreen"), false.to_variant());
}

#[test]
fn the_screen_is_shared_while_the_portals_stream_is_taken() {
    let mut session = Session::with_sound();
    session.add_video_source("meridian-screencast", "");
    session.watch("Meeting", "meridian-screencast");
    wait_until("the screen shared", || {
        session.privacy("SharingScreen") == true.to_variant()
    });
    assert_eq!(session.privacy("Filming"), false.to_variant());
    session.processes.pop();
    wait_until("the screen no longer shared", || {
        session.privacy("SharingScreen") == false.to_variant()
    });
}

#[test]
fn a_sound_of_the_theme_plays_as_a_notification_until_it_ends() {
    let session = Session::with_sound();
    session.add_sound("meridian-test", 1);
    session.call("Play", &("meridian-test",).to_variant());
    wait_until("the sound playing", || !session.sounds_playing().is_empty());
    assert_eq!(session.sounds_playing(), ["Notification"]);
    assert!(streams(&session).is_empty(), "{:?}", streams(&session));
    wait_until("the sound over", || session.sounds_playing().is_empty());
}

#[test]
fn a_sound_the_theme_lacks_plays_nothing() {
    let session = Session::with_sound();
    session.call("Play", &("meridian-nothing-of-the-sort",).to_variant());
    thread::sleep(Duration::from_millis(500));
    assert!(session.sounds_playing().is_empty());
}

#[test]
fn a_sound_name_with_a_path_is_refused() {
    let session = Session::with_sound();
    let outside = session.directory.path().join("outside.wav");
    fs::write(&outside, silence(2)).unwrap();
    let absolute = outside.with_extension("").to_string_lossy().into_owned();
    assert!(
        session
            .try_call("Play", &(absolute.as_str(),).to_variant())
            .is_err()
    );
    assert!(
        session
            .try_call("PlayIfQuiet", &("../outside",).to_variant())
            .is_err()
    );
    assert!(
        session
            .try_call("Play", &("../../outside",).to_variant())
            .is_err()
    );
    thread::sleep(Duration::from_millis(300));
    assert!(session.sounds_playing().is_empty());
}

#[test]
fn concurrent_sounds_are_capped() {
    let session = Session::with_sound();
    session.add_sound("meridian-long", 5);
    for _ in 0..20 {
        session.call("Play", &("meridian-long",).to_variant());
    }
    wait_until("sounds playing", || !session.sound_ids().is_empty());
    thread::sleep(Duration::from_millis(300));
    let active = session.sound_ids().len();
    assert!(
        active > 0 && active <= 8,
        "expected at most 8 concurrent sounds, got {active}"
    );
}

#[test]
fn a_quiet_sound_waits_for_an_app_and_another_sound_but_not_for_itself() {
    let mut session = Session::with_sound();
    session.add_sound("meridian-test", 3);
    session.add_sound("meridian-other", 3);
    session.play("Player");
    wait_until("the app playing", || session.app_running("Player"));
    session.call("PlayIfQuiet", &("meridian-test",).to_variant());
    thread::sleep(Duration::from_millis(500));
    assert!(session.sounds_playing().is_empty());

    session.processes.pop();
    wait_until("the app gone", || !session.app_running("Player"));
    session.call("PlayIfQuiet", &("meridian-test",).to_variant());
    wait_until("the sound playing", || session.sound_ids().len() == 1);
    let first = session.sound_ids()[0];
    // Long before the first would end by itself.
    session.call("PlayIfQuiet", &("meridian-test",).to_variant());
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        let ids = session.sound_ids();
        if ids.len() == 1 && ids[0] != first {
            break;
        }
        assert!(Instant::now() < deadline, "not played over itself: {ids:?}");
        thread::sleep(Duration::from_millis(50));
    }

    session.call("Play", &("meridian-other",).to_variant());
    wait_until("another sound playing", || session.sound_ids().len() == 2);
    session.call("PlayIfQuiet", &("meridian-test",).to_variant());
    thread::sleep(Duration::from_millis(500));
    assert_eq!(session.sound_ids().len(), 2, "played over another sound");
}

#[test]
fn a_quiet_sound_does_not_wait_for_a_filter() {
    let mut session = Session::with_sound();
    session.add_sound("meridian-test", 3);
    session.filter("filter.capture", "microphone", None);
    wait_until("the filter running", || session.running("filter.capture"));
    session.call("PlayIfQuiet", &("meridian-test",).to_variant());
    wait_until("the sound playing", || session.sound_ids().len() == 1);
}

#[test]
fn a_sound_is_heard_as_loud_as_the_alert_volume_says() {
    let mut session = Session::start();
    session.start_sound();
    let root = session.directory.path().to_owned();
    meridian_config::Store::desktop_in(&root.join("config"), &root.join("state"))
        .update::<meridian_config::groups::Sound>(|sound| sound.alert_volume = 0.5)
        .unwrap();
    session.start_daemon();
    wait_until("an output", || {
        session.get("Available") == true.to_variant()
    });
    session.call("SetDefaultOutput", &("one",).to_variant());
    wait_until("the first output", || {
        session.get("DefaultOutput") == "one".to_variant()
    });
    session.add_tone("meridian-tone", 1);
    let recorded = root.join("recorded.wav");
    let recording = session.record_output("one", &recorded);
    wait_until("the recorder", || session.app_running("pw-record"));
    session.call("Play", &("meridian-tone",).to_variant());
    wait_until("the tone playing", || !session.sounds_playing().is_empty());
    wait_until("the tone over", || session.sounds_playing().is_empty());
    let loudest = loudest_recorded(recording, &recorded)
        .into_iter()
        .fold(0.0, f32::max);
    // Half on the cubic scale is an eighth, of a tone at half the loudest.
    assert!((0.05..0.08).contains(&loudest), "loudest {loudest}");
}

#[test]
fn a_speaker_tested_is_heard_from_that_speaker_alone() {
    let mut session = Session::with_sound();
    session.add_tone("audio-channel-front-left", 1);
    let recorded = session.directory.path().join("recorded.wav");
    let recording = session.record_output("one", &recorded);
    wait_until("the recorder", || session.app_running("pw-record"));
    session.call("TestChannel", &("FL",).to_variant());
    wait_until("the tone playing", || !session.sounds_playing().is_empty());
    wait_until("the tone over", || session.sounds_playing().is_empty());
    let loudest = loudest_recorded(recording, &recorded);
    assert!(loudest[0] > 0.4 && loudest[1] < 0.01, "{loudest:?}");
}

#[test]
fn the_levels_are_told_while_watched_without_counting_as_recording() {
    let session = Session::with_sound();
    session.add_tone("meridian-tone", 2);
    let context = glib::MainContext::new();
    let heard = std::rc::Rc::new(std::cell::Cell::new((0.0, 0.0)));
    let told = std::rc::Rc::clone(&heard);
    let _subscription = context
        .with_thread_default(|| {
            session.bus.subscribe_to_signal(
                Some(NAME),
                Some(INTERFACE),
                Some("Levels"),
                Some(PATH),
                None,
                gio::DBusSignalFlags::NONE,
                move |signal| {
                    let (output, input): (f64, f64) = signal.parameters.get().unwrap();
                    let (loudest, _) = told.get();
                    told.set((f64::max(loudest, output), input));
                },
            )
        })
        .unwrap();
    session.call("WatchLevels", &().to_variant());
    wait_until("the meters", || session.meters() == 2);
    session.call("Play", &("meridian-tone",).to_variant());
    wait_until("the tone heard", || {
        while context.iteration(false) {}
        heard.get().0 > 0.7
    });
    assert_eq!(
        session.privacy("Recording"),
        Vec::<String>::new().to_variant()
    );
    assert_eq!(session.get("RecordingStreams"), Streams::new().to_variant());
    session.call("UnwatchLevels", &().to_variant());
    wait_until("the meters gone", || session.meters() == 0);
}

#[test]
fn the_levels_stop_once_whoever_watched_them_goes() {
    let session = Session::with_sound();
    let watcher = DBusConnection::for_address_sync(
        &session.address,
        DBusConnectionFlags::AUTHENTICATION_CLIENT | DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
        None,
        gio::Cancellable::NONE,
    )
    .unwrap();
    watcher
        .call_sync(
            Some(NAME),
            PATH,
            INTERFACE,
            "WatchLevels",
            None,
            None,
            DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
        )
        .unwrap();
    wait_until("the meters", || session.meters() == 2);
    watcher.close_sync(gio::Cancellable::NONE).unwrap();
    wait_until("the meters gone", || session.meters() == 0);
}

#[test]
fn the_input_level_follows_what_the_microphone_hears() {
    let mut session = Session::with_sound();
    session.add_tone("meridian-tone", 5);
    let tone = session
        .directory
        .path()
        .join("data/sounds/freedesktop/stereo/meridian-tone.wav");
    let mut command = session.command("pw-play");
    command
        .args(["-P", "{ node.autoconnect=false node.name=talker }"])
        .arg(&tone);
    session.processes.push(Killed(command.spawn().unwrap()));
    wait_until("talking into the microphone", || {
        session
            .command("pw-link")
            .args(["talker:output_MONO", "microphone:input_MONO"])
            .status()
            .is_ok_and(|status| status.success())
    });
    let context = glib::MainContext::new();
    let heard = std::rc::Rc::new(std::cell::Cell::new(0.0));
    let told = std::rc::Rc::clone(&heard);
    let _subscription = context
        .with_thread_default(|| {
            session.bus.subscribe_to_signal(
                Some(NAME),
                Some(INTERFACE),
                Some("Levels"),
                Some(PATH),
                None,
                gio::DBusSignalFlags::NONE,
                move |signal| {
                    let (_, input): (f64, f64) = signal.parameters.get().unwrap();
                    told.set(f64::max(told.get(), input));
                },
            )
        })
        .unwrap();
    session.call("WatchLevels", &().to_variant());
    wait_until("the microphone heard", || {
        while context.iteration(false) {}
        heard.get() > 0.7
    });
}

fn assert_invalid_args(session: &Session, method: &str, args: &Variant) {
    let Err(error) = session.try_call(method, args) else {
        panic!("{method}({args}) must fail with InvalidArgs");
    };
    assert!(
        error.message().contains("InvalidArgs"),
        "{method}({args}) error: {error}"
    );
}

#[test]
fn non_finite_audio_values_are_rejected_without_changing_state() {
    let mut session = Session::with_sound();
    wait_until("an input", || session.get("HasInput") == true.to_variant());
    session.play("FiniteCheck");
    let mut id = 0;
    wait_until("the stream playing", || {
        streams(&session)
            .into_iter()
            .find(|stream| stream.1 == "FiniteCheck")
            .is_some_and(|stream| {
                id = stream.0;
                true
            })
    });
    session.call("SetVolume", &(0.6_f64,).to_variant());
    session.call("SetMuted", &(true,).to_variant());
    session.call("SetBalance", &(0.25_f64,).to_variant());
    session.call("SetInputVolume", &(0.7_f64,).to_variant());
    session.call("SetStreamVolume", &(id, 0.5_f64).to_variant());
    let state_intact = || {
        close(session.volume(), 0.6)
            && session.get("Muted") == true.to_variant()
            && session
                .get("Balance")
                .get::<f64>()
                .is_some_and(|balance| close(balance, 0.25))
            && session
                .get("InputVolume")
                .get::<f64>()
                .is_some_and(|volume| close(volume, 0.7))
            && streams(&session)
                .iter()
                .any(|stream| stream.0 == id && close(stream.4, 0.5))
    };
    wait_until("initial state applied", state_intact);

    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        for method in ["SetVolume", "SetBalance", "SetInputVolume"] {
            assert_invalid_args(&session, method, &(bad,).to_variant());
        }
        assert_invalid_args(&session, "SetStreamVolume", &(id, bad).to_variant());
    }

    assert!(state_intact());
}
