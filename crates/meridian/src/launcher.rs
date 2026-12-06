//! Shared compositor CLI options and startup logic used by both the
//! unprivileged `meridian` launcher and the privileged `meridian-compositor`
//! binary.

use std::{
    os::{
        fd::{AsRawFd, IntoRawFd},
        unix::process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

use clap::Args;

use crate::{
    Config,
    config::{BackendKind, SettingsSource},
    geometry::{Physical, Size},
    settings::{BACKDROP, KeyboardLayout, Wallpaper},
    spawner::Spawner,
};

const BINDIR: &str = match option_env!("BINDIR") {
    Some(directory) => directory,
    None => "/usr/bin",
};

const LIBEXECDIR: &str = match option_env!("LIBEXECDIR") {
    Some(directory) => directory,
    None => "/usr/libexec",
};

/// Command-line flags shared by `meridian` (launcher) and
/// `meridian-compositor`.
#[derive(Debug, Args)]
pub struct CompositorArgs {
    /// Run a command once the compositor is up.
    #[arg(short, long, value_name = "COMMAND")]
    pub startup: Option<String>,
    /// Draw into memory without physical displays or nested windows.
    #[arg(long)]
    pub headless: bool,
    /// Size of the outputs drawn into memory or windows, like 1600x900.
    #[arg(short, long, value_name = "WxH", value_parser = parse_size)]
    pub output_size: Option<Size<i32, Physical>>,
    /// Number of outputs drawn into memory or windows.
    #[arg(long, default_value_t = 1)]
    pub outputs: usize,
    /// Path of the control socket.
    #[arg(short, long, value_name = "PATH")]
    pub control: Option<PathBuf>,
    /// Be the desktop session: autostart, and the environment for D-Bus and
    /// systemd.
    #[arg(long)]
    pub session: bool,
    /// Be the login screen's compositor: nothing of a session's, no X11,
    /// and gone once the startup command is.
    #[arg(long, conflicts_with = "session", requires = "startup")]
    pub greeter: bool,
    /// Run no Xwayland: no X11 display, and DISPLAY unset for what is started.
    #[arg(long)]
    pub no_x11: bool,
    /// With --headless, stop when the startup command ends, with its status.
    #[arg(long, requires_all = ["startup", "headless"])]
    pub end_with_startup: bool,
    /// Inherited spawner socket descriptor passed from the unprivileged
    /// `meridian` launcher.
    #[arg(long, hide = true)]
    pub spawner_fd: Option<i32>,
}

#[derive(Debug, thiserror::Error)]
#[error("expected a size like 1600x900, got '{0}'")]
struct SizeError(String);

fn parse_size(text: &str) -> Result<Size<i32, Physical>, SizeError> {
    let wrong = || SizeError(text.to_owned());
    let (width, height) = text.split_once('x').ok_or_else(wrong)?;
    let width: i32 = width.parse().map_err(|_| wrong())?;
    let height: i32 = height.parse().map_err(|_| wrong())?;
    if width <= 0 || height <= 0 {
        return Err(wrong());
    }
    Ok((width, height).into())
}

fn backend_for(cli: &CompositorArgs) -> BackendKind {
    if cli.headless {
        BackendKind::Headless {
            outputs: cli.outputs,
        }
    } else if ["WAYLAND_DISPLAY", "WAYLAND_SOCKET"]
        .iter()
        .any(|name| std::env::var_os(name).is_some())
    {
        BackendKind::Nested {
            outputs: cli.outputs,
        }
    } else {
        BackendKind::Tty
    }
}

/// Locates `meridian-compositor` next to the running binary first (development
/// and tests), then under `LIBEXECDIR`.
#[must_use]
pub fn compositor_binary() -> Option<PathBuf> {
    meridian_desktop::system::find_binary("meridian-compositor", LIBEXECDIR)
}

fn spawner_binary() -> Option<PathBuf> {
    meridian_desktop::system::find_binary("meridian", BINDIR)
}

fn should_exec_compositor(backend: BackendKind) -> bool {
    backend == BackendKind::Tty
}

fn compositor_command_args(raw_args: &[String], spawner_fd: Option<i32>) -> Vec<String> {
    let mut args = Vec::with_capacity(raw_args.len() + 2);
    if let Some(fd) = spawner_fd {
        args.push("--spawner-fd".to_owned());
        args.push(fd.to_string());
    }
    args.extend(raw_args.iter().cloned());
    args
}

/// Starts `spawner` unprivileged on TTY sessions and `exec`s
/// `libexec/meridian-compositor` in place. Nested and headless backends run
/// in-process without `AT_SECURE`, and missing or failed helpers fall back
/// in-process.
pub fn exec_or_run(cli: CompositorArgs, raw_args: &[String]) -> ExitCode {
    if !should_exec_compositor(backend_for(&cli)) {
        return run(cli);
    }
    let Some(helper) = compositor_binary() else {
        return run(cli);
    };
    let mut kept_fd = None;
    if cli.spawner_fd.is_none() {
        match Spawner::start_fd(Path::new("/proc/self/exe")) {
            Ok(fd) => match rustix::io::fcntl_setfd(&fd, rustix::io::FdFlags::empty()) {
                Ok(()) => kept_fd = Some(fd),
                Err(error) => eprintln!("meridian: could not share spawner socket: {error}"),
            },
            Err(error) => eprintln!("meridian: no spawner started before exec: {error}"),
        }
    }
    let spawner_fd = kept_fd.as_ref().map(AsRawFd::as_raw_fd);
    let mut command = Command::new(&helper);
    command.args(compositor_command_args(raw_args, spawner_fd));
    // Keep the spawner socket open across exec; `exec` only returns on error.
    let raw_to_keep = kept_fd.map(IntoRawFd::into_raw_fd);
    let error = command.exec();
    if let Some(raw) = raw_to_keep {
        // Close leaked raw fd before falling back in-process.
        let _ = Spawner::from_inherited_fd(raw);
    }
    eprintln!(
        "meridian: could not exec {}: {error}; running in-process",
        helper.display()
    );
    run(cli)
}

fn login_wallpaper() -> Wallpaper {
    Wallpaper {
        primary: BACKDROP,
        secondary: BACKDROP,
        ..Wallpaper::default()
    }
}

fn system_keyboard_layout() -> Option<KeyboardLayout> {
    let read = || -> zbus::Result<_> {
        let properties: meridian_loop::bus::Properties = zbus::blocking::Connection::system()?
            .call_method(
                Some("org.freedesktop.locale1"),
                "/org/freedesktop/locale1",
                Some(meridian_loop::bus::PROPERTIES),
                "GetAll",
                &("org.freedesktop.locale1",),
            )?
            .body()
            .deserialize()?;
        let property =
            |name| meridian_loop::bus::get::<String>(&properties, name).unwrap_or_default();
        Ok(KeyboardLayout::from_system(
            &property("X11Layout"),
            &property("X11Variant"),
            &property("X11Options"),
        ))
    };
    read().unwrap_or_else(|error| {
        tracing::warn!("no system keymap from systemd-localed: {error}");
        None
    })
}

#[expect(unsafe_code, reason = "the environment is changed under the process")]
fn forget_x11_display() {
    // SAFETY: called before the compositor starts any thread.
    unsafe { std::env::remove_var("DISPLAY") };
}

#[expect(unsafe_code, reason = "the environment is changed under the process")]
fn name_desktop() {
    if std::env::var_os("XDG_CURRENT_DESKTOP").is_none_or(|desktop| desktop.is_empty()) {
        // SAFETY: called before the compositor starts any thread.
        unsafe { std::env::set_var("XDG_CURRENT_DESKTOP", "meridian") };
    }
}

fn session_state_path(keep: bool, file: &str) -> Option<PathBuf> {
    keep.then(|| meridian_dirs::state_home().join("meridian").join(file))
}

fn build_config(cli: CompositorArgs, backend: BackendKind) -> Config {
    let tty = backend == BackendKind::Tty;
    let persist = !cli.headless && !cli.greeter;
    Config {
        backend,
        output_size: cli.output_size,
        control_socket: cli.control,
        startup: cli.startup,
        ends_with_startup: cli.greeter || cli.end_with_startup,
        settings: SettingsSource::Session,
        wallpaper: cli.greeter.then(login_wallpaper),
        keyboard_layout: cli.greeter.then(system_keyboard_layout).flatten(),
        shortcuts: !cli.greeter,
        power_key: cli.greeter && tty,
        sets_depth: !cli.greeter,
        desktop_session: cli.session,
        accelerometer: cli.session || cli.greeter,
        cgroups: cli.session.then(meridian_dmem::Places::system),
        realtime: tty,
        spawner: (tty && cli.spawner_fd.is_none())
            .then(spawner_binary)
            .flatten(),
        spawner_fd: cli.spawner_fd,
        login_vt: std::env::var("MERIDIAN_DM_LOGIN_VT")
            .ok()
            .and_then(|vt| vt.parse().ok())
            .filter(|_| tty),
        fade_in: tty && (cli.session || cli.greeter),
        sounds: tty && cli.session,
        x11: !cli.greeter && !cli.no_x11,
        window_sizes: session_state_path(persist, "window-sizes"),
        screen_time: session_state_path(persist, "screen-time"),
        wallpaper_copies: persist.then(|| {
            meridian_dirs::cache_home()
                .join("meridian")
                .join("wallpapers")
        }),
        pacing_log: std::env::var_os("MERIDIAN_PACING_LOG")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from),
        ..Config::default()
    }
}

/// Runs the Wayland compositor directly in this process.
pub fn run(cli: CompositorArgs) -> ExitCode {
    meridian_log::init();
    if cli.no_x11 {
        forget_x11_display();
    }
    if cli.session {
        name_desktop();
    }
    let end_with_startup = cli.end_with_startup;
    let backend = backend_for(&cli);
    let config = build_config(cli, backend);
    match crate::run(&config) {
        Ok(status) if end_with_startup => ExitCode::from(status),
        Ok(_) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("{error:#}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn privileged_compositor_is_only_execed_for_tty_sessions() {
        assert!(should_exec_compositor(BackendKind::Tty));
        assert!(!should_exec_compositor(BackendKind::Headless {
            outputs: 1
        }));
        assert!(!should_exec_compositor(BackendKind::Nested { outputs: 1 }));
    }

    #[test]
    fn spawner_fd_precedes_raw_args_and_double_dash() {
        let raw = vec!["--session".to_owned(), "--".to_owned(), "extra".to_owned()];
        assert_eq!(
            compositor_command_args(&raw, Some(7)),
            vec!["--spawner-fd", "7", "--session", "--", "extra"]
        );
        assert_eq!(compositor_command_args(&raw, None), raw);
    }

    #[test]
    fn spawner_binary_never_targets_privileged_compositor() {
        if let Some(path) = spawner_binary() {
            assert_eq!(
                path.file_name().and_then(|name| name.to_str()),
                Some("meridian")
            );
        }
    }
}
