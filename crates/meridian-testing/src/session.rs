use std::{
    ffi::OsStr,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::Arc,
};

use meridian::{
    Config,
    config::{BackendKind, SettingsSource},
};
use meridian_dmem::Places;
use tempfile::TempDir;

use crate::{
    Bus, Client, Compositor, Killed,
    font::{register_font, write_font_config},
    socket::WaylandSocket,
    wait_until,
};

const WORDS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../data/words");
const LOCALE_DATA: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../data/locale-data.postcard"
);

const WAYLAND_DISPLAY: &str = "wayland-0";
const CONTROL_SOCKET: &str = "meridian.sock";

/// A session of a test's own: meridian, a session bus and, when asked for,
/// a system bus, with directories and settings of its own for the programs
/// it runs. Programs are found in its `bin` directory ahead of `PATH`.
pub struct Session {
    // Dropped in this order: what runs in the session before the session.
    services: Vec<Killed>,
    _wayland_socket: WaylandSocket,
    compositor: Arc<Compositor>,
    session_bus: Bus,
    system_bus: Option<Bus>,
    directory: TempDir,
}

pub struct SessionBuilder {
    size: (i32, i32),
    outputs: usize,
    system_bus: bool,
    pipewire: bool,
    x11: bool,
    cgroups: bool,
    settings: Vec<(String, String, String)>,
    device_type: Option<meridian_config::groups::DeviceType>,
    configs: Vec<Configure>,
}

type Configure = Box<dyn FnOnce(&meridian_config::Store)>;

impl SessionBuilder {
    #[must_use]
    pub fn size(mut self, width: i32, height: i32) -> Self {
        self.size = (width, height);
        self
    }

    #[must_use]
    pub fn outputs(mut self, count: usize) -> Self {
        self.outputs = count;
        self
    }

    /// A system bus of its own, instead of none at all.
    #[must_use]
    pub fn system_bus(mut self) -> Self {
        self.system_bus = true;
        self
    }

    /// PipeWire and WirePlumber of its own, with no devices.
    #[must_use]
    pub fn pipewire(mut self) -> Self {
        self.pipewire = true;
        self
    }

    /// An X11 display for X11 apps, named in the session's environment.
    #[must_use]
    pub fn x11(mut self) -> Self {
        self.x11 = true;
        self
    }

    /// A made up cgroup tree where the system lets the focused app be
    /// prioritized, for CPU time and graphics memory alike.
    #[must_use]
    pub fn cgroups(mut self) -> Self {
        self.cgroups = true;
        self
    }

    /// In the dark style, which the shell's cards and bars are looked for
    /// by the colors of.
    #[must_use]
    pub fn dark(self) -> Self {
        self.config(|appearance: &mut meridian_config::groups::Appearance| {
            appearance.style = meridian_config::groups::Style::Dark;
        })
    }

    /// In the light style, as a session starts unless a builder made it
    /// dark.
    #[must_use]
    pub fn light(self) -> Self {
        self.config(|appearance: &mut meridian_config::groups::Appearance| {
            appearance.style = meridian_config::groups::Style::Light;
        })
    }

    /// A `GSettings` key to start with, by its path, as the app folders
    /// still keep theirs.
    #[must_use]
    pub fn setting(mut self, path: &str, key: &str, value: &str) -> Self {
        self.settings
            .push((path.to_owned(), key.to_owned(), value.to_owned()));
        self
    }

    /// Group `G` of Meridian's settings to start with, as `change` makes
    /// it.
    #[must_use]
    pub fn config<G: meridian_config::Group>(
        mut self,
        change: impl FnOnce(&mut G) + 'static,
    ) -> Self {
        self.configs.push(Box::new(move |store| {
            store.update(change).expect("the settings written");
        }));
        self
    }

    /// With animations, at `speed` times their usual pace; a session
    /// starts without them, as drawn.
    #[must_use]
    pub fn animated(self, speed: f64) -> Self {
        self.config(move |motion: &mut meridian_config::groups::Motion| {
            motion.animations = true;
            motion.speed = speed;
        })
    }

    /// With the shell made of glass; a session starts with it solid.
    #[must_use]
    pub fn glass(self) -> Self {
        self.config(|glass: &mut meridian_config::groups::Glass| glass.enabled = true)
    }

