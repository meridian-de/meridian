use std::{
    collections::HashMap,
    fs,
    io::{BufRead, BufReader},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
};

use meridian_desktop::{
    DesktopEntry, Target,
    launch::{Error, Launch, Launched, launch, launch_action},
};
use rustix::event::{PollFd, PollFlags, poll};
use zbus::zvariant::OwnedValue;

const RECORD: &str = "#!/bin/sh\n\
    out=\"$(dirname \"$0\")/out-$$\"\n\
    printf '%s\\n' \"$*\" \"$PWD\" \"$XDG_ACTIVATION_TOKEN $DESKTOP_STARTUP_ID $EXTRA\" \
    \"$(cut -d' ' -f5 /proc/$$/stat)\" > \"$out.part\"\n\
    mv \"$out.part\" \"$out\"\n";

struct Apps {
    root: tempfile::TempDir,
}

impl Apps {
    fn new() -> Self {
        let root = tempfile::tempdir().expect("a folder for the apps");
        let record = root.path().join("record");
        fs::write(&record, RECORD).expect("the recording program written");
        fs::set_permissions(&record, fs::Permissions::from_mode(0o755))
            .expect("the recording program made runnable");
        fs::create_dir(root.path().join("work")).expect("a working folder");
        Self { root }
    }

    fn entry(&self, id: &str, text: &str) -> DesktopEntry {
        let path = self.root.path().join(id);
        let text = text
            .replace("RECORD", &self.root.path().join("record").to_string_lossy())
            .replace("WORK", &self.root.path().join("work").to_string_lossy());
        fs::write(
            &path,
            format!("[Desktop Entry]\nType=Application\nName={id}\n{text}"),
        )
        .expect("the entry written");
        DesktopEntry::load(id.to_owned(), &path).expect("the entry read")
    }

    fn recorded(&self, launched: &Launched) -> Vec<String> {
        let pidfd = launched.pidfd.as_ref().expect("a pidfd for the process");
        let mut fds = [PollFd::new(pidfd, PollFlags::IN)];
        let ready = poll(
            &mut fds,
            Some(&rustix::time::Timespec {
                tv_sec: 10,
                tv_nsec: 0,
            }),
        )
        .expect("the pidfd polled");
        assert_eq!(ready, 1, "the process ended");
        fs::read_to_string(self.root.path().join(format!("out-{}", launched.pid)))
            .expect("the process recorded what it was given")
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }
}

#[test]
fn an_entry_runs_on_its_files_with_the_token_in_its_own_group() {
    let apps = Apps::new();
    let viewer = apps.entry("viewer.desktop", "Exec=RECORD --view %F\nPath=WORK\n");
    let files = [
        Target::Path(apps.path("a b.txt")),
        Target::Path(apps.path("c.txt")),
    ];
    let started = zbus::block_on(launch(
        &viewer,
        &files,
        &Launch {
            token: Some("token-1".to_owned()),
            environment: vec![("EXTRA".to_owned(), Some("extra".to_owned()))],
            ..Launch::default()
        },
    ))
    .unwrap();
    assert_eq!(started.len(), 1);
    let recorded = apps.recorded(&started[0]);
    assert_eq!(
        recorded,
        [
            format!(
                "--view {} {}",
                apps.path("a b.txt").display(),
                apps.path("c.txt").display()
            ),
            apps.path("work").display().to_string(),
            "token-1 token-1 extra".to_owned(),
            started[0].pid.to_string(),
        ]
    );

    // A line taking one file runs once a file.
    let editor = apps.entry("editor.desktop", "Exec=RECORD %f\n");
    let started = zbus::block_on(launch(&editor, &files, &Launch::default())).unwrap();
    let first: Vec<String> = started
        .iter()
        .map(|launched| apps.recorded(launched)[0].clone())
        .collect();
    assert_eq!(
        first,
        [
            apps.path("a b.txt").display().to_string(),
            apps.path("c.txt").display().to_string()
        ]
    );
}

