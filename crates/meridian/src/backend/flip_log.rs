//! One line per flip on a console's displays, into the file
//! `MERIDIAN_PACING_LOG` names, to see how frames are paced on the hardware.
//! Times are milliseconds since the log was opened.

use std::{
    fs::File,
    io::{LineWriter, Write},
    time::Instant,
};

use tracing::warn;

const VARIABLE: &str = "MERIDIAN_PACING_LOG";

pub struct FlipLog {
    file: LineWriter<File>,
    opened: Instant,
}

/// How the frame a display flipped to came to be.
#[derive(Clone, Copy)]
pub struct Flip {
    /// When the frame it is in started.
    pub frame: Instant,
    /// When drawing it for this display started and ended.
    pub started: Instant,
    pub ended: Instant,
    /// The refresh it was drawn for; none under VRR.
    pub aimed: Option<Instant>,
    /// Why what changed in it waited for a later frame, if it did.
    pub held: Option<&'static str>,
}

impl Flip {
    pub fn new(now: Instant) -> Self {
        Self {
            frame: now,
            started: now,
            ended: now,
            aimed: None,
            held: None,
        }
    }
}

impl FlipLog {
    pub fn from_env() -> Option<Self> {
        let path = std::env::var_os(VARIABLE).filter(|path| !path.is_empty())?;
        File::create(&path)
            .inspect_err(|error| warn!("no pacing log at {}: {error}", path.display()))
            .ok()
            .map(|file| Self {
                file: LineWriter::new(file),
                opened: Instant::now(),
            })
    }

    pub fn write(
        &mut self,
        output: &str,
        shown: Instant,
        sequence: Option<u32>,
        flip: &Flip,
        game: bool,
        late: bool,
    ) -> std::io::Result<()> {
        let ms = |at: Instant| at.saturating_duration_since(self.opened).as_secs_f64() * 1000.0;
        let sequence = sequence.map_or_else(|| "-".to_owned(), |sequence| sequence.to_string());
        let aimed = flip
            .aimed
            .map_or_else(|| "-".to_owned(), |aimed| format!("{:.3}", ms(aimed)));
        let line = format!(
            "{output} shown={:.3} seq={sequence} frame={:.3} start={:.3} end={:.3} aimed={aimed} late={} game={} held={}\n",
            ms(shown),
            ms(flip.frame),
            ms(flip.started),
            ms(flip.ended),
            u8::from(late),
            u8::from(game),
            flip.held.unwrap_or("-"),
        );
        self.file.write_all(line.as_bytes())
    }
}
