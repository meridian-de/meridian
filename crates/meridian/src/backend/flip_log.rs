//! One line per flip on a console's displays, one per frame held back for
//! a game's next, one per pointer event a game hears, one per buffer a
//! surface commits and one per frame for what the GPU took over the work
//! it finished since, into the file the config names, to see how frames
//! are paced on the hardware and how input reaches them. Times are
//! milliseconds since the log was opened, but list, planes, draw and kms:
//! how long each part of a flip's drawing took, and the GPU's; lead: how
//! far ahead of its refresh the display's frames started; and hitch: how
//! much later than it could have been the frame was shown, with skipped,
//! the refreshes that went by without it.

use std::{
    fs::File,
    io::{LineWriter, Write},
    time::{Duration, Instant},
};

use tracing::warn;

pub struct FlipLog {
    file: LineWriter<File>,
    opened: Instant,
}

/// How the frame a display flipped to came to be.
pub struct Flip {
    /// When the frame it is in started.
    pub frame: Instant,
    /// When drawing it for this display started and ended.
    pub started: Instant,
    pub ended: Instant,
    /// When its elements were listed, its planes chosen and its drawing
    /// handed to the GPU, those last two for a frame drawn.
    pub listed: Instant,
    pub placed: Option<Instant>,
    pub submitted: Option<Instant>,
    /// The GPU timeline ticket of the frame drawn for this flip.
    pub ticket: Option<u64>,
    /// When what the card waited on to show it signaled, as far as the
    /// kernel says.
    pub fenced: Option<Instant>,
    /// The refresh it was drawn for; none under VRR.
    pub aimed: Option<Instant>,
    /// When a frame was first asked for since the display last took one,
    /// when the frame was due to start, and how far ahead of its refresh
    /// the display's frames started then.
    pub asked: Option<Instant>,
    pub due: Option<Instant>,
    pub lead: Option<Duration>,
    /// What of the lead was for the GPU to wait before it ran the frame.
    pub wait: Option<Duration>,
    /// How much later than it could have been it was shown, and the
    /// refreshes that went by without it, once it was and that is half a
    /// period or more.
    pub hitch: Option<(Duration, u32)>,
    /// When a commit carrying a hardware cursor update was made, either when
    /// released from a cursor hold or when submitted directly.
    pub moved: Option<Instant>,
    /// Why what changed in it waited for a later frame, if it did.
    pub held: Option<&'static str>,
    /// When the window covering the display last committed, if one does.
    pub committed: Option<Instant>,
    /// What changed since the frame before, while the log is kept.
    pub changes: Option<String>,
    /// A client's buffer was put on the display itself, not drawn on.
    pub direct: bool,
    /// It was shown at once, not at the refresh.
    pub torn: bool,
    /// The GPU drew it once clients' buffers taken before they were drawn
    /// were.
    pub unfinished: bool,
    /// What drawing it covered, while the log is kept.
    pub areas: Option<String>,
    /// The elements that drew the most of it, while the log is kept.
    pub largest: Option<String>,
    /// The elements shown, while the log is kept.
    pub drew: Option<String>,
}

impl Flip {
    pub fn new(now: Instant) -> Self {
        Self {
            frame: now,
            started: now,
            ended: now,
            listed: now,
            placed: None,
            submitted: None,
            ticket: None,
            fenced: None,
            aimed: None,
            asked: None,
            due: None,
            lead: None,
            wait: None,
            hitch: None,
            moved: None,
            held: None,
            committed: None,
            changes: None,
            direct: false,
            torn: false,
            unfinished: false,
            areas: None,
            largest: None,
            drew: None,
        }
    }
}

impl FlipLog {
    pub fn open(path: &std::path::Path) -> Option<Self> {
        File::create(path)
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
        let span =
            |from: Instant, to: Instant| to.saturating_duration_since(from).as_secs_f64() * 1000.0;
        let sequence = sequence.map_or_else(|| "-".to_owned(), |sequence| sequence.to_string());
        let at =
            |at: Option<Instant>| at.map_or_else(|| "-".to_owned(), |at| format!("{:.3}", ms(at)));
        let line = format!(
            "{output} shown={:.3} seq={sequence} frame={:.3} start={:.3} end={:.3} list={:.3} planes={} draw={} kms={:.3} fenced={} aimed={} due={} lead={} wait={} asked={} late={} hitch={:.3} skipped={} moved={} game={} held={} commit={} plane={} unfinished={} areas={} largest={} drew={} changed={}\n",
            ms(shown),
            ms(flip.frame),
            ms(flip.started),
            ms(flip.ended),
            span(flip.started, flip.listed),
            flip.placed.map_or_else(
                || "-".to_owned(),
                |placed| format!("{:.3}", span(flip.listed, placed))
            ),
            flip.placed.zip(flip.submitted).map_or_else(
                || "-".to_owned(),
                |(placed, submitted)| format!("{:.3}", span(placed, submitted))
            ),
            span(
                flip.submitted.or(flip.placed).unwrap_or(flip.listed),
                flip.ended
            ),
            at(flip.fenced),
            at(flip.aimed),
            at(flip.due),
            flip.lead.map_or_else(
                || "-".to_owned(),
                |lead| format!("{:.3}", lead.as_secs_f64() * 1000.0)
            ),
            flip.wait.map_or_else(
                || "-".to_owned(),
                |wait| format!("{:.3}", wait.as_secs_f64() * 1000.0)
            ),
            at(flip.asked),
            u8::from(late),
            flip.hitch
                .map_or(0.0, |(hitch, _)| hitch.as_secs_f64() * 1000.0),
            flip.hitch.map_or(0, |(_, skipped)| skipped),
            at(flip.moved),
            u8::from(game),
            flip.held.unwrap_or("-"),
            at(flip.committed),
            match (flip.direct, flip.torn) {
                (true, true) => "torn",
                (true, false) => "direct",
                (false, _) => "drawn",
            },
            u8::from(flip.unfinished),
            flip.areas.as_deref().unwrap_or("-"),
            flip.largest.as_deref().unwrap_or("-"),
            flip.drew.as_deref().unwrap_or("-"),
            flip.changes.as_deref().unwrap_or("-"),
        );
        self.file.write_all(line.as_bytes())
    }

    pub fn event(&mut self, kind: &str, what: std::fmt::Arguments<'_>) -> std::io::Result<()> {
        let at = self.opened.elapsed().as_secs_f64() * 1000.0;
        self.file
            .write_all(format!("{kind} at={at:.3} {what}\n").as_bytes())
    }

    pub fn hold(
        &mut self,
        output: &str,
        at: Instant,
        reason: &str,
        due: Instant,
        committed: Option<Instant>,
        changes: &str,
    ) -> std::io::Result<()> {
        let ms = |at: Instant| at.saturating_duration_since(self.opened).as_secs_f64() * 1000.0;
        let committed = committed.map_or_else(|| "-".to_owned(), |at| format!("{:.3}", ms(at)));
        let line = format!(
            "{output} hold at={:.3} reason={reason} due={:.3} commit={committed} changed={changes}\n",
            ms(at),
            ms(due),
        );
        self.file.write_all(line.as_bytes())
    }
}