    /// Set as the kind of device `device_type` names, which the settings
    /// given are written for: a setting at that device's default is left
    /// out of its file, as Settings leaves it out.
    #[must_use]
    pub fn device(mut self, device_type: meridian_config::groups::DeviceType) -> Self {
        self.device_type = Some(device_type);
        self
    }

    pub fn start(self) -> Session {
        let directory = tempfile::Builder::new()
            .prefix("meridian-test-")
            .tempdir()
            .expect("a directory for the session");
        let root = directory.path();
        for name in ["runtime", "config", "cache", "state", "data", "bin", "tmp"] {
            fs::create_dir_all(root.join(name)).expect("the session's directories");
        }
        rustix::fs::chmod(root.join("runtime"), rustix::fs::Mode::from_raw_mode(0o700))
            .expect("the runtime directory private");
        write_settings(root, &self.settings);
        let mut config =
            meridian_config::Store::desktop_in(&root.join("config"), &root.join("state"));
        if let Some(device_type) = self.device_type {
            config
                .update(|device: &mut meridian_config::groups::DeviceSettings| {
                    device.device_type = device_type;
                })
                .expect("the device written");
            if let Some(device) = device_type.device() {
                config = config.on(device);
            }
        }
        // In the tests' font, `FONT_FAMILY`.
        config
            .update(|fonts: &mut meridian_config::groups::Fonts| {
                "Inter Variable 11".clone_into(&mut fonts.interface);
            })
            .expect("the fonts written");
        // Icons and cursors found on any machine the tests run on.
        config
            .update(|themes: &mut meridian_config::groups::Themes| {
                "Adwaita".clone_into(&mut themes.icons);
                "Adwaita".clone_into(&mut themes.cursor);
            })
            .expect("the themes written");
        // Still, as drawn.
        config
            .update(|motion: &mut meridian_config::groups::Motion| motion.animations = false)
            .expect("the motion written");
        // Solid, so what is drawn does not depend on what is behind.
        config
            .update(|glass: &mut meridian_config::groups::Glass| glass.enabled = false)
            .expect("the glass written");
        // A flat backdrop.
        config
            .update(|wallpaper: &mut meridian_config::groups::Wallpaper| {
                wallpaper.placement = meridian_config::groups::Placement::None;
                "#d0d0d0".clone_into(&mut wallpaper.color);
            })
            .expect("the wallpaper written");
        for configure in self.configs {
            configure(&config);
        }
        register_font();
        write_font_config(&root.join("config"));
        fs::create_dir_all(root.join("data/meridian")).expect("the session's directories");
        std::os::unix::fs::symlink(WORDS, root.join("data/meridian/words"))
            .expect("the word lists linked");
        std::os::unix::fs::symlink(LOCALE_DATA, root.join("data/meridian/locale-data.postcard"))
            .expect("the locale data linked");
        activate_dconf(root);
        let session_bus = Bus::start(&root.join("session-bus"));
        let system_bus = self
            .system_bus
            .then(|| Bus::start(&root.join("system-bus")));
        let environment = environment(root, &session_bus, system_bus.as_ref())
            .into_iter()
            .map(|(key, value)| (key.into(), value.into()))
            .collect();
        let compositor = Arc::new(Compositor::start(Config {
            backend: BackendKind::Headless {
                outputs: self.outputs,
            },
            output_size: Some(self.size.into()),
            settings: SettingsSource::Files(config),
            control_socket: Some(root.join("runtime").join(CONTROL_SOCKET)),
            environment,
            x11: self.x11,
            cgroups: self.cgroups.then(|| cgroup_tree(&root.join("cgroups"))),
            ..Config::default()
        }));
        let mut session = Session {
            services: Vec::new(),
            _wayland_socket: WaylandSocket::listen(
                &root.join("runtime").join(WAYLAND_DISPLAY),
                Arc::clone(&compositor),
            ),
            compositor,
            session_bus,
            system_bus,
            directory,
        };
        if self.pipewire {
            session.start_pipewire();
        }
        session
    }
}

