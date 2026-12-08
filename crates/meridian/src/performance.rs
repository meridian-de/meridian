//! How frames come along: how many a second change the picture, how far
//! apart they are drawn and shown, how many a display showed a refresh
//! late, how much later than they could have been they were shown and how
//! many refreshes went by without one, how long drawing one takes on the
//! CPU and on the GPU, and how long
//! input waits to reach the screen. Shown, when asked, on a card at the top right of every
//! output, under the zones layer surfaces keep, with how long the session
//! has run, what is open in it and what draws it.

use std::{
    cell::Cell,
    collections::VecDeque,
    fmt::Write,
    time::{Duration, Instant},
};

use meridian_text::Font;

use crate::{
    control::FrameNumbers,
    geometry::{Logical, Size},
    overview::{DARK_INK, WHITE_INK},
    render::shadow::SliceIds,
    scene::Id,
    typeset::{Text, Typesetter},
};

const SPAN: Duration = Duration::from_secs(1);
const REFRESH: Duration = Duration::from_millis(250);
/// Input no frame answered within this long is taken to have changed
/// nothing, preventing attribution to a later unrelated change.
const UNANSWERED: Duration = Duration::from_millis(150);
/// The draw most frames take is the longest once the one in this many that
/// took longer are left out.
const MOSTLY_OUT_OF: usize = 10;
/// Consecutive frames that must all take long before a cold start after an
/// idle span draws ahead without waiting for ten frames.
const RUN_FRAMES: usize = 3;
const FONT: Font = Font::MONOSPACE.size(10.0);
/// Text inset in the panel, and the panel's room from the usable area's
/// corner; inset and rounded as the control center.
pub const PADDING: f64 = 16.0;
pub const MARGIN: f64 = 16.0;
pub const RADIUS: f64 = 36.0;

#[derive(Debug, Clone, Copy)]
struct CachedDraws {
    valid_from: Instant,
    valid_until: Option<Instant>,
    draws: Draws,
}

#[derive(Debug, Default)]
pub struct Performance {
    pub shown: bool,
    /// The first input since a frame last changed the picture.
    input: Option<Instant>,
    frames: VecDeque<Frame>,
    pub panel: Option<Panel>,
    written: Option<Instant>,
    mostly: Option<Duration>,
    max_took: Option<Duration>,
    scratch: Vec<Duration>,
    cached_draws: Cell<Option<CachedDraws>>,
    non_monotonic_drawn: bool,
}

/// How long the frames that changed the picture over the last second took
/// to draw, the GPU's part with it. A frame is shown only once the GPU is
/// done too, which under load takes longer than the CPU.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Draws {
    /// The longest; none when none did.
    pub longest: Option<Duration>,
    /// The longest once the tenth that took longer are left out: what one
    /// frame long now and then does not change. None with fewer than ten.
    pub mostly: Option<Duration>,
    /// The shortest of the last few frames, once that many have been drawn
    /// within the span: catches a heavy run starting from idle without letting
    /// a one- or two-frame spike trigger drawing ahead.
    pub run: Option<Duration>,
    /// What most frames took the last time frames were drawn, however long
    /// ago: for a frame after a rest, which the second leaves none for.
    pub before: Option<Duration>,
    /// The longest the CPU took of it: how long drawing a frame keeps the
    /// loop from anything else.
    pub drawing: Option<Duration>,
}

#[derive(Debug, Clone, Copy)]
struct Frame {
    drawn: Instant,
    drawing: Duration,
    gpu: Option<Duration>,
    ticket: Option<u64>,
    input: Option<Instant>,
    shown: Option<Instant>,
    late: bool,
    hitch: Duration,
    skipped: u32,
}

