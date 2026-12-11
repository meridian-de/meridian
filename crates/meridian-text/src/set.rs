use std::ops::Range;

use parley::{FontData, Layout, Line, PositionedLayoutItem};

use crate::elide::ELLIPSIS;

/// Glyphs of one face at one size, at a point in its variation space.
#[derive(Debug, Clone)]
pub struct Run {
    pub font: FontData,
    /// The face's variation coordinates, normalized, as 2.14 fixed.
    pub coords: Vec<i16>,
    /// In logical pixels.
    pub size: f32,
    /// Synthetic oblique slant in degrees, positive leaning right.
    pub skew: f32,
    /// Synthetic bold outline thickening.
    pub embolden: bool,
    /// Line bounds in logical pixels from the top of the text.
    pub top: f32,
    pub bottom: f32,
    pub glyphs: Vec<Glyph>,
}

/// A glyph and where its pen is, its baseline down from the top of the
/// text, in logical pixels, with the byte range of its cluster in the text.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Glyph {
    pub id: u32,
    pub x: f32,
    pub y: f32,
    pub start: usize,
    pub end: usize,
}

impl Glyph {
    #[must_use]
    pub const fn text(&self) -> Range<usize> {
        self.start..self.end
    }
}

/// Text set: how much room it takes, in logical pixels, its glyphs, and
/// where each cluster of them is.
#[derive(Debug, Clone, Default)]
pub struct Set {
    pub width: f32,
    pub height: f32,
    pub runs: Vec<Run>,
    pub spots: Vec<Spot>,
}

/// Where a cluster of glyphs is drawn, in logical pixels from the top left
/// of the text, and the bytes of the text set it stands for: none, at the
/// cut, for an ellipsis put in. Its underline is where its font has one.
#[derive(Debug, Clone, PartialEq)]
pub struct Spot {
    pub text: Range<usize>,
    pub left: f32,
    pub right: f32,
    pub top: f32,
    pub bottom: f32,
    pub underline: f32,
    pub underline_size: f32,
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum Kept {
    Whole,
    Start(usize),
    Ends(usize, usize),
}

impl Kept {
    pub(crate) fn of(self, range: Range<usize>, at: usize) -> Range<usize> {
        let line = match self {
            Self::Whole => range,
            Self::Start(kept) if range.start >= kept => kept..kept,
            Self::Start(kept) => range.start..range.end.min(kept),
            Self::Ends(start, _) if range.start < start => range.start..range.end.min(start),
            Self::Ends(start, _) if range.start < start + ELLIPSIS.len() => start..start,
            Self::Ends(start, end) => {
                let after = start + ELLIPSIS.len();
                (end + (range.start - after))..(end + range.end.saturating_sub(after))
            }
        };
        at + line.start..at + line.end
    }
}

impl Set {
    pub(crate) fn add(&mut self, laid: &Layout<()>, kept: Kept, at: usize) {
        self.width = self.width.max(laid.width());
        self.runs(laid.lines(), kept, at);
        self.height += laid.height();
    }

    pub(crate) fn add_lines<'a>(
        &mut self,
        lines: impl Iterator<Item = Line<'a, ()>> + Clone,
        at: usize,
    ) {
        for line in lines.clone() {
            let metrics = line.metrics();
            self.width = self.width.max(metrics.advance - metrics.hanging_advance);
        }
        self.runs(lines.clone(), Kept::Whole, at);
        self.height += lines
            .last()
            .map_or(0.0, |line| line.metrics().block_max_coord);
    }

    fn runs<'a>(&mut self, lines: impl Iterator<Item = Line<'a, ()>>, kept: Kept, at: usize) {
        let top = self.height;
        for line in lines {
            let metrics = line.metrics();
            let line_top = top + metrics.block_min_coord;
            let line_bottom = top + metrics.block_max_coord;
            let mut current_run: Option<usize> = None;
            let mut glyph_ranges: Vec<Range<usize>> = Vec::new();
            let mut range_cursor = 0_usize;
            for item in line.items() {
                let PositionedLayoutItem::GlyphRun(glyphs) = item else {
                    continue;
                };
                let run = glyphs.run();
                let font_metrics = run.font_metrics();
                if current_run != Some(run.index()) {
                    current_run = Some(run.index());
                    glyph_ranges.clear();
                    range_cursor = 0;
                    let mut x = glyphs.offset();
                    for cluster in run.visual_clusters() {
                        let right = x + cluster.advance();
                        let range = kept.of(cluster.text_range(), at);
                        self.spots.push(Spot {
                            text: range.clone(),
                            left: x,
                            right,
                            top: line_top,
                            bottom: line_bottom,
                            underline: top + glyphs.baseline() - font_metrics.underline_offset,
                            underline_size: font_metrics.underline_size,
                        });
                        for _ in cluster.glyphs() {
                            glyph_ranges.push(range.clone());
                        }
                        x = right;
                    }
                }
                let positioned = glyphs
                    .positioned_glyphs()
                    .map(|glyph| {
                        let range = glyph_ranges.get(range_cursor).cloned().unwrap_or(at..at);
                        range_cursor += 1;
                        Glyph {
                            id: glyph.id,
                            x: glyph.x,
                            y: top + glyph.y,
                            start: range.start,
                            end: range.end,
                        }
                    })
                    .collect();
                let synthesis = run.synthesis();
                self.runs.push(Run {
                    font: run.font().clone(),
                    coords: run
                        .normalized_coords()
                        .iter()
                        .map(|coord| coord.to_bits())
                        .collect(),
                    size: run.font_size(),
                    skew: synthesis.skew().unwrap_or(0.0),
                    embolden: synthesis.embolden(),
                    top: line_top,
                    bottom: line_bottom,
                    glyphs: positioned,
                });
            }
        }
    }
}
