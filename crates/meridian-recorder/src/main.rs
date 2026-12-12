//! Records a display, part of one, or a window into an MP4 file until
//! standard input closes or a line comes on it: H.265 or H.264 encoded on
//! the GPU through Vulkan Video where it can, H.264 encoded on the CPU
//! through openh264 where it cannot.

mod capture;
mod mp4;
mod record;
mod sound;

use std::{path::PathBuf, process::ExitCode};

use clap::{Parser, ValueEnum};

use meridian_media::place::Area;

use crate::{
    capture::Source,
    record::{Options, record},
};

/// A picture's quality, as the command line names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Quality {
    High,
    Standard,
}

impl From<Quality> for meridian_media::Quality {
    fn from(quality: Quality) -> Self {
        match quality {
            Quality::High => Self::High,
            Quality::Standard => Self::Standard,
        }
    }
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
    /// Recording quality (standard or high).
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

#[derive(Debug, thiserror::Error)]
enum AreaError {
    #[error("{0} is not in X,Y,WIDTHxHEIGHT format")]
    Format(String),
    #[error("{0} is too small to record")]
    TooSmall(String),
}

fn parse_area(text: &str) -> Result<Area, AreaError> {
    let invalid = || AreaError::Format(text.to_owned());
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
        return Err(AreaError::TooSmall(text.to_owned()));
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
        quality: cli.quality.into(),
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

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn quality_flag_is_documented_and_area_error_names_format() {
        let mut command = Cli::command();
        let help = command.render_help().to_string();
        assert!(
            help.contains("Recording quality"),
            "missing --quality description:\n{help}"
        );
        let error = parse_area("bad").expect_err("invalid area rejected");
        assert_eq!(error.to_string(), "bad is not in X,Y,WIDTHxHEIGHT format");
    }
}
