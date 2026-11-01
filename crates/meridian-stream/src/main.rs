//! Sends a display to another machine and shows what comes from one. So far:
//! encodes a display that is only memory as it is drawn, and plays what was
//! written of that.

mod decode;
mod encode;
mod frames;
mod play;
mod window;

use std::{io, path::PathBuf, process::ExitCode};

use clap::{Args, Parser, Subcommand};
use wayland_client::protocol::wl_output::Transform;

#[derive(Debug, thiserror::Error)]
enum StreamError {
    #[error(transparent)]
    Encode(#[from] encode::RunError),
    #[error(transparent)]
    Play(#[from] play::PlayError),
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
}

fn turn_from(degrees: &str) -> Result<Transform, String> {
    match degrees {
        "0" => Ok(Transform::Normal),
        "90" => Ok(Transform::_90),
        "180" => Ok(Transform::_180),
        "270" => Ok(Transform::_270),
        other => Err(format!("{other} is not 0, 90, 180 or 270")),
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

fn run(command: Command) -> Result<(), StreamError> {
    match command {
        Command::Encode(args) => encode::run(&args)?,
        Command::Play(args) => play::play(&args.path, args.turn, args.rgb, args.log.as_deref())?,
    }
    Ok(())
}

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_writer(io::stderr)
        .init();
    match run(Cli::parse().command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("{error}");
            ExitCode::FAILURE
        }
    }
}
