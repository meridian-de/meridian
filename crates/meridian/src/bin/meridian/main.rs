//! Meridian: the compositor, or with a command, a word with the compositor
//! of this session.

mod access;
mod applet;
mod brightness;
mod completions;
mod msg;
mod output;
mod settings;
mod text;

use std::{
    io::IsTerminal,
    path::{Path, PathBuf},
    process::ExitCode,
};

use clap::{ArgAction, Args, CommandFactory, Parser, Subcommand, ValueEnum, ValueHint};
use clap_complete::{ArgValueCandidates, CompleteEnv};
use meridian::{
    Config,
    config::{BackendKind, SettingsSource},
    control::{EVENT_KINDS, WindowChange},
    geometry::{Physical, Size},
    settings::{BACKDROP, KeyboardLayout, Wallpaper},
};
use tracing_subscriber::{EnvFilter, filter::LevelFilter};

/// A Wayland compositor.
#[derive(Debug, Parser)]
#[command(
    version,
    disable_version_flag = true,
    args_conflicts_with_subcommands = true,
    after_help = "Commands ask the compositor of this session, answering as text or, with -j, \
                  as JSON; each tells more with -h."
)]
struct Cli {
    #[command(flatten)]
    compositor: Compositor,
    /// Print the version.
    #[arg(short = 'V', long, short_alias = 'v', action = ArgAction::Version)]
    version: Option<bool>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Args)]
struct Compositor {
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
    /// Read the settings from this keyfile rather than the session's own.
    #[arg(long, value_name = "PATH", requires = "schemas")]
    settings_keyfile: Option<PathBuf>,
    /// The directory the settings schemas are compiled in, ahead of the system's.
    #[arg(long, value_name = "DIR", requires = "settings_keyfile")]
    schemas: Option<PathBuf>,
    /// Run no Xwayland: no X11 display, and DISPLAY unset for what is started.
    #[arg(long)]
    no_x11: bool,
    /// With --headless, stop when the startup command ends, with its status.
    #[arg(long, requires_all = ["startup", "headless"])]
    end_with_startup: bool,
}

/// How a command reaches the compositor and answers.
#[derive(Debug, Clone, Args)]
pub struct Client {
    /// Answer as JSON.
    #[arg(short, long, global = true)]
    pub json: bool,
    #[arg(
        long,
        global = true,
        value_name = "PATH",
        help = "The control socket, rather than the one MERIDIAN_SOCKET or the Wayland display names"
    )]
    pub socket: Option<PathBuf>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Every window, those a match picks, or something done to one.
    Window(WindowCommand),
    /// Every display's workspaces, or going to one.
    Workspace(WorkspaceCommand),
    /// The displays: listed, set up, and their brightness.
    #[command(alias = "display")]
    Output(output::OutputCommand),
    /// Every layer surface: panels, docks, wallpapers.
    Layer(Plain),
    /// The keyboard layouts and the active one, or switching.
    KeyboardLayout(KeyboardLayoutCommand),
    /// The look: goes to the light or the dark style, lists and picks themes,
    /// the accent and the wallpaper, or says what is in use.
    Style(StyleCommand),
    /// Opens or leaves the overview, or says how it is.
    Overview(OverviewCommand),
    /// The screen, a display or a window, written to a PNG.
    Screenshot(ScreenshotCommand),
    /// The color of the pixel clicked next, as #rrggbb unless asked
    /// otherwise; Escape or another button gives up.
    Color(ColorCommand),
    /// Which app CPU time and VRAM are prioritized for, and its systemd unit.
    Priority(Plain),
    /// The frames of the last second that changed the picture: how many,
    /// how long the CPU and the GPU took over them, and how many were late.
    Performance(Plain),
    /// What the compositor's GPU memory holds, by what it is for, and how
    /// much it keeps for reuse.
    GpuMemory(Plain),
    /// The GPU drawing the desktop, by the name its driver gives it.
    Gpu(Plain),
    /// Goes on printing what happens, a line each.
    Event(EventCommand),
    /// Runs what a shortcut can, or lists what there is.
    Action(ActionCommand),
    /// Every shortcut, and what it does.
    Shortcut(Plain),
    /// The window rules, and the windows each matches.
    Rule(Plain),
    /// Starts a program, as apps are started.
    Spawn(SpawnCommand),
    /// Locks the screen.
    Lock(Plain),
    /// The input devices, or input as if from one.
    Input(InputCommand),
    /// Where the pointer is.
    Pointer(Plain),
    /// Brings the on-screen keyboard up or sends it down, or says whether
    /// it is up.
    OnScreenKeyboard(OverviewCommand),
    /// The version of this command and of the compositor running.
    Version(Plain),
    /// Ends the session.
    Quit(QuitCommand),
    /// Sends words to the compositor as they are, for scripts.
    Msg(MsgCommand),
    /// For writing applets: checks a folder, starts an instance's program
    /// again or shows its log, or runs one outside the bar.
    Applet(applet::AppletCommand),
    /// Completes the command in a shell.
    Completions(completions::CompletionsCommand),
    /// The desktop's settings: listed, read, set, reset, restored or
    /// checked.
    Settings(settings::SettingsCommand),
    /// Waiting, and displays plugged in and out, for tests.
    #[command(hide = true)]
    Test(TestCommand),
}