impl Session {
    pub fn builder() -> SessionBuilder {
        SessionBuilder {
            size: (960, 640),
            outputs: 1,
            system_bus: false,
            pipewire: false,
            x11: false,
            cgroups: false,
            settings: Vec::new(),
            device_type: None,
            configs: Vec::new(),
        }
    }

    pub fn start() -> Self {
        Self::builder().start()
    }

    pub fn compositor(&self) -> &Compositor {
        &self.compositor
    }

    /// Meridian's settings files in the session's home.
    pub fn config(&self) -> meridian_config::Store {
        let root = self.directory.path();
        meridian_config::Store::desktop_in(&root.join("config"), &root.join("state"))
    }

    pub fn session_bus(&self) -> &Bus {
        &self.session_bus
    }

    /// The system bus of its own; only there when the builder asked.
    pub fn system_bus(&self) -> &Bus {
        self.system_bus
            .as_ref()
            .expect("a session started with a system bus")
    }

    pub fn directory(&self) -> &Path {
        self.directory.path()
    }

    pub fn runtime(&self) -> PathBuf {
        self.directory().join("runtime")
    }

    /// `program` to run in the session, in its environment and nothing
    /// else of the test's.
    pub fn command(&self, program: impl AsRef<OsStr>) -> Command {
        let mut command = Command::new(program);
        command.env_clear();
        for (key, value) in self.environment() {
            command.env(key, value);
        }
        command
    }

    /// The session's environment, as a program in it has it.
    pub fn environment(&self) -> Vec<(&'static str, String)> {
        let mut environment = environment(
            self.directory(),
            &self.session_bus,
            self.system_bus.as_ref(),
        );
        if let Some(display) = self.compositor.x11_display() {
            environment.push(("DISPLAY", display.to_owned()));
        }
        environment
    }

    /// Runs `command` as a client of the session's compositor.
    pub fn client(&self, command: Command) -> Client {
        Client::start(command, Some(&self.compositor))
    }

    /// Runs `command` as a client of the session's compositor until it
    /// exits, for what it printed and how it ended.
    pub fn run(&self, command: Command) -> Output {
        Client::run(command, &self.compositor)
    }

    /// Runs `command` with no display.
    pub fn program(&self, command: Command) -> Client {
        Client::start(command, None)
    }

    /// Where the session's PipeWire listens.
    pub fn pipewire_socket(&self) -> PathBuf {
        self.runtime().join("pipewire-0")
    }

    fn spawn_service(&mut self, program: &str) {
        let mut command = self.command(program);
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let child = command
            .spawn()
            .unwrap_or_else(|error| panic!("{program} does not run: {error}"));
        self.services.push(Killed(child));
    }

    fn start_pipewire(&mut self) {
        self.spawn_service("pipewire");
        let socket = self.pipewire_socket();
        wait_until("PipeWire's socket", || socket.exists());
        self.spawn_service("wireplumber");
        // Its settings are among the last of what it puts on the graph.
        wait_until("WirePlumber", || {
            self.command("pw-dump")
                .stderr(Stdio::null())
                .output()
                .is_ok_and(|output| {
                    String::from_utf8_lossy(&output.stdout).contains("\"sm-settings\"")
                })
        });
    }
}

fn environment(
    root: &Path,
    session_bus: &Bus,
    system_bus: Option<&Bus>,
) -> Vec<(&'static str, String)> {
    let path = |name: &str| root.join(name).display().to_string();
    let programs = std::env::var("PATH").unwrap_or_default();
    let mut environment = vec![
        ("PATH", format!("{}:{programs}", path("bin"))),
        ("HOME", root.display().to_string()),
        ("LANG", "C.UTF-8".to_owned()),
        ("XDG_RUNTIME_DIR", path("runtime")),
        ("WAYLAND_DISPLAY", WAYLAND_DISPLAY.to_owned()),
        (
            "MERIDIAN_SOCKET",
            root.join("runtime")
                .join(CONTROL_SOCKET)
                .display()
                .to_string(),
        ),
        // Tailscale of the test's own, if it starts one.
        (
            "MERIDIAN_TAILSCALE_SOCKET",
            root.join("runtime")
                .join("tailscaled.sock")
                .display()
                .to_string(),
        ),
        ("XDG_CONFIG_HOME", path("config")),
        ("XDG_CACHE_HOME", path("cache")),
        ("XDG_STATE_HOME", path("state")),
        ("XDG_DATA_HOME", path("data")),
        // What a program killed with the session leaves there goes with it.
        ("TMPDIR", path("tmp")),
        ("GSETTINGS_BACKEND", "dconf".to_owned()),
        ("GSK_RENDERER", "cairo".to_owned()),
        ("GDK_DEBUG", "no-portals".to_owned()),
        ("GTK_A11Y", "none".to_owned()),
        ("GIO_USE_VFS", "local".to_owned()),
        ("NO_AT_BRIDGE", "1".to_owned()),
        ("DBUS_SESSION_BUS_ADDRESS", session_bus.address().to_owned()),
        (
            "DBUS_SYSTEM_BUS_ADDRESS",
            system_bus.map_or_else(|| "disabled:".to_owned(), |bus| bus.address().to_owned()),
        ),
    ];
    // The picture loader built beside the programs tested, not one
    // installed.
    if let Ok(loader) = std::env::var("MERIDIAN_PICTURE_LOADER") {
        environment.push(("MERIDIAN_PICTURE_LOADER", loader));
    }
    environment
}

