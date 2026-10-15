use std::{ffi::OsString, path::PathBuf};

use smithay::utils::{Physical, Size};

use crate::settings::{Desktop, KeyboardLayout, Wallpaper};

/// How Meridian is started: where it draws, and what it runs.
#[derive(Debug, Clone)]
pub struct Config {
    pub backend: BackendKind,
    /// Mode of every output the backend creates; each output's preferred
    /// mode when unset.
    pub output_size: Option<Size<i32, Physical>>,
    /// The control socket. `None` puts it in `$XDG_RUNTIME_DIR`, named after
    /// the Wayland socket.
    pub control_socket: Option<PathBuf>,
    /// A shell command run once the compositor is up.
    pub startup: Option<String>,
    /// Quit once the startup command ends, as the login screen's compositor
    /// does.
    pub ends_with_startup: bool,
    /// The desktop settings to start with, and to keep unless they come from
    /// elsewhere.
    pub desktop: Desktop,
    pub settings: SettingsSource,
    /// What shows where no window is, in place of the settings' wallpaper.
    pub wallpaper: Option<Wallpaper>,
    /// The keymap, in place of the layouts the settings ask for.
    pub keyboard_layout: Option<KeyboardLayout>,
    /// Run the shortcuts the settings name. The login screen's compositor
    /// runs none, so that nothing but the login screen starts there.
    pub shortcuts: bool,
    /// Sets each display's color depth as the settings say. The login
    /// screen's compositor keeps the one it finds, so that going between it
    /// and a session does not blank a display held to 8 bits.
    pub sets_depth: bool,
    /// Set for everything Meridian runs, on top of its own environment.
    pub environment: Vec<(OsString, OsString)>,
    /// Be the desktop session: name it to D-Bus and systemd, and start the
    /// autostart programs.
    pub desktop_session: bool,
    /// Run Xwayland for X11 apps.
    pub x11: bool,
    /// The file each app's last window size is kept in for the next start;
    /// with none, it lasts while Meridian runs.
    pub window_sizes: Option<PathBuf>,
    /// The file screen time is kept in, while the user keeps it; with none,
    /// it lasts while Meridian runs.
    pub screen_time: Option<PathBuf>,
    /// The file each flip, held frame, pointer event and committed buffer
    /// is written to, where displays are a console's or memory; with none,
    /// nothing is.
    pub pacing_log: Option<PathBuf>,
    /// The cgroups the focused app's unit is prioritized in, for CPU time
    /// and graphics memory as the settings ask; with none, nothing is.
    pub cgroups: Option<meridian_dmem::Places>,
    /// Run the loop at realtime priority, asked of rtkit on the system bus
    /// `environment` names, or the system's own.
    pub realtime: bool,
    /// Meridian, run again to start what Meridian runs, before the loop's
    /// realtime priority limits the process; with none, Meridian starts it.
    pub spawner: Option<PathBuf>,
    /// What runs the desktop's icons, when not spiral-desktop found on
    /// `PATH`.
    pub desktop_icons_program: Option<PathBuf>,
    /// The terminal of the login screen the session was started from, gone
    /// to as the session ends, for the displays to go straight to it.
    pub login_vt: Option<i32>,
    /// Starts black, and comes out once the desktop has drawn.
    pub fade_in: bool,
    /// Plays the login sound as the session comes out, and the logout
    /// sound as it ends.
    pub sounds: bool,
    pub renderer: RendererKind,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            backend: BackendKind::Headless { outputs: 1 },
            output_size: None,
            control_socket: None,
            startup: None,
            ends_with_startup: false,
            desktop: Desktop::default(),
            settings: SettingsSource::Fixed,
            wallpaper: None,
            keyboard_layout: None,
            shortcuts: true,
            sets_depth: true,
            environment: Vec::new(),
            desktop_session: false,
            cgroups: None,
            realtime: false,
            spawner: None,
            login_vt: None,
            desktop_icons_program: None,
            fade_in: false,
            sounds: false,
            x11: false,
            window_sizes: None,
            screen_time: None,
            pacing_log: None,
            renderer: RendererKind::from_env(),
        }
    }
}

/// What the outputs are drawn with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RendererKind {
    /// Vulkan where it starts, GLES where it does not.
    VulkanOrGles,
    Gles,
    Vulkan,
}

impl RendererKind {
    /// As `MERIDIAN_RENDERER` names it, `vulkan` or `gles`; Vulkan where it
    /// starts when it names neither.
    pub fn from_env() -> Self {
        match std::env::var_os("MERIDIAN_RENDERER") {
            Some(renderer) if renderer == "vulkan" => Self::Vulkan,
            Some(renderer) if renderer == "gles" => Self::Gles,
            _ => Self::VulkanOrGles,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendKind {
    /// Outputs of nothing but memory, drawn on the first GPU's render node.
    Headless { outputs: usize },
    /// Outputs that are windows of the compositor this one runs in.
    Nested { outputs: usize },
    /// The displays and input devices of the seat, from a virtual terminal.
    Tty,
}

/// Where the desktop settings come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsSource {
    /// `Config::desktop`, for good.
    Fixed,
    /// The session's `GSettings`, followed as they change.
    Session,
    /// A keyfile, followed as it changes, with the schemas compiled in a
    /// directory of their own ahead of the system's.
    Keyfile { file: PathBuf, schemas: PathBuf },
}