#[derive(Debug, Args)]
struct Plain {
    #[command(flatten)]
    client: Client,
}

#[derive(Debug, Args)]
struct ColorCommand {
    #[command(flatten)]
    client: Client,
    /// How the color is written.
    #[arg(long, value_enum, default_value_t = Notation::Hex)]
    format: Notation,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum Notation {
    Hex,
    Rgb,
    Hsl,
    Hsv,
    Oklch,
    Cmyk,
}

const WINDOW: &str = "WINDOW";
const TARGETED: &str = "WINDOW is its ID, app:REGEX, title:REGEX or pid:N; the focused one when \
                        left out.";

#[derive(Debug, Args)]
struct WindowCommand {
    #[command(flatten)]
    client: Client,
    /// Only the windows of an ID, app:REGEX, title:REGEX or pid:N.
    #[arg(value_name = "MATCH", value_parser = window_match, add = ArgValueCandidates::new(completions::windows))]
    matching: Option<String>,
    #[command(subcommand)]
    verb: Option<WindowVerb>,
}

#[derive(Debug, Subcommand)]
enum WindowVerb {
    /// The focused window.
    Focused,
    /// The window clicked next; Escape or another button gives up.
    Pick,
    /// Gives it the keyboard, raising it.
    Focus(Targeted),
    /// Asks it to close.
    Close(Targeted),
    /// Maximizes it, or puts it back.
    Maximize(Switched),
    /// Minimizes it, or brings it back.
    Minimize(Switched),
    /// Makes it fill its display, or puts it back.
    Fullscreen(Switched),
    /// Keeps it over the windows that are not.
    Above(Switched),
    /// Shows it on every workspace.
    Sticky(Switched),
    /// Puts its top left corner at X, Y of the layout.
    #[command(
        allow_negative_numbers = true,
        override_usage = "meridian window move [OPTIONS] [WINDOW] <X> <Y>",
        after_help = TARGETED
    )]
    Move {
        #[arg(num_args = 2..=3, required = true, hide = true, add = ArgValueCandidates::new(completions::windows))]
        words: Vec<String>,
    },
    /// Makes its frame that large, titlebar included.
    #[command(
        override_usage = "meridian window resize [OPTIONS] [WINDOW] <WIDTH> <HEIGHT>",
        after_help = TARGETED
    )]
    Resize {
        #[arg(num_args = 2..=3, required = true, hide = true, add = ArgValueCandidates::new(completions::windows))]
        words: Vec<String>,
    },
    /// Takes it, with its dialogs, to a workspace of its display: a number
    /// from 1, next, prev, back, last or empty.
    #[command(allow_missing_positional = true)]
    Workspace {
        /// Its ID, app:REGEX, title:REGEX or pid:N; the focused one when
        /// left out.
        #[arg(value_name = WINDOW, add = ArgValueCandidates::new(completions::windows))]
        window: Option<String>,
        #[arg(add = ArgValueCandidates::new(completions::workspaces))]
        workspace: String,
    },
}

#[derive(Debug, Args)]
struct Targeted {
    /// Its ID, app:REGEX, title:REGEX or pid:N; the focused one when left
    /// out.
    #[arg(value_name = WINDOW, value_parser = window_match, add = ArgValueCandidates::new(completions::windows))]
    window: Option<String>,
}

#[derive(Debug, Args)]
struct Switched {
    /// Its ID, app:REGEX, title:REGEX or pid:N; the focused one when left
    /// out.
    #[arg(value_name = WINDOW, add = ArgValueCandidates::new(completions::windows))]
    window: Option<String>,
    /// on, off, or toggle when left out.
    #[arg(value_name = "on|off|toggle", value_parser = ["on", "off", "toggle"])]
    state: Option<String>,
}

