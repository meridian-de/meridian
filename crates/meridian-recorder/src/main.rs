//! Records a display, part of one, or a window into an MP4 file until
//! standard input closes or a line comes on it: H.265 or H.264 encoded on
//! the GPU through Vulkan Video where it can, H.264 encoded on the CPU
//! through openh264 where it cannot.

mod capture;
mod convert;
mod cpu;
mod gpu;
mod mp4;
mod nal;
mod place;
mod record;
mod sound;
mod video;

use std::{path::PathBuf, process::ExitCode};

use clap::{Parser, ValueEnum};

use crate::{
    capture::Source,
    place::Area,
    record::{Options, record},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Quality {
    High,
    Standard,
}

#[derive(Debug, Parser)]
#[command(version, about)]
struct Cli {
    /// The display to record, by its connector name.
    #[arg(long, required_unless_present = "window", conflicts_with = "window")]
    output: Option<String>,
    /// The window to record, by its ext-foreign-toplevel-list identifier.
    #[arg(long)]
    window: Option<String>,
    /// Only this part of the display, in its pixels the right way up:
    /// X,Y,WIDTHxHEIGHT.
    #[arg(long, requires = "output", value_parser = parse_area)]
    area: Option<Area>,
    #[arg(long, value_enum, default_value_t = Quality::Standard)]
    quality: Quality,
    /// Most frames a second kept; the display's refresh rate keeps every
    /// frame it shows.
    #[arg(long, default_value_t = 60, value_parser = clap::value_parser!(u32).range(1..=240))]
    rate: u32,
    /// Encode on the CPU even where the GPU could.
    #[arg(long)]
    cpu: bool,
    /// Take in what the default output plays.
    #[arg(long)]
    system_sound: bool,
    /// Take in what the default input hears.
    #[arg(long)]
    microphone: bool,
    /// The MP4 file to write.
    path: PathBuf,
}

fn parse_area(text: &str) -> Result<Area, String> {
    let invalid = || format!("{text} is no X,Y,WIDTHxHEIGHT");
    let (x, rest) = text.split_once(',').ok_or_else(invalid)?;
    let (y, size) = rest.split_once(',').ok_or_else(invalid)?;
    let (width, height) = size.split_once('x').ok_or_else(invalid)?;
    let number = |word: &str| word.parse::<u32>().map(f64::from).map_err(|_| invalid());
    let area = Area {
        x: number(x)?,
        y: number(y)?,
        width: number(width)?,
        height: number(height)?,
    };
    if area.width < 2.0 || area.height < 2.0 {
        return Err(format!("{text} is too small to record"));
    }
    Ok(area)
}

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_writer(std::io::stderr)
        .init();
    let cli = Cli::parse();
    let source = match (cli.output, cli.window) {
        (Some(output), _) => Source::Output(output),
        (None, Some(window)) => Source::Window(window),
        (None, None) => unreachable!("clap asks for one"),
    };
    let options = Options {
        source,
        area: cli.area,
        quality: cli.quality,
        rate: cli.rate,
        cpu: cli.cpu,
        system_sound: cli.system_sound,
        microphone: cli.microphone,
        path: cli.path,
    };
    match record(options) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("{error}");
            ExitCode::FAILURE
        }
    }
}
