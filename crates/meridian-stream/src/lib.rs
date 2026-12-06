//! Sends a display to another machine and shows what comes from one.

pub mod uinput_device;
pub mod uinput_protocol;

mod arrivals;
mod at_pc;
mod connect;
mod display_brightness;
mod emulate;
mod encode;
mod frames;
mod hands;
mod levels;
mod lines;
mod net;
mod pads;
mod panel;
mod password;
mod picture_sending;
mod play;
mod pointer_look;
mod refinement;
mod serve;
mod sound;
mod window;

use std::{
    io::{self, BufRead},
    net::SocketAddr,
    os::unix::process::CommandExt,
    path::PathBuf,
    process::{Command as ProcessCommand, ExitCode},
    time::Duration,
};

use clap::{Args, Parser, Subcommand};
use wayland_client::protocol::wl_output::Transform;

const LIBEXECDIR: &str = match option_env!("LIBEXECDIR") {
    Some(directory) => directory,
    None => "/usr/libexec",
};

#[derive(Debug, thiserror::Error)]
enum StreamError {
    #[error(transparent)]
    Encode(#[from] encode::RunError),
    #[error(transparent)]
    Play(#[from] play::PlayError),
    #[error(transparent)]
    Serve(#[from] serve::ServeError),
    #[error(transparent)]
    Connect(#[from] connect::ConnectError),
    #[error(transparent)]
    Pair(#[from] net::pair::PairError),
    #[error(transparent)]
    Identity(#[from] net::identity::IdentityError),
    #[error("cannot talk on the network: {0}")]
    Socket(#[from] io::Error),
}

#[derive(Debug, Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Encodes a display as it is drawn, until standard input closes or a line
    /// comes on it, into a raw stream with how long each frame took.
    Encode(EncodeArgs),
    /// Plays a raw stream, fullscreen, a picture for each frame of the display.
    Play(PlayArgs),
    /// Waits for a paired device with the right password and sends it a display.
    Serve(ServeArgs),
    /// Connects to a paired computer and shows its display on a workspace of
    /// its own. The password comes from standard input.
    Connect(ConnectArgs),
    /// Shows a code for a device to pair with this computer by.
    PairShow(PairShowArgs),
    /// Pairs with a computer showing a code, read from standard input.
    PairEnter(PairEnterArgs),
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0} is not 0, 90, 180 or 270")]
pub(crate) struct TurnError(String);

pub(crate) fn turn_from(degrees: &str) -> Result<Transform, TurnError> {
    degrees
        .parse::<u16>()
        .ok()
        .and_then(turn_from_degrees)
        .ok_or_else(|| TurnError(degrees.to_owned()))
}

pub(crate) fn turn_from_degrees(degrees: u16) -> Option<Transform> {
    match degrees {
        0 => Some(Transform::Normal),
        90 => Some(Transform::_90),
        180 => Some(Transform::_180),
        270 => Some(Transform::_270),
        _ => None,
    }
}

pub(crate) fn degrees(turn: Transform) -> u16 {
    match turn {
        Transform::_90 => 90,
        Transform::_180 => 180,
        Transform::_270 => 270,
        _ => 0,
    }
}

#[derive(Debug, Args)]
pub(crate) struct EncodeArgs {
    /// The display to encode, by its name.
    #[arg(long)]
    pub output: String,
    /// Most frames a second it is encoded for.
    #[arg(long, default_value_t = 60, value_parser = clap::value_parser!(u32).range(1..=240))]
    pub rate: u32,
    /// How the panel it is for is turned, for it to be coded in that panel's
    /// rows.
    #[arg(long, default_value = "0", value_parser = turn_from)]
    pub turn: Transform,
    /// Where to write a line for each frame: how long its stages took.
    #[arg(long)]
    pub log: Option<PathBuf>,
    /// The raw stream to write.
    pub path: PathBuf,
}

#[derive(Debug, Args)]
struct PlayArgs {
    /// How the pictures are turned: as `encode --turn` turned them.
    #[arg(long, default_value = "0", value_parser = turn_from)]
    turn: Transform,
    /// Hands pictures over as RGB, as it does where the compositor takes no
    /// NV12.
    #[arg(long)]
    rgb: bool,
    /// Where to write a line for each picture: when it was fed, decoded and
    /// presented.
    #[arg(long)]
    log: Option<PathBuf>,
    /// The raw stream to play.
    path: PathBuf,
}

#[derive(Debug, Args)]
pub struct ServeArgs {
    /// The display to send, by its name. Without it, the whole session moves to
    /// a display made for the client that connects.
    #[arg(long)]
    pub output: Option<String>,
    /// The port to wait on.
    #[arg(long, default_value_t = net::PORT)]
    pub port: u16,
    /// Most pictures a second, instead of what the client asks.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=240))]
    pub rate: Option<u32>,
    /// Bits a second to start from, instead of what suits the size.
    #[arg(long)]
    pub bits: Option<u64>,
    /// Bits a second to send a picture's datagrams at, instead of what suits
    /// the rate.
    #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
    pub pace: Option<u64>,
    /// An address to knock on until it connects, for a computer behind
    /// something that keeps it from being reached.
    #[arg(long)]
    pub knock: Option<SocketAddr>,
    /// Hundredths of a percent of datagrams to throw away, to see what loss
    /// does.
    #[arg(long, default_value_t = 0)]
    pub lose_hundredths: u32,
    /// The PAM service that checks the password.
    #[arg(long)]
    pub pam_service: Option<String>,
    /// Where to write a line for each picture sent; one for each report
    /// heard from the client goes beside it, with `.reports` added.
    #[arg(long)]
    pub log: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub(crate) struct ConnectArgs {
    /// The computer's address. Without it, waits for the computer to knock.
    pub address: Option<String>,
    /// The port to listen on, where the computer knocks.
    #[arg(long, default_value_t = 0)]
    pub port: u16,
    /// How this panel is turned, for pictures to be coded in its rows, instead of
    /// what the compositor says.
    #[arg(long, value_parser = turn_from)]
    pub turn: Option<Transform>,
    /// Which of this machine's displays to show it on, by its name.
    #[arg(long)]
    pub on: Option<String>,
    /// The picture's size: auto, native, 3/4 or half of the panel's.
    #[arg(long, default_value = "auto", value_parser = meridian_paired::Size::parse)]
    pub size: meridian_paired::Size,
    /// Refreshes a second, in thousandths, instead of the panel's.
    #[arg(long)]
    pub millihertz: Option<u32>,
    /// How pictures are coded: auto, sharper or faster, of what the computer's
    /// encoder offers.
    #[arg(long, default_value = "auto", value_parser = meridian_paired::Quality::parse)]
    pub quality: meridian_paired::Quality,
    /// Says how it goes on standard output, a line for each thing, for what
    /// started it.
    #[arg(long)]
    pub status: bool,
    /// Hands pictures over as RGB, as it does where the compositor takes no
    /// NV12.
    #[arg(long)]
    pub rgb: bool,
    /// Where to write a line for each picture: how long after the frame was
    /// told it arrived, was decoded and shown.
    #[arg(long)]
    pub log: Option<PathBuf>,
}

#[derive(Debug, Args)]
struct PairShowArgs {
    /// The port to wait on.
    #[arg(long, default_value_t = net::PAIR_PORT)]
    port: u16,
    /// An address to knock on, as `serve --knock`.
    #[arg(long)]
    knock: Option<SocketAddr>,
}

#[derive(Debug, Args)]
struct PairEnterArgs {
    /// The computer's address. Without it, waits for the computer to knock.
    address: Option<String>,
    /// The port to listen on, where the computer knocks.
    #[arg(long, default_value_t = 0)]
    port: u16,
}

const PAIRING_PATIENCE: Duration = Duration::from_mins(2);

fn pair_show(args: &PairShowArgs) -> Result<(), StreamError> {
    let identity = net::identity::Identity::load()?;
    let socket = net::bind_udp(args.port, args.knock)?;
    let knock = args.knock.map(|to| net::peer_addr(&socket, to));
    let code = net::pair::new_code()?;
    println!("{}", code.as_str());
    let name = net::pair::with_client(&socket, &identity, &code, PAIRING_PATIENCE, knock)?;
    tracing::info!("paired with {name}");
    Ok(())
}

fn pair_enter(args: &PairEnterArgs) -> Result<(), StreamError> {
    let identity = net::identity::Identity::load()?;
    let (socket, pc) = if let Some(named) = &args.address {
        let pc = connect::address_of(named, net::PAIR_PORT)?;
        (net::bind_udp(args.port, Some(pc))?, pc)
    } else {
        let socket = net::bind_udp(args.port, None)?;
        let pc = connect::wait_for_knock(&socket, PAIRING_PATIENCE)?;
        (socket, pc)
    };
    let mut code = zeroize::Zeroizing::new(String::new());
    io::stdin().lock().read_line(&mut code)?;
    let reached_at = args.address.as_deref().unwrap_or_default();
    let host = if let Some(bracketed) = reached_at.strip_prefix('[') {
        bracketed
            .split_once(']')
            .map_or(reached_at, |(host, _)| host)
    } else if reached_at.parse::<std::net::IpAddr>().is_ok() {
        reached_at
    } else {
        reached_at
            .rsplit_once(':')
            .map_or(reached_at, |(host, _)| host)
    };
    let cleaned: String = code.split_whitespace().collect();
    let name = net::pair::with_pc(&socket, pc, host, &identity, &cleaned)?;
    tracing::info!("paired with {name}");
    Ok(())
}

fn init_logging() {
    password::keep_memory_private();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_writer(io::stderr)
        .init();
}

fn exec_serve_or_run(args: &ServeArgs) -> Result<(), StreamError> {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(pos) = raw_args.iter().position(|arg| arg == "serve")
        && let Some(helper) =
            meridian_desktop::system::find_binary("meridian-stream-serve", LIBEXECDIR)
    {
        let error = ProcessCommand::new(&helper)
            .args(&raw_args[pos + 1..])
            .exec();
        tracing::warn!(
            "could not exec {}: {error}; running in-process",
            helper.display()
        );
    }
    serve::run(args)?;
    Ok(())
}

fn dispatch(command: Command) -> Result<(), StreamError> {
    match command {
        Command::Encode(args) => encode::run(&args)?,
        Command::Play(args) => play::play(&args.path, args.turn, args.rgb, args.log.as_deref())?,
        Command::Serve(args) => exec_serve_or_run(&args)?,
        Command::Connect(args) => connect::run(&args)?,
        Command::PairShow(args) => pair_show(&args)?,
        Command::PairEnter(args) => pair_enter(&args)?,
    }
    Ok(())
}

/// Entry point for the unprivileged `meridian-stream` CLI binary.
pub fn run_cli() -> ExitCode {
    init_logging();
    match dispatch(Cli::parse().command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("{error}");
            ExitCode::FAILURE
        }
    }
}

/// Entry point for the privileged `libexec/meridian-stream-serve` binary.
pub fn run_serve(args: &ServeArgs) -> ExitCode {
    init_logging();
    match serve::run(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("{error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pace_of_no_bits_is_refused() {
        let serve = |pace: &str| Cli::try_parse_from(["meridian-stream", "serve", "--pace", pace]);
        assert!(serve("0").is_err());
        assert!(serve("1").is_ok());
    }
}