#[derive(Debug, Args)]
struct WorkspaceCommand {
    #[command(flatten)]
    client: Client,
    #[command(subcommand)]
    verb: Option<WorkspaceVerb>,
}

#[derive(Debug, Subcommand)]
enum WorkspaceVerb {
    /// Shows a workspace on the display the pointer is on: a number from 1,
    /// next, prev, back (the one shown before), last or empty.
    Go {
        #[arg(add = ArgValueCandidates::new(completions::workspaces))]
        workspace: String,
        /// On this display instead.
        #[arg(long, value_name = "NAME", add = ArgValueCandidates::new(completions::outputs))]
        output: Option<String>,
    },
}

#[derive(Debug, Args)]
struct KeyboardLayoutCommand {
    #[command(flatten)]
    client: Client,
    /// next, prev, or a number from 1.
    #[arg(value_name = "next|prev|NUMBER", add = ArgValueCandidates::new(completions::keyboard_layouts))]
    switch: Option<String>,
}

#[derive(Debug, Args)]
struct StyleCommand {
    #[command(flatten)]
    client: Client,
    /// light, dark or toggle to go to a style; or what to list or pick among.
    #[arg(value_parser = ["light", "dark", "toggle", "gtk", "icon", "cursor", "accent", "wallpaper", "sound"])]
    what: Option<String>,
    /// What to pick; a wallpaper can be an image file too.
    name: Option<String>,
    /// Only for the light style: a cursor or a wallpaper.
    #[arg(long, requires = "name", conflicts_with = "dark")]
    light: bool,
    /// Only for the dark style: a cursor or a wallpaper.
    #[arg(long, requires = "name")]
    dark: bool,
    /// The size of the cursor, in pixels.
    #[arg(long, value_name = "PIXELS")]
    size: Option<u32>,
}

#[derive(Debug, Args)]
struct OverviewCommand {
    #[command(flatten)]
    client: Client,
    #[arg(value_name = "on|off|toggle", value_parser = ["on", "off", "toggle"])]
    state: Option<String>,
}

#[derive(Debug, Args)]
struct ScreenshotCommand {
    #[command(flatten)]
    client: Client,
    /// Only this display.
    #[arg(long, value_name = "NAME", group = "what", add = ArgValueCandidates::new(completions::outputs))]
    output: Option<String>,
    /// Only this window's frame, as it shows on its display.
    #[arg(long, value_name = "ID", group = "what", add = ArgValueCandidates::new(completions::windows))]
    window: Option<u32>,
    /// With --window: the window alone and whole, with its shadow, whatever
    /// covers it.
    #[arg(long, requires = "window")]
    alone: bool,
    /// The window at a point of the layout, alone, with its shadow.
    #[arg(long, value_names = ["X", "Y"], num_args = 2, allow_negative_numbers = true, group = "what")]
    window_at: Option<Vec<i32>>,
    /// The PNG to write.
    file: PathBuf,
}

const EVENTS: &str = "\
EVENT is a kind, or a kind and one of its changes:
  window          window:open, close, focus, title, state, workspace, frame
  workspace       how many there are on a display, or which is shown
  output          output:added, removed, changed
  keyboard-layout
  overview        opened or closed
  lock            locked or unlocked
  layer           layer:mapped, unmapped";

#[derive(Debug, Args)]
#[command(after_help = EVENTS)]
struct EventCommand {
    #[command(flatten)]
    client: Client,
    /// First everything there is, as events.
    #[arg(long)]
    state: bool,
    /// Only these; all when none are named.
    #[arg(value_name = "EVENT", value_parser = event_kind, add = ArgValueCandidates::new(completions::events))]
    kinds: Vec<String>,
}

#[derive(Debug, Args)]
struct InputCommand {
    #[command(flatten)]
    client: Client,
    #[command(subcommand)]
    device: Option<InputDevice>,
}

#[derive(Debug, Args)]
struct ActionCommand {
    #[command(flatten)]
    client: Client,
    /// An action and what it takes, as the list without one names them:
    /// tile left, switch-workspace next.
    #[arg(value_name = "ACTION", add = ArgValueCandidates::new(completions::actions))]
    words: Vec<String>,
}

#[derive(Debug, Args)]
struct SpawnCommand {
    #[command(flatten)]
    client: Client,
    /// The program and its arguments.
    #[arg(
        required = true,
        trailing_var_arg = true,
        allow_hyphen_values = true,
        value_hint = ValueHint::CommandWithArguments
    )]
    command: Vec<String>,
}

