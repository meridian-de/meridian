//! How frames come along: how many a second change the picture, how far
//! apart they are, how long drawing one takes, and how long input waits to
//! reach the screen. Shown, when asked, in a panel at the top right of every
//! output.

use std::{
    collections::VecDeque,
    fmt::Write,
    time::{Duration, Instant},
};

use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::element::{Id, memory::MemoryRenderBuffer},
    },
    utils::{Logical, Size, Transform},
};

const SPAN: Duration = Duration::from_secs(1);
const REFRESH: Duration = Duration::from_millis(250);
/// Input no frame answered within this long is taken to have changed
/// nothing, preventing attribution to a later unrelated change.
const UNANSWERED: Duration = Duration::from_millis(150);
const FONT: &str = "Monospace 10";
/// Text inset in the panel, and the panel's room from the output's corner.
pub const PADDING: f64 = 10.0;
pub const MARGIN: f64 = 16.0;
pub const RADIUS: f64 = 10.0;
/// Premultiplied, as the overview's title pill.
pub const PANEL_COLOR: [f32; 4] = [0.0, 0.0, 0.0, 0.7];

#[derive(Debug, Default)]
pub struct Performance {
    pub shown: bool,
    /// The first input since a frame last changed the picture.
    input: Option<Instant>,
    frames: VecDeque<Frame>,
    pub panel: Option<Panel>,
    written: Option<Instant>,
}

#[derive(Debug, Clone, Copy)]
struct Frame {
    drawn: Instant,
    drawing: Duration,
    input: Option<Instant>,
    shown: Option<Instant>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Summary {
    frames: usize,
    apart: (Duration, Duration),
    drawing: (Duration, Duration),
    input: Option<(Duration, Duration)>,
}

/// The numbers as text, white, for the GPU to lay on a dark panel.
#[derive(Debug)]
pub struct Panel {
    pub text: MemoryRenderBuffer,
    pub size: Size<i32, Logical>,
    pub id: Id,
}

impl Performance {
    pub fn input_seen(&mut self, at: Instant) {
        self.input.get_or_insert(at);
    }

    /// A frame drawn from `started` to `ended`, which `changed` the picture
    /// or did not.
    pub fn drawn(&mut self, started: Instant, ended: Instant, changed: bool) {
        if !changed {
            return;
        }
        let input = self
            .input
            .take()
            .filter(|&input| ended.saturating_duration_since(input) <= UNANSWERED);
        self.frames.push_back(Frame {
            drawn: ended,
            drawing: ended.saturating_duration_since(started),
            input,
            shown: None,
        });
        while self
            .frames
            .front()
            .is_some_and(|frame| ended.saturating_duration_since(frame.drawn) > SPAN)
        {
            self.frames.pop_front();
        }
    }

    /// A display showed the last frame drawn.
    pub fn shown(&mut self, at: Instant) {
        if let Some(frame) = self.frames.back_mut().filter(|frame| frame.shown.is_none()) {
            frame.shown = Some(at);
        }
    }

    /// Writes the numbers down again, now and then, while shown.
    pub fn write(&mut self, now: Instant) {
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
        let text = describe(&self.summary(now));
        let id = self.panel.take().map_or_else(Id::new, |panel| panel.id);
        self.panel = Some(draw_panel(&text, id));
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
        let drawing: Vec<Duration> = frames.iter().map(|frame| frame.drawing).collect();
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
            drawing: spread(&drawing),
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

fn describe(summary: &Summary) -> String {
    let ms = |duration: Duration| duration.as_secs_f64() * 1000.0;
    let mut text = format!("{} fps", summary.frames);
    for (label, (average, most)) in [("frame", summary.apart), ("draw ", summary.drawing)] {
        let _ = write!(
            text,
            "\n{label} {:5.1} ms  max {:5.1}",
            ms(average),
            ms(most)
        );
    }
    match summary.input {
        Some((average, most)) => {
            let _ = write!(text, "\ninput {:5.1} ms  max {:5.1}", ms(average), ms(most));
        }
        None => text.push_str("\ninput     -"),
    }
    text
}

fn draw_panel(text: &str, id: Id) -> Panel {
    let measure =
        cairo::ImageSurface::create(cairo::Format::ARgb32, 1, 1).expect("a one pixel image");
    let context = cairo::Context::new(&measure).expect("a context on an image");
    let layout = pangocairo::functions::create_layout(&context);
    pangocairo::functions::context_set_resolution(&layout.context(), 96.0);
    layout.context_changed();
    layout.set_font_description(Some(&pangocairo::pango::FontDescription::from_string(FONT)));
    layout.set_text(text);
    let (width, height) = layout.pixel_size();
    let (width, height) = (width.max(1), height.max(1));
    let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, width, height)
        .expect("a panel-sized image");
    {
        let cr = cairo::Context::new(&surface).expect("a context on an image");
        pangocairo::functions::update_layout(&cr, &layout);
        cr.set_source_rgba(1.0, 1.0, 1.0, 1.0);
        pangocairo::functions::show_layout(&cr, &layout);
    }
    surface.flush();
    let data = surface.data().expect("the only reference to the image");
    Panel {
        text: MemoryRenderBuffer::from_slice(
            &data,
            Fourcc::Argb8888,
            (width, height),
            1,
            Transform::Normal,
            None,
        ),
        size: (width, height).into(),
        id,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn frames_that_change_nothing_do_not_count() {
        let start = Instant::now();
        let mut performance = Performance::default();
        for index in 0..10 {
            let at = start + 10 * index * MS;
            performance.drawn(at, at + 2 * MS, index % 2 == 0);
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
        performance.drawn(start + 5 * MS, start + 6 * MS, false);
        performance.drawn(start + 10 * MS, start + 12 * MS, true);
        performance.shown(start + 20 * MS);
        performance.input_seen(start + 30 * MS);
        performance.drawn(start + 34 * MS, start + 36 * MS, true);
        let summary = performance.summary(start + 40 * MS);
        assert_eq!(summary.input, Some((13 * MS, 20 * MS)));
    }

    #[test]
    fn input_nothing_answers_soon_is_let_go() {
        let start = Instant::now();
        let mut performance = Performance::default();
        performance.input_seen(start);
        performance.drawn(start + 250 * MS, start + 251 * MS, true);
        assert_eq!(performance.summary(start + 260 * MS).input, None);
    }

    #[test]
    fn only_the_last_second_counts() {
        let start = Instant::now();
        let mut performance = Performance::default();
        performance.drawn(start, start + MS, true);
        performance.drawn(start + 1500 * MS, start + 1501 * MS, true);
        assert_eq!(performance.summary(start + 1600 * MS).frames, 1);
    }
}