#[test]
fn an_app_asking_for_a_terminal_runs_in_one() {
    let apps = Apps::new();
    let top = apps.entry("top.desktop", "Exec=top -d 1\nTerminal=true\n");
    assert!(matches!(
        zbus::block_on(launch(&top, &[], &Launch::default())),
        Err(Error::NoTerminal(_))
    ));
    let terminal = apps.entry(
        "terminal.desktop",
        "Exec=RECORD --window\nCategories=TerminalEmulator;\nX-TerminalArgExec=--\n",
    );
    let started = zbus::block_on(launch(
        &top,
        &[],
        &Launch {
            terminal: Some(&terminal),
            ..Launch::default()
        },
    ))
    .unwrap();
    assert_eq!(apps.recorded(&started[0])[0], "--window -- top -d 1");

    let actions = apps.entry(
        "actions.desktop",
        "Exec=RECORD\nActions=private;\n[Desktop Action private]\nName=P\nExec=RECORD --private\n",
    );
    let action = &actions.actions()[0];
    let started = zbus::block_on(launch_action(&actions, action, &Launch::default())).unwrap();
    assert_eq!(apps.recorded(&started[0])[0], "--private");
}

struct Bus(Child);

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn private_bus() -> (Bus, String) {
    let mut daemon = Command::new("dbus-daemon")
        .args(["--session", "--nofork", "--nopidfile", "--print-address"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("dbus-daemon runs");
    let mut address = String::new();
    BufReader::new(daemon.stdout.take().expect("asked for its output"))
        .read_line(&mut address)
        .expect("dbus-daemon tells its address");
    (Bus(daemon), address.trim().to_owned())
}

#[derive(Debug, PartialEq)]
enum Call {
    Activate([String; 2]),
    Open(Vec<String>, [String; 2]),
    ActivateAction(String, Vec<OwnedValue>, [String; 2]),
}

type Calls = Arc<Mutex<Vec<Call>>>;

struct Activated(Calls);

fn tokens(mut data: HashMap<String, OwnedValue>) -> [String; 2] {
    ["activation-token", "desktop-startup-id"].map(|key| {
        data.remove(key)
            .and_then(|value| String::try_from(value).ok())
            .unwrap_or_default()
    })
}

#[zbus::interface(name = "org.freedesktop.Application")]
impl Activated {
    fn activate(&self, platform_data: HashMap<String, OwnedValue>) {
        self.0
            .lock()
            .expect("the calls")
            .push(Call::Activate(tokens(platform_data)));
    }

    fn open(&self, uris: Vec<String>, platform_data: HashMap<String, OwnedValue>) {
        self.0
            .lock()
            .expect("the calls")
            .push(Call::Open(uris, tokens(platform_data)));
    }

    fn activate_action(
        &self,
        name: String,
        parameter: Vec<OwnedValue>,
        platform_data: HashMap<String, OwnedValue>,
    ) {
        self.0.lock().expect("the calls").push(Call::ActivateAction(
            name,
            parameter,
            tokens(platform_data),
        ));
    }
}

#[test]
fn an_activatable_app_is_asked_over_the_bus() {
    let (_bus, address) = private_bus();
    let calls = Calls::default();
    let app_side = zbus::block_on(
        zbus::connection::Builder::address(address.as_str())
            .unwrap()
            .name("org.example.Bus-App")
            .unwrap()
            .serve_at("/org/example/Bus_App", Activated(calls.clone()))
            .unwrap()
            .build(),
    )
    .unwrap();
    let launcher = zbus::block_on(
        zbus::connection::Builder::address(address.as_str())
            .unwrap()
            .build(),
    )
    .unwrap();

    let apps = Apps::new();
    let app = apps.entry(
        "org.example.Bus-App.desktop",
        "Exec=RECORD\nDBusActivatable=true\nActions=new;\n[Desktop Action new]\nName=N\n",
    );
    let with_bus = |token: Option<&str>| Launch {
        token: token.map(str::to_owned),
        bus: Some(&launcher),
        ..Launch::default()
    };
    let started = zbus::block_on(launch(&app, &[], &with_bus(Some("t")))).unwrap();
    assert!(started.is_empty());
    let file = Target::Path(Path::new("/tmp/a b").to_owned());
    zbus::block_on(launch(&app, &[file], &with_bus(None))).unwrap();
    zbus::block_on(launch_action(&app, &app.actions()[0], &with_bus(Some("t")))).unwrap();
    let handed = || ["t".to_owned(), "t".to_owned()];
    assert_eq!(
        *calls.lock().unwrap(),
        [
            Call::Activate(handed()),
            Call::Open(vec!["file:///tmp/a%20b".to_owned()], Default::default()),
            Call::ActivateAction("new".to_owned(), Vec::new(), handed()),
        ]
    );

    // Without the bus, its command line.
    let started = zbus::block_on(launch(&app, &[], &Launch::default())).unwrap();
    assert_eq!(apps.recorded(&started[0])[0], "");
    drop(app_side);
}