#[derive(Debug, Subcommand)]
enum InputDevice {
    /// The pointer: move X Y, move-by DX DY, scroll DX DY,
    /// button left|right|middle|CODE [press|release|click], swipe FINGERS DX DY,
    /// pinch FINGERS SCALE DEGREES, swipe-begin FINGERS, swipe-by DX DY,
    /// swipe-end, swipe-cancel, scroll-fingers DX DY, scroll-lifted.
    #[command(allow_negative_numbers = true)]
    Pointer {
        #[arg(required = true, value_name = "ACTION")]
        words: Vec<String>,
    },
    /// A finger on the touchscreen: down FINGER X Y, move FINGER X Y,
    /// up FINGER, cancel FINGER.
    Touch {
        #[arg(required = true, value_name = "ACTION")]
        words: Vec<String>,
    },
    /// A key by its keysym name, or a chain like ctrl+shift+s: the modifiers
    /// go down in order and up the other way. Tapped unless told.
    Key {
        #[arg(value_name = "KEYSYM|MOD+KEY")]
        keysym: String,
        #[arg(value_name = "press|release|tap")]
        action: Option<String>,
    },
    /// Text for what has the keyboard, whichever characters it has.
    Type {
        #[arg(required = true)]
        text: Vec<String>,
    },
}

#[derive(Debug, Args)]
struct QuitCommand {
    #[command(flatten)]
    client: Client,
    /// Without asking first.
    #[arg(short, long)]
    yes: bool,
}

#[derive(Debug, Args)]
struct MsgCommand {
    #[command(flatten)]
    client: Client,
    /// Several requests, split by semicolons, on one connection.
    #[arg(long, value_name = "REQUESTS", conflicts_with = "words")]
    batch: Option<String>,
    /// A request, as the commands have it: window focus 3.
    #[arg(
        required_unless_present = "batch",
        allow_hyphen_values = true,
        trailing_var_arg = true
    )]
    words: Vec<String>,
}

#[derive(Debug, Args)]
struct TestCommand {
    #[command(flatten)]
    client: Client,
    #[command(subcommand)]
    verb: TestVerb,
}

#[derive(Debug, Subcommand)]
enum TestVerb {
    /// window TEXT [MILLISECONDS]: until a window whose app id or title has
    /// TEXT is drawn; idle [MILLISECONDS]: until nothing is left to draw.
    Wait {
        #[arg(required = true, value_name = "window TEXT|idle")]
        words: Vec<String>,
    },
    /// Adds a display that is memory or a window, named NAME (as eDP-1 for
    /// one built in) or numbered. On a real session it is a virtual display
    /// with a clock of its own.
    Plug {
        name: Option<String>,
        /// Its size and refresh rate, as 1440x900@90.
        #[arg(requires = "name")]
        mode: Option<String>,
    },
    /// Takes a display away.
    Unplug {
        #[arg(add = ArgValueCandidates::new(completions::outputs))]
        name: String,
    },
    /// Adds a touchscreen, or takes it away.
    Touchscreen {
        #[arg(value_parser = ["plug", "unplug"])]
        change: String,
    },
    /// The views apps tell assistive technology of: app, role, name, place
    /// in the window and what can be done, a line each. Turns the session
    /// bus's accessibility on.
    Ui {
        /// Only those of the app of this name.
        app: Option<String>,
    },
    /// Does what the one view called NAME that can be acted on does.
    Activate {
        name: String,
        /// Only among those of the app of this name.
        app: Option<String>,
    },
}

fn version(client: &Client) -> ExitCode {
    let own = env!("CARGO_PKG_VERSION");
    let running = msg::query(client, &["version"])
        .and_then(|answer| answer["version"].as_str().map(str::to_owned));
    if client.json {
        println!(
            "{}",
            serde_json::json!({ "ok": true, "version": own, "compositor": running })
        );
        return ExitCode::SUCCESS;
    }
    println!("meridian {own}");
    match running {
        Some(running) if running == own => println!("compositor {running}"),
        Some(running) => {
            println!("compositor {running}");
            eprintln!(
                "meridian: the compositor running is another version; log in again to run this one"
            );
        }
        None => println!("no compositor running"),
    }
    ExitCode::SUCCESS
}

