//! Meridian: the compositor, or with a command, a word with the compositor
//! of this session.

mod brightness;
mod msg;
mod text;

use std::{io::IsTerminal, path::PathBuf, process::ExitCode};

use clap::{CommandFactory, Parser};
use meridian::{
    Config,
    config::{BackendKind, SettingsSource},
    settings::Wallpaper,
};
use smithay::utils::{Physical, Size};
use tracing_subscriber::{EnvFilter, filter::LevelFilter};

const COMMANDS: &str = "\
Commands, for the compositor of this session, answering as text or, with
-j or --json, as JSON:
  msg [-s SOCKET] [-j] ACTION [ARGUMENT...]
                        ask for anything; meridian msg --help lists it all
  windows               every window, as JSON
  workspaces [NUMBER]   on the pointer's display: how many, which is shown,
                        or go to one
  outputs               every display
  layers                every layer surface: panels, docks, wallpapers
  color                 the colour of the pixel clicked next, as #rrggbb;
                        Escape or another button gives up
  priority              which app CPU time and VRAM are prioritized for,
                        and its systemd unit
  keyboard-layouts [next|prev|NUMBER]
                        the layouts and the active one, or switch
  subscribe [EVENT...]  go on printing what happens, a line each: window
                        events, or only open, close, focus or title
  displays ARGUMENT...  show the displays and set them up; meridian displays
                        --help tells how
  brightness [ARGUMENT...]
                        the displays' brightness
  help, -h, --help      this help
  -v, -V, --version     the version";

const REQUESTS: [&str; 8] = [
    "windows",
    "workspaces",
    "outputs",
    "layers",
    "color",
    "keyboard-layouts",
    "subscribe",
    "priority",
];

/// A Wayland compositor.
#[derive(Debug, Parser)]
#[command(version, after_help = COMMANDS)]
struct Cli {
    /// Run a command once the compositor is up.
    #[arg(short, long, value_name = "COMMAND")]
    startup: Option<String>,
    /// Draw into memory without physical displays or nested windows.
    #[arg(long)]
    headless: bool,
    /// Size of the outputs drawn into memory or windows, like 1600x900.
    #[arg(short, long, value_name = "WxH", value_parser = parse_size)]
    output_size: Option<Size<i32, Physical>>,
    /// Number of outputs drawn into memory or windows.
    #[arg(long, default_value_t = 1)]
    outputs: usize,
    /// Path of the control socket.
    #[arg(short, long, value_name = "PATH")]
    control: Option<PathBuf>,
    /// Be the desktop session: autostart, and the environment for D-Bus and
    /// systemd.
    #[arg(long)]
    session: bool,
    /// Be the login screen's compositor: nothing of a session's, no X11,
    /// and gone once the startup command is.
    #[arg(long, conflicts_with = "session", requires = "startup")]
    greeter: bool,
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

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    match arguments.first().map(String::as_str) {
        Some("msg") => return msg::run(&arguments[1..]),
        Some(request) if REQUESTS.contains(&request) || request == "brightness" => {
            // -j may come after the command, which takes no text of its own.
            let (json, words): (Vec<String>, Vec<String>) = arguments
                .into_iter()
                .partition(|word| matches!(word.as_str(), "-j" | "--json"));
            return msg::run(&[json, words].concat());
        }
        Some("displays") => {
            return meridian_displays::command::run("meridian displays", &arguments[1..]);
        }
        Some("help") => {
            let _ = Cli::command().print_help();
            return ExitCode::SUCCESS;
        }
        Some("-v") => {
            println!("meridian {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Some("--spawner") => {
            log();
            return meridian::spawner::serve();
        }
        _ => {}
    }
    compositor()
}

fn log() {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::builder()
                .with_default_directive(LevelFilter::WARN.into())
                .from_env_lossy(),
        )
        .with_writer(std::io::stderr)
        .with_ansi(std::io::stderr().is_terminal())
        .init();
}

fn login_wallpaper() -> Wallpaper {
    let backdrop = [30.0 / 255.0, 30.0 / 255.0, 36.0 / 255.0, 1.0];
    Wallpaper {
        primary: backdrop,
        secondary: backdrop,
        ..Wallpaper::default()
    }
}

fn compositor() -> ExitCode {
    log();
    let cli = Cli::parse();
    // Inside another compositor, the outputs are its windows; otherwise the
    // seat's displays.
    let backend = if cli.headless {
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
    };
    let config = Config {
        backend,
        output_size: cli.output_size,
        control_socket: cli.control,
        startup: cli.startup,
        ends_with_startup: cli.greeter,
        settings: SettingsSource::Session,
        wallpaper: cli.greeter.then(login_wallpaper),
        desktop_session: cli.session,
        cgroups: cli.session.then(meridian_dmem::Places::system),
        realtime: backend == BackendKind::Tty,
        // Itself, as it is running, should the file be replaced meanwhile.
        spawner: (backend == BackendKind::Tty).then(|| "/proc/self/exe".into()),
        // mdm's, which the login screen stays on.
        login_vt: std::env::var("MERIDIAN_DM_LOGIN_VT")
            .ok()
            .and_then(|vt| vt.parse().ok())
            .filter(|_| backend == BackendKind::Tty),
        fade_in: backend == BackendKind::Tty && (cli.session || cli.greeter),
        x11: !cli.greeter,
        // A headless run, as tests make, keeps nothing of the user's, and
        // the login screen has no user to keep anything for.
        window_sizes: (!cli.headless && !cli.greeter)
            .then(|| glib::user_state_dir().join("meridian").join("window-sizes")),
        screen_time: (!cli.headless && !cli.greeter)
            .then(|| glib::user_state_dir().join("meridian").join("screen-time")),
        ..Config::default()
    };
    match meridian::run(&config) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("{error:#}");
            ExitCode::FAILURE
        }
    }
}