impl Frame {
    fn took(&self) -> Duration {
        self.drawing + self.gpu.unwrap_or_default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Summary {
    frames: usize,
    apart: (Duration, Duration),
    flips: Option<(Duration, Duration)>,
    late: usize,
    hitch: Duration,
    skipped: u32,
    drawing: (Duration, Duration),
    gpu: Option<(Duration, Duration)>,
    input: Option<(Duration, Duration)>,
}

/// The session the numbers are of.
#[derive(Debug, Clone, PartialEq)]
pub struct Session {
    /// Which renderer draws it, on what GPU.
    pub renderer: String,
    pub up: Duration,
    pub windows: usize,
    pub clients: usize,
}

/// The numbers as text, in the style's ink, for the GPU to lay on a card.
#[derive(Debug)]
pub struct Panel {
    pub text: Text,
    /// Premultiplied.
    pub ink: [f32; 4],
    pub ids: PanelIds,
}

/// The elements of the card, kept as the numbers change.
#[derive(Debug, Clone)]
pub struct PanelIds {
    pub tint: Id,
    pub rim: Id,
    pub shadow: SliceIds,
}

impl PanelIds {
    fn new() -> Self {
        Self {
            tint: Id::new(),
            rim: Id::new(),
            shadow: std::array::from_fn(|_| Id::new()),
        }
    }
}

impl Panel {
    /// The card, its text inset.
    pub fn card_size(&self) -> Size<f64, Logical> {
        Size::from((
            self.text.size.w.ceil() + 2.0 * PADDING,
            self.text.size.h.ceil() + 2.0 * PADDING,
        ))
    }
}

impl Performance {
    pub fn input_seen(&mut self, at: Instant) {
        self.input.get_or_insert(at);
    }

    /// The GPU finished the run with timeline `ticket` in `time`: paired
    /// with the frame that submitted it so multiple runs finishing together
    /// do not double-count onto a single frame.
    pub fn gpu_run(&mut self, ticket: u64, time: Duration) {
        let index = self
            .frames
            .iter()
            .position(|frame| frame.ticket == Some(ticket))
            .or_else(|| {
                // An offscreen pass submitted just before a display frame
                // belongs to that frame, or to an unticketed backend's frame.
                self.frames.iter().position(|frame| {
                    frame.gpu.is_none() && frame.ticket.is_none_or(|frame_t| frame_t >= ticket)
                })
            });
        if let Some(index) = index {
            *self.frames[index].gpu.get_or_insert_default() += time;
            self.recompute_mostly();
        }
    }

    fn recompute_mostly(&mut self) {
        self.cached_draws.set(None);
        self.scratch.clear();
        self.scratch.extend(self.frames.iter().map(Frame::took));
        self.max_took = self.scratch.iter().copied().max();
        let left_out = self.scratch.len() / MOSTLY_OUT_OF;
        let span = (left_out > 0).then(|| {
            *self
                .scratch
                .select_nth_unstable_by(left_out, |a, b| b.cmp(a))
                .1
        });
        let recent = (self.frames.len() >= MOSTLY_OUT_OF).then(|| {
            let skip = self.frames.len() - MOSTLY_OUT_OF;
            let mut tail = [Duration::ZERO; MOSTLY_OUT_OF];
            for (slot, frame) in tail.iter_mut().zip(self.frames.iter().skip(skip)) {
                *slot = frame.took();
            }
            *tail.select_nth_unstable_by(1, |a, b| b.cmp(a)).1
        });
        self.mostly = span.zip(recent).map(|(a, b)| a.max(b));
    }

    /// A frame drawn from `started` to `ended`, which `changed` the picture
    /// or did not, recording the GPU timeline `ticket` of its display run.
    pub fn drawn(&mut self, started: Instant, ended: Instant, changed: bool, ticket: Option<u64>) {
        if !changed {
            return;
        }
        let input = self
            .input
            .take()
            .filter(|&input| ended.saturating_duration_since(input) <= UNANSWERED);
        if self.frames.back().is_some_and(|last| ended < last.drawn) {
            self.non_monotonic_drawn = true;
        }
        self.frames.push_back(Frame {
            drawn: ended,
            drawing: ended.saturating_duration_since(started),
            gpu: None,
            ticket,
            input,
            shown: None,
            late: false,
            hitch: Duration::ZERO,
            skipped: 0,
        });
        while self
            .frames
            .front()
            .is_some_and(|frame| ended.saturating_duration_since(frame.drawn) > SPAN)
        {
            self.frames.pop_front();
        }
        self.recompute_mostly();
    }

    /// A display showed the frame whose drawing for it ended at `drawn` at
    /// `at`, `late` when a refresh or more after the one it was drawn for,
    /// and with `hitch`, how much later than it could have been and the
    /// refreshes that went by without it, when that was half a period or
    /// more. The frame after it may have been drawn already.
    pub fn shown(
        &mut self,
        drawn: Instant,
        at: Instant,
        late: bool,
        hitch: Option<(Duration, u32)>,
    ) {
        if let Some(frame) = self
            .frames
            .iter_mut()
            .find(|frame| frame.drawn >= drawn)
            .filter(|frame| frame.shown.is_none())
        {
            frame.shown = Some(at);
            frame.late = late;
            (frame.hitch, frame.skipped) = hitch.unwrap_or_default();
        }
    }

    pub fn draws(&self, now: Instant) -> Draws {
        if let Some(cached) = self.cached_draws.get()
            && now >= cached.valid_from
            && cached.valid_until.is_none_or(|until| now <= until)
        {
            return cached.draws;
        }
        let mut longest: Option<Duration> = None;
        let mut drawing: Option<Duration> = None;
        let mut run_min: Option<Duration> = None;
        let mut completed_seen = 0usize;
        let mut oldest_in_span: Option<Instant> = None;
        for frame in self.frames.iter().rev() {
            let expired = now.saturating_duration_since(frame.drawn) > SPAN;
            if expired && !self.non_monotonic_drawn {
                break;
            }
            if expired {
                continue;
            }
            let took = frame.took();
            longest = Some(longest.map_or(took, |best| best.max(took)));
            drawing = Some(drawing.map_or(frame.drawing, |best| best.max(frame.drawing)));
            oldest_in_span =
                Some(oldest_in_span.map_or(frame.drawn, |oldest| oldest.min(frame.drawn)));
            if completed_seen < RUN_FRAMES && (frame.ticket.is_none() || frame.gpu.is_some()) {
                run_min = Some(run_min.map_or(took, |best| best.min(took)));
                completed_seen += 1;
            }
        }
        let draws = Draws {
            longest,
            mostly: self
                .mostly
                .zip(longest)
                .map(|(mostly, longest)| mostly.min(longest)),
            run: if completed_seen >= RUN_FRAMES {
                run_min
            } else {
                None
            },
            before: self.mostly.or(self.max_took),
            drawing,
        };
        let valid_until = oldest_in_span.and_then(|oldest| oldest.checked_add(SPAN));
        self.cached_draws.set(Some(CachedDraws {
            valid_from: now,
            valid_until,
            draws,
        }));
        draws
    }

    /// Writes the numbers down again, now and then, while shown, dark on a
    /// light style.
    pub fn write(
        &mut self,
        typesetter: &Typesetter,
        now: Instant,
        dark: bool,
        session: impl FnOnce() -> Session,
    ) {
        if !self.shown {
            self.panel = None;
            self.written = None;
            return;
        }
        if self
            .written
            .is_some_and(|written| now.saturating_duration_since(written) < REFRESH)
        {
            return;
        }
        self.written = Some(now);
        let text = describe(&self.summary(now), &session());
        let ids = self
            .panel
            .take()
            .map_or_else(PanelIds::new, |panel| panel.ids);
        let ink = if dark { WHITE_INK } else { DARK_INK };
        self.panel = Some(Panel {
            text: typesetter.set(&text, &FONT, None),
            ink,
            ids,
        });
    }

    /// The numbers over the last second.
    pub fn numbers(&self, now: Instant) -> FrameNumbers {
        let summary = self.summary(now);
        FrameNumbers {
            frames: summary.frames,
            drawing: summary.drawing,
            gpu: summary.gpu,
            input: summary.input,
            late: summary.late,
            hitch: summary.hitch,
            skipped: summary.skipped,
        }
    }

    fn summary(&self, now: Instant) -> Summary {
        let frames: Vec<&Frame> = self
            .frames
            .iter()
            .filter(|frame| now.saturating_duration_since(frame.drawn) <= SPAN)
            .collect();
        let apart: Vec<Duration> = frames
            .windows(2)
            .map(|pair| pair[1].drawn.saturating_duration_since(pair[0].drawn))
            .collect();
        let shown: Vec<Instant> = frames.iter().filter_map(|frame| frame.shown).collect();
        let flips: Vec<Duration> = shown
            .windows(2)
            .map(|pair| pair[1].saturating_duration_since(pair[0]))
            .collect();
        let drawing: Vec<Duration> = frames.iter().map(|frame| frame.drawing).collect();
        let gpu: Vec<Duration> = frames.iter().filter_map(|frame| frame.gpu).collect();
        let input: Vec<Duration> = frames
            .iter()
            .filter_map(|frame| {
                let at = frame.shown.unwrap_or(frame.drawn);
                Some(at.saturating_duration_since(frame.input?))
            })
            .collect();
        Summary {
            frames: frames.len(),
            apart: spread(&apart),
            flips: (!flips.is_empty()).then(|| spread(&flips)),
            late: frames.iter().filter(|frame| frame.late).count(),
            hitch: frames.iter().map(|frame| frame.hitch).sum(),
            skipped: frames.iter().map(|frame| frame.skipped).sum(),
            drawing: spread(&drawing),
            gpu: (!gpu.is_empty()).then(|| spread(&gpu)),
            input: (!input.is_empty()).then(|| spread(&input)),
        }
    }
}

fn spread(durations: &[Duration]) -> (Duration, Duration) {
    let count = u32::try_from(durations.len()).unwrap_or(u32::MAX).max(1);
    let total: Duration = durations.iter().sum();
    let most = durations.iter().max().copied().unwrap_or_default();
    (total / count, most)
}

fn describe(summary: &Summary, session: &Session) -> String {
    let ms = |duration: Duration| duration.as_secs_f64() * 1000.0;
    let mut text = format!("{} fps", summary.frames);
    let rows = [
        ("frame", Some(summary.apart)),
        ("shown", summary.flips),
        ("draw ", Some(summary.drawing)),
        ("gpu  ", summary.gpu),
        ("input", summary.input),
    ];
    for (label, spread) in rows {
        match spread {
            Some((average, most)) => {
                let _ = write!(
                    text,
                    "\n{label} {:5.1} ms  max {:5.1}",
                    ms(average),
                    ms(most)
                );
            }
            None => {
                let _ = write!(text, "\n{label}     -");
            }
        }
    }
    let _ = write!(text, "\nlate  {:5}", summary.late);
    let _ = write!(
        text,
        "\nhitch {:5.1} ms/s  skipped {}",
        ms(summary.hitch),
        summary.skipped
    );
    let up = session.up.as_secs();
    let _ = write!(
        text,
        "\n\nup    {}:{:02}:{:02}\nwindows {:3}\nclients {:3}\n{}",
        up / 3600,
        up / 60 % 60,
        up % 60,
        session.windows,
        session.clients,
        session.renderer
    );
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    fn session() -> Session {
        Session {
            renderer: "Vulkan\nA GPU".to_owned(),
            up: Duration::from_secs(3725),
            windows: 3,
            clients: 7,
        }
    }

    #[test]
    fn the_session_follows_the_numbers() {
        let start = Instant::now();
        let performance = Performance::default();
        let text = describe(&performance.summary(start), &session());
        assert!(
            text.ends_with("\n\nup    1:02:05\nwindows   3\nclients   7\nVulkan\nA GPU"),
            "{text}"
        );
    }

    #[test]
    fn frames_that_change_nothing_do_not_count() {
        let start = Instant::now();
        let mut performance = Performance::default();
        for index in 0..10 {
            let at = start + 10 * index * MS;
            performance.drawn(at, at + 2 * MS, index % 2 == 0, None);
        }
        let summary = performance.summary(start + 100 * MS);
        assert_eq!(summary.frames, 5);
        assert_eq!(summary.apart, (20 * MS, 20 * MS));
        assert_eq!(summary.drawing, (2 * MS, 2 * MS));
        assert_eq!(summary.input, None);
    }

    #[test]
    fn input_counts_until_the_display_shows_the_frame_answering_it() {
        let start = Instant::now();
        let mut performance = Performance::default();
        performance.input_seen(start);
        performance.input_seen(start + 3 * MS);
        performance.drawn(start + 5 * MS, start + 6 * MS, false, None);
        performance.drawn(start + 10 * MS, start + 12 * MS, true, None);
        performance.shown(start + 12 * MS, start + 20 * MS, false, None);
        performance.input_seen(start + 30 * MS);
        performance.drawn(start + 34 * MS, start + 36 * MS, true, None);
        let summary = performance.summary(start + 40 * MS);
        assert_eq!(summary.input, Some((13 * MS, 20 * MS)));
    }

    #[test]
    fn input_counts_until_its_frame_is_shown_with_the_next_drawn_already() {
        let start = Instant::now();
        let mut performance = Performance::default();
        performance.input_seen(start);
        performance.drawn(start + MS, start + 8 * MS, true, None);
        performance.drawn(start + 9 * MS, start + 16 * MS, true, None);
        performance.shown(start + 8 * MS, start + 18 * MS, false, None);
        let summary = performance.summary(start + 20 * MS);
        assert_eq!(summary.input, Some((18 * MS, 18 * MS)));
    }

    #[test]
    fn input_nothing_answers_soon_is_let_go() {
        let start = Instant::now();
        let mut performance = Performance::default();
        performance.input_seen(start);
        performance.drawn(start + 250 * MS, start + 251 * MS, true, None);
        assert_eq!(performance.summary(start + 260 * MS).input, None);
    }

    #[test]
    fn only_the_last_second_counts() {
        let start = Instant::now();
        let mut performance = Performance::default();
        performance.drawn(start, start + MS, true, None);
        performance.drawn(start + 1500 * MS, start + 1501 * MS, true, None);
        assert_eq!(performance.summary(start + 1600 * MS).frames, 1);
    }

    #[test]
    fn flips_count_where_the_display_says_when_it_showed() {
        let start = Instant::now();
        let mut performance = Performance::default();
        for (index, shown) in [(0, 7), (1, 21), (2, 28)] {
            let at = start + 7 * index * MS;
            performance.drawn(at, at + MS, true, None);
            let hitch = (shown == 21).then_some((7 * MS, 1));
            performance.shown(at + MS, start + shown * MS, shown == 21, hitch);
        }
        performance.drawn(start + 30 * MS, start + 31 * MS, true, None);
        let summary = performance.summary(start + 40 * MS);
        assert_eq!(
            summary.flips,
            Some((Duration::from_micros(10_500), 14 * MS))
        );
        assert_eq!(summary.late, 1);
        assert_eq!((summary.hitch, summary.skipped), (7 * MS, 1));
        let text = describe(&summary, &session());
        assert!(text.contains("shown  10.5 ms  max  14.0"), "{text}");
        assert!(text.contains("late      1"), "{text}");
        assert!(text.contains("hitch   7.0 ms/s  skipped 1"), "{text}");
    }

    #[test]
    fn gpu_time_pairs_with_the_frame_that_submitted_its_ticket() {
        let start = Instant::now();
        let mut performance = Performance::default();
        performance.drawn(start, start + MS, false, None);
        performance.drawn(start + 10 * MS, start + 11 * MS, true, Some(2));
        performance.gpu_run(1, 2 * MS);
        performance.gpu_run(2, MS);
        performance.drawn(start + 20 * MS, start + 21 * MS, true, Some(3));
        let summary = performance.summary(start + 30 * MS);
        assert_eq!(summary.gpu, Some((3 * MS, 3 * MS)));
        assert!(describe(&summary, &session()).contains("gpu     3.0 ms  max   3.0"));
    }

    #[test]
    fn without_flips_the_row_says_so() {
        let start = Instant::now();
        let mut performance = Performance::default();
        performance.drawn(start, start + 3 * MS, true, None);
        performance.drawn(start + 10 * MS, start + 12 * MS, true, None);
        let summary = performance.summary(start + 20 * MS);
        assert_eq!(summary.flips, None);
        assert!(describe(&summary, &session()).contains("shown     -"));
        assert_eq!(performance.draws(start + 20 * MS).longest, Some(3 * MS));
        assert_eq!(performance.draws(start + 1005 * MS).longest, Some(2 * MS));
        assert_eq!(performance.draws(start + 1100 * MS).longest, None);
    }

    #[test]
    fn after_a_rest_the_draws_before_it_are_still_told() {
        let start = Instant::now();
        let mut performance = Performance::default();
        assert_eq!(performance.draws(start).before, None);
        performance.drawn(start, start + 3 * MS, true, None);
        performance.drawn(start + 10 * MS, start + 12 * MS, true, None);
        let rested = performance.draws(start + 5000 * MS);
        assert_eq!((rested.longest, rested.before), (None, Some(3 * MS)));
        // With ten or more, what most of them took.
        for index in 0..10 {
            let at = start + 6000 * MS + 11 * MS * index;
            performance.drawn(at, at + if index == 0 { 9 } else { 4 } * MS, true, None);
        }
        assert_eq!(performance.draws(start + 9000 * MS).before, Some(4 * MS));
    }

    #[test]
    fn the_longest_draw_counts_the_gpu_with_the_cpu() {
        let start = Instant::now();
        let mut performance = Performance::default();
        performance.drawn(start, start + 2 * MS, true, Some(1));
        performance.drawn(start + 10 * MS, start + 11 * MS, true, Some(2));
        performance.gpu_run(2, 3 * MS);
        assert_eq!(performance.draws(start + 20 * MS).longest, Some(4 * MS));
    }

    #[test]
    fn most_draws_leave_out_the_tenth_that_took_longest() {
        let start = Instant::now();
        let mut performance = Performance::default();
        let took = [20].into_iter().chain([5; 9]).chain([9; 9]);
        let mut seen = Vec::new();
        for (index, took) in (0..).zip(took) {
            let at = start + 11 * MS * index;
            performance.drawn(at, at + MS * took, true, None);
            seen.push(performance.draws(at + MS * took));
        }
        assert_eq!(seen[8].mostly, None, "fewer than ten");
        assert_eq!(
            (seen[9].longest, seen[9].mostly),
            (Some(20 * MS), Some(5 * MS))
        );
        assert_eq!(seen[18].mostly, Some(9 * MS));
    }

    #[test]
    fn gpu_runs_finishing_together_do_not_double_count_onto_one_frame() {
        let start = Instant::now();
        let mut performance = Performance::default();
        performance.drawn(start, start + MS, true, Some(10));
        performance.drawn(start + 8 * MS, start + 9 * MS, true, Some(11));
        performance.gpu_run(10, 3 * MS);
        performance.gpu_run(11, 4 * MS);
        assert_eq!(performance.draws(start + 15 * MS).longest, Some(5 * MS));
    }

    #[test]
    fn mostly_reacts_to_a_heavier_run_after_many_light_frames() {
        let start = Instant::now();
        let mut performance = Performance::default();
        for index in 0..40 {
            let at = start + 8 * MS * index;
            performance.drawn(at, at + 2 * MS, true, None);
        }
        assert_eq!(performance.draws(start + 320 * MS).mostly, Some(2 * MS));
        // A single spike is still ignored, while two heavy frames in a row
        // raise `mostly` immediately instead of being masked by the 40 light ones.
        performance.drawn(start + 330 * MS, start + 338 * MS, true, None);
        assert_eq!(performance.draws(start + 338 * MS).mostly, Some(2 * MS));
        performance.drawn(start + 340 * MS, start + 347 * MS, true, None);
        assert_eq!(performance.draws(start + 347 * MS).mostly, Some(7 * MS));
    }

    #[test]
    fn run_catches_three_heavy_frames_from_idle_without_reacting_to_one_spike() {
        let start = Instant::now();
        let mut performance = Performance::default();
        performance.drawn(start, start + 2 * MS, true, Some(1));
        performance.gpu_run(1, 12 * MS);
        assert_eq!(performance.draws(start + 14 * MS).run, None);
        performance.drawn(start + 16 * MS, start + 18 * MS, true, Some(2));
        performance.gpu_run(2, 7 * MS);
        assert_eq!(performance.draws(start + 25 * MS).run, None);
        performance.drawn(start + 32 * MS, start + 34 * MS, true, Some(3));
        performance.gpu_run(3, 7 * MS);
        assert_eq!(performance.draws(start + 41 * MS).run, Some(9 * MS));
        // An in-flight ticketed frame whose GPU timestamp has not arrived yet
        // must not drag `run` down to its CPU-only time.
        performance.drawn(start + 42 * MS, start + 44 * MS, true, Some(4));
        assert_eq!(performance.draws(start + 44 * MS).run, Some(9 * MS));
        // Once that frame completes lightly, `run` drops.
        performance.gpu_run(4, MS);
        assert_eq!(performance.draws(start + 45 * MS).run, Some(3 * MS));
    }

    #[test]
    fn draws_cache_hits_within_span_and_invalidates_on_expiry_and_mutations() {
        let start = Instant::now();
        let mut performance = Performance::default();
        let first_end = start + 5 * MS;
        performance.drawn(start, first_end, true, None);
        performance.drawn(start + 20 * MS, start + 22 * MS, true, Some(1));

        let initial = performance.draws(start + 100 * MS);
        assert_eq!(
            (
                initial.longest,
                initial.drawing,
                initial.before,
                initial.run
            ),
            (Some(5 * MS), Some(5 * MS), Some(5 * MS), None)
        );
        let cached = performance
            .cached_draws
            .get()
            .expect("draws populates cache");
        assert_eq!(cached.valid_until, Some(first_end + SPAN));

        assert_eq!(performance.draws(first_end + SPAN), initial);
        assert_eq!(
            performance
                .cached_draws
                .get()
                .expect("cache retained on hit")
                .valid_from,
            start + 100 * MS
        );

        let after_expiry = performance.draws(first_end + SPAN + Duration::from_nanos(1));
        assert_eq!(
            (
                after_expiry.longest,
                after_expiry.drawing,
                after_expiry.before
            ),
            (Some(2 * MS), Some(2 * MS), Some(5 * MS))
        );

        let earlier = performance.draws(start + 50 * MS);
        assert_eq!(earlier, initial);

        performance.gpu_run(1, 6 * MS);
        assert!(performance.cached_draws.get().is_none());
        let after_gpu = performance.draws(start + 50 * MS);
        assert_eq!(
            (after_gpu.longest, after_gpu.drawing, after_gpu.before),
            (Some(8 * MS), Some(5 * MS), Some(8 * MS))
        );

        performance.drawn(start + 60 * MS, start + 70 * MS, true, None);
        assert!(performance.cached_draws.get().is_none());
        let after_drawn = performance.draws(start + 70 * MS);
        assert_eq!(
            (after_drawn.longest, after_drawn.drawing, after_drawn.before),
            (Some(10 * MS), Some(10 * MS), Some(10 * MS))
        );

        let idle = performance.draws(start + 5000 * MS);
        assert_eq!(
            (
                idle.longest,
                idle.drawing,
                idle.run,
                idle.mostly,
                idle.before
            ),
            (None, None, None, None, Some(10 * MS))
        );
        assert_eq!(
            performance
                .cached_draws
                .get()
                .expect("idle draws cached")
                .valid_until,
            None
        );
        assert_eq!(performance.draws(start + 9000 * MS), idle);
    }

    #[test]
    fn draws_single_pass_handles_pending_tickets_and_run_window_edges() {
        let start = Instant::now();
        let mut performance = Performance::default();

        performance.drawn(start, start + 10 * MS, true, None);
        performance.drawn(start + 15 * MS, start + 17 * MS, true, Some(1));
        performance.drawn(start + 30 * MS, start + 36 * MS, true, Some(2));
        performance.gpu_run(2, 2 * MS);
        performance.drawn(start + 45 * MS, start + 57 * MS, true, Some(3));

        let two_done = performance.draws(start + 60 * MS);
        assert_eq!(two_done.run, None);
        assert_eq!(two_done.longest, Some(12 * MS));
        assert_eq!(two_done.drawing, Some(12 * MS));

        performance.drawn(start + 65 * MS, start + 70 * MS, true, Some(4));
        performance.gpu_run(4, 4 * MS);
        let three_done = performance.draws(start + 80 * MS);
        assert_eq!(three_done.run, Some(8 * MS));

        performance.drawn(start + 85 * MS, start + 90 * MS, true, Some(5));
        let with_trailing_pending = performance.draws(start + 95 * MS);
        assert_eq!(with_trailing_pending.run, Some(8 * MS));

        performance.drawn(start + 100 * MS, start + 103 * MS, true, None);
        let four_done = performance.draws(start + 110 * MS);
        assert_eq!(four_done.run, Some(3 * MS));

        // Dropping the oldest completed frame below RUN_FRAMES clears `run`.
        let mut three_only = Performance::default();
        let oldest_end = start + 4 * MS;
        three_only.drawn(start, oldest_end, true, None);
        three_only.drawn(start + 20 * MS, start + 26 * MS, true, None);
        three_only.drawn(start + 40 * MS, start + 45 * MS, true, None);
        assert_eq!(three_only.draws(oldest_end + SPAN).run, Some(4 * MS));
        assert_eq!(
            three_only
                .draws(oldest_end + SPAN + Duration::from_nanos(1))
                .run,
            None
        );

        // Non-monotonic `ended` timestamps still retain in-span frames at boundary probes.
        let mut out_of_order = Performance::default();
        out_of_order.drawn(start, start + 20 * MS, true, None);
        out_of_order.drawn(start + 11 * MS, start + 16 * MS, true, None);
        assert_eq!(out_of_order.draws(start + 1017 * MS).longest, Some(20 * MS));
    }
}