fn lift_client_options(arguments: &mut Vec<String>) {
    let mut lifted = Vec::new();
    loop {
        match arguments.first().map(String::as_str) {
            Some("-j" | "--json") => lifted.push(arguments.remove(0)),
            Some("--socket") if arguments.len() > 1 => {
                lifted.extend(arguments.drain(..2));
            }
            Some(option) if option.starts_with("--socket=") => lifted.push(arguments.remove(0)),
            _ => break,
        }
    }
    if !lifted.is_empty() && !arguments.is_empty() {
        arguments.splice(1..1, lifted);
    } else {
        arguments.extend(lifted);
    }
}

fn window_match(word: &str) -> Result<String, String> {
    let named = word.parse::<u32>().is_ok()
        || ["app:", "title:", "pid:"]
            .iter()
            .any(|kind| word.starts_with(kind));
    if named {
        Ok(word.to_owned())
    } else {
        Err("give an ID, app:REGEX, title:REGEX or pid:N".to_owned())
    }
}

fn event_kind(word: &str) -> Result<String, String> {
    let (kind, change) = word.split_once(':').unwrap_or((word, ""));
    let known = match kind {
        "window" => WindowChange::ALL.iter().any(|known| known.name() == change),
        "output" => ["added", "removed", "changed"].contains(&change),
        "layer" => ["mapped", "unmapped"].contains(&change),
        _ => false,
    };
    if EVENT_KINDS.contains(&kind) && (change.is_empty() || known) {
        Ok(word.to_owned())
    } else {
        Err(format!("there are {}", EVENT_KINDS.join(", ")))
    }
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
    meridian_malloc::share_arenas();
    CompleteEnv::with_factory(Cli::command)
        .completer("meridian")
        .complete();
    let mut arguments: Vec<String> = std::env::args().skip(1).collect();
    if arguments.first().map(String::as_str) == Some("--spawner") {
        log();
        return meridian::spawner::serve();
    }
    lift_client_options(&mut arguments);
    let cli = Cli::parse_from(std::iter::once("meridian".to_owned()).chain(arguments.clone()));
    let Some(command) = cli.command else {
        return compositor(cli.compositor);
    };
    // What is asked of the compositor goes as it was typed, which clap has
    // checked; what is the command's own is left out.
    let words = msg::words(&arguments);
    match command {
        Command::Output(command) => output::run(&command),
        Command::Completions(command) => completions::run(&command),
        Command::Settings(command) => settings::run(&command),
        Command::Applet(command) => applet::run(&command),
        Command::Msg(command) => {
            msg::raw(&command.client, command.batch.as_deref(), &command.words)
        }
        Command::Quit(command) => {
            if !command.yes && !msg::confirm("End the session?") {
                return ExitCode::from(1);
            }
            msg::ask(&command.client, &["quit".to_owned()])
        }
        Command::Screenshot(command) => {
            // Written by the compositor, which has a directory of its own.
            let file = std::path::absolute(&command.file).unwrap_or(command.file.clone());
            let mut words = words;
            words.pop();
            words.push(file.to_string_lossy().into_owned());
            msg::ask(&command.client, &words)
        }
        Command::Style(command) => {
            // Read by the compositor, which has a directory of its own.
            let file = command
                .name
                .as_deref()
                .filter(|name| Path::new(name).is_file())
                .and_then(|name| std::path::absolute(name).ok());
            let words: Vec<String> = words
                .into_iter()
                .map(|word| match &file {
                    Some(file) if Some(word.as_str()) == command.name.as_deref() => {
                        file.to_string_lossy().into_owned()
                    }
                    _ => word,
                })
                .collect();
            msg::ask(&command.client, &words)
        }
        Command::Event(command) => msg::follow(&command.client, &words),
        Command::Spawn(command) => {
            let words: Vec<String> = std::iter::once("spawn".to_owned())
                .chain(command.command)
                .collect();
            msg::ask(&command.client, &words)
        }
        Command::Color(ColorCommand { client, format }) => {
            let name = format
                .to_possible_value()
                .map(|value| value.get_name().to_owned());
            msg::ask_reworded(&client, &["color".to_owned()], |answer| {
                if let Some(written) = name.and_then(|name| answer["formats"].get(&name).cloned()) {
                    answer["color"] = written;
                }
            })
        }
        Command::Version(Plain { client }) => version(&client),
        Command::Test(TestCommand {
            client,
            verb: TestVerb::Ui { app },
        }) => access::list(&client, app.as_deref()),
        Command::Test(TestCommand {
            client,
            verb: TestVerb::Activate { name, app },
        }) => access::activate(&client, &name, app.as_deref()),
        Command::Window(WindowCommand { client, .. })
        | Command::Workspace(WorkspaceCommand { client, .. })
        | Command::Layer(Plain { client })
        | Command::KeyboardLayout(KeyboardLayoutCommand { client, .. })
        | Command::Overview(OverviewCommand { client, .. })
        | Command::Priority(Plain { client })
        | Command::Performance(Plain { client })
        | Command::GpuMemory(Plain { client })
        | Command::Gpu(Plain { client })
        | Command::Input(InputCommand { client, .. })
        | Command::Action(ActionCommand { client, .. })
        | Command::Shortcut(Plain { client })
        | Command::Rule(Plain { client })
        | Command::Lock(Plain { client })
        | Command::Pointer(Plain { client })
        | Command::OnScreenKeyboard(OverviewCommand { client, .. })
        | Command::Test(TestCommand { client, .. }) => msg::ask(&client, &words),
    }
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
    Wallpaper {
        primary: BACKDROP,
        secondary: BACKDROP,
        ..Wallpaper::default()
    }
}

