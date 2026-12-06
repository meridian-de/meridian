use std::{ffi::OsString, path::PathBuf};

use crate::{
    geometry::{Physical, Size},
    settings::{Desktop, KeyboardLayout, Wallpaper},
};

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
    /// Keeps logind from acting on the power button, which does what the
    /// settings ask, as the login screen's compositor does with no shell to
    /// take the button.
    pub power_key: bool,
    /// Sets each display's color depth as the settings say. The login
    /// screen's compositor keeps the one it finds, so that going between it
    /// and a session does not blank a display held to 8 bits.
    pub sets_depth: bool,
    /// Set for everything Meridian runs, on top of its own environment.
    pub environment: Vec<(OsString, OsString)>,
    /// Be the desktop session: name it to D-Bus and systemd, and start the
    /// autostart programs.
    pub desktop_session: bool,
    /// Turn the built-in display with the device, following the system's
    /// accelerometer.
    pub accelerometer: bool,
    /// Run Xwayland for X11 apps.
    pub x11: bool,
    /// The file each app's last window size is kept in for the next start;
    /// with none, it lasts while Meridian runs.
    pub window_sizes: Option<PathBuf>,
    /// The folder each wallpaper's picture is kept in scaled to the
    /// displays, to show without decoding it again; with none, it is
    /// decoded each time it is shown.
    pub wallpaper_copies: Option<PathBuf>,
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
    /// Inherited spawner socket descriptor started by the unprivileged
    /// `meridian` launcher before execing `meridian-compositor`.
    pub spawner_fd: Option<i32>,
    /// The terminal of the login screen the session was started from, gone
    /// to as the session ends, for the displays to go straight to it.
    pub login_vt: Option<i32>,
    /// Starts black, and comes out once the desktop has drawn.
    pub fade_in: bool,
    /// Plays the login sound as the session comes out, and the logout
    /// sound as it ends.
    pub sounds: bool,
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
            power_key: false,
            sets_depth: true,
            environment: Vec::new(),
            desktop_session: false,
            accelerometer: false,
            cgroups: None,
            realtime: false,
            spawner: None,
            spawner_fd: None,
            login_vt: None,
            fade_in: false,
            sounds: false,
            x11: false,
            window_sizes: None,
            wallpaper_copies: None,
            screen_time: None,
            pacing_log: None,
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
    /// The session's settings files, followed as they change.
    Session,
    /// Settings files of a home of their own, followed as they change.
    Files(meridian_config::Store),
}
