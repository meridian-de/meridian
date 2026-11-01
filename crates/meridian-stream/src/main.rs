//! Encodes a display that is only memory as it is drawn, until standard
//! input closes or a line comes on it: its frames are taken over
//! meridian-frames-v1 and written as a raw stream, with how long each took.

mod encode;
mod frames;

use std::{
    fs::File,
    io::{self, BufWriter, Write},
    os::{fd::AsFd, unix::fs::OpenOptionsExt},
    path::{Path, PathBuf},
    process::ExitCode,
    time::Instant,
};

use clap::Parser;

use crate::{
    encode::{EncodeError, Encoder, Took},
    frames::{Frame, FrameSource, FramesError},
};

#[derive(Debug, thiserror::Error)]
enum StreamError {
    #[error(transparent)]
    Frames(#[from] FramesError),
    #[error(transparent)]
    Encode(#[from] EncodeError),
    #[error("cannot write {0}: {1}")]
    Write(PathBuf, io::Error),
}

#[derive(Debug, Parser)]
#[command(version, about)]
struct Cli {
    /// The display to encode, by its name.
    #[arg(long)]
    output: String,
    /// Most frames a second it is encoded for.
    #[arg(long, default_value_t = 60, value_parser = clap::value_parser!(u32).range(1..=240))]
    rate: u32,
    /// Where to write a line for each frame: how long its stages took.
    #[arg(long)]
    log: Option<PathBuf>,
    /// The raw stream to write.
    path: PathBuf,
}

struct Written {
    stream: BufWriter<File>,
    stream_path: PathBuf,
    log: Option<(BufWriter<File>, PathBuf)>,
}

impl Written {
    fn open(path: &Path, log: Option<&Path>) -> Result<Self, StreamError> {
        let create = |path: &Path| {
            File::options()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(path)
                .map(BufWriter::new)
                .map_err(|error| StreamError::Write(path.to_owned(), error))
        };
        Ok(Self {
            stream: create(path)?,
            stream_path: path.to_owned(),
            log: log
                .map(|path| Ok::<_, StreamError>((create(path)?, path.to_owned())))
                .transpose()?,
        })
    }

    fn frame(&mut self, frame: &Frame, dropped: u32, took: &Took) -> Result<(), StreamError> {
        self.stream
            .write_all(&took.stream)
            .and_then(|()| self.stream.flush())
            .map_err(|error| StreamError::Write(self.stream_path.clone(), error))?;
        if let Some((log, path)) = &mut self.log {
            let ms = |at: Instant| at.saturating_duration_since(frame.told).as_secs_f64() * 1000.0;
            let fenced = took
                .fenced
                .map_or_else(|| "-".to_owned(), |at| format!("{:.3}", ms(at)));
            writeln!(
                log,
                "frame serial={} shown={:.3} fenced={fenced} converted={:.3} encoded={:.3} bytes={} key={} dropped={dropped}",
                frame.serial,
                frame.shown_after_told.as_secs_f64() * 1000.0,
                ms(took.converted),
                ms(took.encoded),
                took.stream.len(),
                u8::from(took.key),
            )
            .and_then(|()| log.flush())
            .map_err(|error| StreamError::Write(path.clone(), error))?;
        }
        Ok(())
    }
}

fn stream(cli: &Cli) -> Result<(), StreamError> {
    let mut source = FrameSource::open(&cli.output)?;
    let mut written = Written::open(&cli.path, cli.log.as_deref())?;
    let mut encoder: Option<Encoder> = None;
    let mut images_told = false;
    let stdin = io::stdin();
    loop {
        for event in source.take_events() {
            match event {
                frames::Event::Images => {
                    images_told = true;
                    encoder = Some(Encoder::new(source.device()?, source.images(), cli.rate)?);
                }
                frames::Event::Reset => encoder = None,
                frames::Event::Stopped if images_told => return Ok(()),
                frames::Event::Stopped => {
                    return Err(FramesError::Refused(cli.output.clone()).into());
                }
            }
        }
        let mut frames = source.take_frames();
        let newest = frames.pop();
        let dropped = u32::try_from(frames.len()).unwrap_or(u32::MAX);
        for older in frames {
            source.release(older.serial);
        }
        if let Some(mut frame) = newest {
            match &mut encoder {
                Some(encoder) => {
                    let serial = frame.serial;
                    let fence = frame.fence.take();
                    let took = encoder.encode(frame.image, fence, frame.shown, || {
                        source.release(serial);
                    })?;
                    written.frame(&frame, dropped, &took)?;
                }
                None => source.release(frame.serial),
            }
            continue;
        }
        // Either a line came, or it closed, which is all it is there for.
        if source.wait(stdin.as_fd())? {
            return Ok(());
        }
    }
}

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_writer(io::stderr)
        .init();
    match stream(&Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("{error}");
            ExitCode::FAILURE
        }
    }
}