fn system_keyboard_layout() -> Option<KeyboardLayout> {
    use gio::prelude::DBusProxyExt;
    let read = || -> Result<_, glib::Error> {
        let bus = gio::bus_get_sync(gio::BusType::System, gio::Cancellable::NONE)?;
        let proxy = gio::DBusProxy::new_sync(
            &bus,
            gio::DBusProxyFlags::DO_NOT_CONNECT_SIGNALS,
            None,
            Some("org.freedesktop.locale1"),
            "/org/freedesktop/locale1",
            "org.freedesktop.locale1",
            gio::Cancellable::NONE,
        )?;
        let property = |name| {
            proxy
                .cached_property(name)
                .and_then(|value| value.get::<String>())
                .unwrap_or_default()
        };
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

/// Names the desktop when what started the session did not, as a display
/// manager does from the session's entry, so that the defaults the settings
/// have for this desktop are the compositor's as well as its programs'.
#[expect(unsafe_code, reason = "the environment is changed under the process")]
fn name_desktop() {
    if std::env::var_os("XDG_CURRENT_DESKTOP").is_none_or(|desktop| desktop.is_empty()) {
        // SAFETY: called before the compositor starts any thread.
        unsafe { std::env::set_var("XDG_CURRENT_DESKTOP", "meridian") };
    }
}

fn compositor(cli: Compositor) -> ExitCode {
    log();
    meridian_i18n::init();
    let x11 = !cli.greeter && !cli.no_x11;
    if cli.no_x11 {
        forget_x11_display();
    }
    if cli.session {
        name_desktop();
    }
    let settings = match (cli.settings_keyfile, cli.schemas) {
        (Some(file), Some(schemas)) => {
            if !schemas.join("gschemas.compiled").exists() {
                eprintln!(
                    "meridian: no gschemas.compiled in {}: run glib-compile-schemas on it",
                    schemas.display()
                );
                return ExitCode::FAILURE;
            }
            SettingsSource::Keyfile {
                file,
                schemas,
                config: meridian_config::Store::desktop(),
            }
        }
        _ => SettingsSource::Session,
    };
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
        ends_with_startup: cli.greeter || cli.end_with_startup,
        settings,
        wallpaper: cli.greeter.then(login_wallpaper),
        // The login screen types in the system's layouts, being no one's.
        keyboard_layout: cli.greeter.then(system_keyboard_layout).flatten(),
        shortcuts: !cli.greeter,
        // Only on the seat, the keys being another compositor's or none.
        power_key: cli.greeter && backend == BackendKind::Tty,
        sets_depth: !cli.greeter,
        desktop_session: cli.session,
        accelerometer: cli.session || cli.greeter,
        phone_upright: cli.greeter,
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
        sounds: backend == BackendKind::Tty && cli.session,
        x11,
        // A headless run, as tests make, keeps nothing of the user's, and
        // the login screen has no user to keep anything for.
        window_sizes: (!cli.headless && !cli.greeter)
            .then(|| glib::user_state_dir().join("meridian").join("window-sizes")),
        screen_time: (!cli.headless && !cli.greeter)
            .then(|| glib::user_state_dir().join("meridian").join("screen-time")),
        pacing_log: std::env::var_os("MERIDIAN_PACING_LOG")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from),
        ..Config::default()
    };
    match meridian::run(&config) {
        Ok(status) if cli.end_with_startup => ExitCode::from(status),
        Ok(_) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("{error:#}");
            ExitCode::FAILURE
        }
    }
}