fn write_settings(root: &Path, settings: &[(String, String, String)]) {
    let mut groups: Vec<(&str, Vec<(&str, &str)>)> = Vec::new();
    for (path, key, value) in settings {
        let index = groups
            .iter()
            .position(|(group, _)| group == path)
            .unwrap_or_else(|| {
                groups.push((path, Vec::new()));
                groups.len() - 1
            });
        let keys = &mut groups[index].1;
        keys.retain(|(kept, _)| kept != key);
        keys.push((key, value));
    }
    let mut keyfile = String::new();
    for (group, keys) in groups {
        let _ = writeln!(keyfile, "[{group}]");
        for (key, value) in keys {
            let _ = writeln!(keyfile, "{key}={value}");
        }
    }
    // Compiled into the session's own dconf database, which its writer
    // started on the session's bus then keeps.
    let keyfiles = root.join("dconf-keyfiles");
    fs::create_dir_all(&keyfiles).expect("a directory for the settings");
    fs::write(keyfiles.join("settings"), keyfile).expect("the settings written");
    let database = root.join("config/dconf");
    fs::create_dir_all(&database).expect("a directory for the settings");
    let compiled = Command::new("dconf")
        .arg("compile")
        .arg(database.join("user"))
        .arg(&keyfiles)
        .status()
        .expect("dconf runs");
    assert!(compiled.success(), "the settings compiled: {compiled}");
}

fn activate_dconf(root: &Path) {
    let installed = fs::read_to_string("/usr/share/dbus-1/services/ca.desrt.dconf.service")
        .expect("dconf's writer installed");
    let program = installed
        .lines()
        .find_map(|line| line.strip_prefix("Exec="))
        .expect("dconf's writer named");
    let services = root.join("session-bus/services");
    fs::create_dir_all(&services).expect("a directory for the bus's services");
    let path = |name: &str| root.join(name).display().to_string();
    fs::write(
        services.join("ca.desrt.dconf.service"),
        format!(
            "[D-BUS Service]\nName=ca.desrt.dconf\n\
             Exec=/usr/bin/env HOME={} XDG_CONFIG_HOME={} XDG_RUNTIME_DIR={} {program}\n",
            root.display(),
            path("config"),
            path("runtime"),
        ),
    )
    .expect("dconf's writer offered");
}

fn cgroup_tree(root: &Path) -> Places {
    let places = Places {
        cgroups: root.join("cgroup"),
        processes: root.join("proc"),
    };
    let manager = places.user_manager(rustix::process::getuid().as_raw());
    for cgroup in [manager.clone(), manager.join("app.slice")] {
        fs::create_dir_all(&cgroup).expect("the cgroup tree");
        for file in ["dmem.low", "cgroup.subtree_control"] {
            fs::write(cgroup.join(file), "").expect("the cgroup tree");
        }
    }
    fs::write(manager.join("cgroup.controllers"), "cpu memory pids dmem\n")
        .expect("the cgroup tree");
    fs::write(
        places.cgroups.join("dmem.capacity"),
        "drm/card/vram0 1000\n",
    )
    .expect("the cgroup tree");
    places
}
