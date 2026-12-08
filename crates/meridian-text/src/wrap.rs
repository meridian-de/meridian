use std::ops::Range;

use parley::{Alignment, AlignmentOptions, Layout, Line};

use crate::{Font, Set, StyleSpan, Typesetter, set::Kept};

/// Where each line of wrapped text goes along the widest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Justify {
    #[default]
    Start,
    Centre,
}

/// Where wrapped text breaks its lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Breaks {
    /// Between words, and inside a word wider than its line.
    #[default]
    Anywhere,
    /// Only between words, a word wider than its line cut short there with
    /// an ellipsis, as a title is.
    BetweenWords,
}

// Minimum characters kept on the trailing line of a mid-word emergency wrap
// when pulling the break back still fits within the line width, preventing
// single-character orphans and split filename extensions.
const MIN_BROKEN_TAIL: usize = 3;

type RebalancedSplit = (Range<usize>, usize, usize);

type Prelaid = (Layout<()>, Option<RebalancedSplit>);

enum Rebalance {
    Cached(Option<RebalancedSplit>),
    Compute,
}

struct Wrapping<'a> {
    font: &'a Font,
    width: f32,
    align_width: f32,
    justify: Justify,
    breaks: Breaks,
    in_middle: bool,
}

impl Typesetter {
    /// `text` in `font`, its lines wrapped to `width` where `breaks` lets
    /// them break, each put along the widest as `justify` says: at most
    /// `lines` of them, the last cut short with an ellipsis when text is
    /// left over.
    pub fn wrapped(
        &mut self,
        text: &str,
        font: &Font,
        width: f32,
        lines: Option<usize>,
        laid: (Justify, Breaks),
    ) -> Set {
        self.wrap(text, font, width, lines, laid, false)
    }

    /// `text` wrapped as [`Typesetter::wrapped`] wraps it, but with text
    /// left over the last line takes the rest of its paragraph, cut in its
    /// middle, as a file's name keeps its extension.
    pub fn wrapped_cut_in_middle(
        &mut self,
        text: &str,
        font: &Font,
        width: f32,
        lines: Option<usize>,
        laid: (Justify, Breaks),
    ) -> Set {
        self.wrap(text, font, width, lines, laid, true)
    }

    /// `text` wrapped to `width` with inline `spans`.
    pub fn wrapped_styled(
        &mut self,
        text: &str,
        font: &Font,
        width: f32,
        lines: Option<usize>,
        (justify, breaks): (Justify, Breaks),
        spans: &[StyleSpan],
    ) -> Set {
        let alignment = match justify {
            Justify::Start => Alignment::Start,
            Justify::Centre => Alignment::Center,
        };
        let laid = self.lay_out_styled(text, font, Some(width), breaks, alignment, spans);
        let mut set = Set::default();
        if let Some(limit) = lines {
            set.add_lines(laid.lines().take(limit), 0);
        } else {
            set.add(&laid, Kept::Whole, 0);
        }
        set
    }

    /// The least room `text` wraps in where it breaks as `breaks` says, as
    /// wide as the widest of what it cannot be broken between: a glyph
    /// where it breaks anywhere, a word where only between words.
    pub fn narrowest(&mut self, text: &str, font: &Font, breaks: Breaks) -> f32 {
        text.split('\n')
            .map(|paragraph| {
                self.lay_out_breaking(paragraph, font, None, breaks, Alignment::Start)
                    .calculate_content_widths()
                    .min
            })
            .fold(0.0, f32::max)
    }

    fn wrap(
        &mut self,
        text: &str,
        font: &Font,
        width: f32,
        lines: Option<usize>,
        (justify, breaks): (Justify, Breaks),
        in_middle: bool,
    ) -> Set {
        // Lines are centered along the widest of them, which re-breaking them
        // to that width aligns without re-shaping.
        let (align_width, prelaid) = match justify {
            Justify::Start => (width, Vec::new()),
            Justify::Centre => self.prelay_centered(text, font, width, lines, breaks),
        };
        let wrapping = Wrapping {
            font,
            width,
            align_width,
            justify,
            breaks,
            in_middle,
        };
        let mut set = Set::default();
        let mut left = lines.unwrap_or(usize::MAX);
        let mut at = 0;
        let mut paragraphs = text.split('\n').peekable();
        let mut prelaid = prelaid.into_iter();
        while let Some(paragraph) = paragraphs.next() {
            let more = paragraphs.peek().is_some();
            if !self.wrap_paragraph(
                &mut set,
                (paragraph, at),
                prelaid.next(),
                &wrapping,
                &mut left,
                more,
            ) {
                break;
            }
            at += paragraph.len() + 1;
        }
        set
    }

    fn prelay_centered(
        &mut self,
        text: &str,
        font: &Font,
        width: f32,
        lines: Option<usize>,
        breaks: Breaks,
    ) -> (f32, Vec<Prelaid>) {
        let mut prelaid = Vec::new();
        let mut widest_all = 0.0_f32;
        let mut left = lines.unwrap_or(usize::MAX);
        let mut paragraphs = text.split('\n').peekable();
        while let Some(paragraph) = paragraphs.next() {
            let more = paragraphs.peek().is_some();
            let laid =
                self.lay_out_breaking(paragraph, font, Some(width), breaks, Alignment::Start);
            let fits_width = !laid.lines().any(|line| line_overhangs(&line, width));
            let fits_whole = fits_width && fits_within_lines(laid.len(), left, more);
            let rebalanced = (breaks == Breaks::Anywhere && fits_whole)
                .then(|| self.rebalanced_split(paragraph, &laid, font, width))
                .flatten();
            let para_width = if let Some((ref prev_slice, new_split, last_end)) = rebalanced {
                self.rebalanced_width(
                    paragraph,
                    &laid,
                    (prev_slice.clone(), new_split, last_end),
                    font,
                )
                .min(width)
            } else {
                laid.width().min(width)
            };
            widest_all = widest_all.max(para_width);
            let count = laid.len();
            prelaid.push((laid, rebalanced));
            if !fits_whole {
                break;
            }
            left -= count;
            if left == 0 {
                break;
            }
        }
        (widest_all, prelaid)
    }

    fn rebalanced_width(
        &mut self,
        paragraph: &str,
        laid: &Layout<()>,
        (prev_slice, new_split, last_end): RebalancedSplit,
        font: &Font,
    ) -> f32 {
        let prefix_widest = laid
            .lines()
            .take(laid.len().saturating_sub(2))
            .map(|line| {
                let metrics = line.metrics();
                metrics.advance - metrics.hanging_advance
            })
            .fold(0.0_f32, f32::max);
        let prev_width = self.lay_out(&paragraph[prev_slice], font, None).width();
        let last_width = self
            .lay_out(&paragraph[new_split..last_end], font, None)
            .width();
        prefix_widest.max(prev_width).max(last_width)
    }

    fn wrap_paragraph(
        &mut self,
        set: &mut Set,
        (paragraph, at): (&str, usize),
        mut prelaid: Option<Prelaid>,
        wrapping: &Wrapping,
        left: &mut usize,
        more: bool,
    ) -> bool {
        let Wrapping {
            font,
            width,
            align_width,
            justify,
            breaks,
            in_middle: _,
        } = *wrapping;
        let (mut rest, mut from) = (paragraph, at);
        loop {
            let (mut laid, rebalance) = match prelaid.take() {
                Some((laid, rebalanced)) => (laid, Rebalance::Cached(rebalanced)),
                None => (
                    self.lay_out_breaking(rest, font, Some(width), breaks, Alignment::Start),
                    Rebalance::Compute,
                ),
            };
            // A word kept whole that is wider than its line overhangs it.
            let over = laid.lines().position(|line| line_overhangs(&line, width));
            let Some(over) = over.filter(|&over| over < *left) else {
                return self.finish_paragraph(
                    set,
                    (rest, from),
                    (laid, rebalance, over.is_none()),
                    wrapping,
                    left,
                    more,
                );
            };
            align_in_place(&mut laid, align_width, justify);
            set.add_lines(laid.lines().take(over), from);
            let range = line_range(&laid.get(over).expect("the line overhanging"), rest);
            let (cut, cut_kept) = self.fitted(rest[range.clone()].trim_end(), font, width, false);
            set.add(&cut, cut_kept, from + range.start);
            *left -= over + 1;
            rest = &rest[range.end..];
            from += range.end;
            if rest.trim().is_empty() {
                return *left > 0;
            }
            if *left == 0 {
                return false;
            }
        }
    }

    fn finish_paragraph(
        &mut self,
        set: &mut Set,
        (rest, from): (&str, usize),
        (mut laid, rebalance, fits_width): (Layout<()>, Rebalance, bool),
        wrapping: &Wrapping,
        left: &mut usize,
        more: bool,
    ) -> bool {
        let Wrapping {
            font,
            width,
            align_width,
            justify,
            breaks,
            in_middle,
        } = *wrapping;
        if fits_width && fits_within_lines(laid.len(), *left, more) {
            let rebalanced = match rebalance {
                Rebalance::Cached(cached) => cached,
                Rebalance::Compute if breaks == Breaks::Anywhere => {
                    self.rebalanced_split(rest, &laid, font, width)
                }
                Rebalance::Compute => None,
            };
            if let Some(rebalanced) = rebalanced {
                *left -= self.add_rebalanced_lines(set, rest, from, laid, rebalanced, wrapping);
                return true;
            }
            align_in_place(&mut laid, align_width, justify);
            *left -= laid.len();
            set.add(&laid, Kept::Whole, from);
            return true;
        }
        align_in_place(&mut laid, align_width, justify);
        let kept = left.saturating_sub(1);
        set.add_lines(laid.lines().take(kept), from);
        if let Some(last) = laid.get(kept) {
            let range = line_range(&last, rest);
            let (cut, cut_kept) = if in_middle && laid.len() > kept + 1 {
                self.fitted_in_middle(rest[range.start..].trim_end(), font, width)
            } else {
                self.fitted(rest[range.clone()].trim_end(), font, width, true)
            };
            set.add(&cut, cut_kept, from + range.start);
        }
        false
    }

    fn lay_out_single_line(
        &mut self,
        slice: &str,
        font: &Font,
        align_width: f32,
        justify: Justify,
    ) -> Layout<()> {
        let mut laid = self.lay_out(slice, font, None);
        if justify == Justify::Centre {
            let target = align_width.max(laid.width());
            laid.set_alignment(Alignment::Center, AlignmentOptions::default());
            laid.break_all_lines(Some(target));
            if laid.len() > 1 {
                laid.break_all_lines(None);
            }
        }
        laid
    }

    fn add_rebalanced_lines(
        &mut self,
        set: &mut Set,
        rest: &str,
        from: usize,
        mut laid: Layout<()>,
        (prev_slice, new_split, last_end): RebalancedSplit,
        wrapping: &Wrapping,
    ) -> usize {
        let line_count = laid.len();
        if line_count > 2 {
            align_in_place(&mut laid, wrapping.align_width, wrapping.justify);
            set.add_lines(laid.lines().take(line_count - 2), from);
        }
        let prev_laid = self.lay_out_single_line(
            &rest[prev_slice.clone()],
            wrapping.font,
            wrapping.align_width,
            wrapping.justify,
        );
        set.add(&prev_laid, Kept::Whole, from + prev_slice.start);
        let last_laid = self.lay_out_single_line(
            &rest[new_split..last_end],
            wrapping.font,
            wrapping.align_width,
            wrapping.justify,
        );
        set.add(&last_laid, Kept::Whole, from + new_split);
        line_count
    }

    fn rebalanced_split(
        &mut self,
        rest: &str,
        laid: &Layout<()>,
        font: &Font,
        width: f32,
    ) -> Option<RebalancedSplit> {
        let count = laid.len();
        if count < 2 {
            return None;
        }
        let prev_range = line_range(&laid.get(count - 2)?, rest);
        let last_range = line_range(&laid.get(count - 1)?, rest);
        let split_at = last_range.start;
        if prev_range.end != split_at || prev_range.start >= split_at || split_at >= last_range.end
        {
            return None;
        }
        let before = rest[prev_range.start..split_at].chars().next_back()?;
        let after = rest[split_at..last_range.end].chars().next()?;
        if before.is_whitespace() || after.is_whitespace() {
            return None;
        }
        let word_start = word_start_before(rest, prev_range.start, split_at);
        let prefix = &rest[word_start..split_at];
        let tail_chars = rest[split_at..last_range.end].trim_end().chars().count();
        let split_extension = before == '.'
            || prefix
                .rfind('.')
                .is_some_and(|dot| dot > 0 && prefix[dot + 1..].chars().count() <= 4);
        if tail_chars >= MIN_BROKEN_TAIL && !split_extension {
            return None;
        }
        if let Some(cand) =
            self.delimiter_split(rest, word_start..split_at, last_range.end, font, width)
        {
            return Some((prev_range.start..cand, cand, last_range.end));
        }
        if tail_chars >= MIN_BROKEN_TAIL {
            return None;
        }
        let cand = self.character_pullback_split(
            rest,
            word_start..split_at,
            last_range.end,
            tail_chars,
            font,
            width,
        )?;
        Some((prev_range.start..cand, cand, last_range.end))
    }

    fn delimiter_split(
        &mut self,
        rest: &str,
        prefix_range: Range<usize>,
        last_end: usize,
        font: &Font,
        width: f32,
    ) -> Option<usize> {
        let mut delimiters = Vec::new();
        for (idx, ch) in rest[prefix_range.clone()].char_indices() {
            let cand = match ch {
                '.' => prefix_range.start + idx,
                '_' | '-' | '/' => prefix_range.start + idx + ch.len_utf8(),
                _ => continue,
            };
            if cand > prefix_range.start && cand < prefix_range.end {
                delimiters.push(cand);
            }
        }
        delimiters.into_iter().rev().find(|&cand| {
            let new_tail = rest[cand..last_end].trim_end();
            new_tail.chars().count() >= MIN_BROKEN_TAIL
                && self.lay_out(new_tail, font, None).width() <= width
        })
    }

    fn character_pullback_split(
        &mut self,
        rest: &str,
        prefix_range: Range<usize>,
        last_end: usize,
        tail_chars: usize,
        font: &Font,
        width: f32,
    ) -> Option<usize> {
        let char_starts: Vec<usize> = rest[prefix_range.clone()]
            .char_indices()
            .map(|(idx, _)| prefix_range.start + idx)
            .collect();
        for target_tail in (tail_chars + 1..=MIN_BROKEN_TAIL).rev() {
            let pull = target_tail - tail_chars;
            if char_starts.len() < pull + 2 {
                continue;
            }
            let cand = char_starts[char_starts.len() - pull];
            let new_tail = rest[cand..last_end].trim_end();
            if self.lay_out(new_tail, font, None).width() <= width {
                return Some(cand);
            }
        }
        None
    }
}

fn line_overhangs(line: &Line<'_, ()>, width: f32) -> bool {
    let metrics = line.metrics();
    metrics.advance - metrics.hanging_advance > width + 0.5
}

fn fits_within_lines(line_count: usize, left: usize, more: bool) -> bool {
    line_count < left || (line_count == left && !more)
}

fn line_range(line: &Line<'_, ()>, text: &str) -> Range<usize> {
    let range = line.text_range();
    range.start.min(text.len())..range.end.min(text.len())
}

fn align_in_place(laid: &mut Layout<()>, align_width: f32, justify: Justify) {
    if justify == Justify::Centre {
        laid.set_alignment(Alignment::Center, AlignmentOptions::default());
        laid.break_all_lines(Some(align_width));
    }
}

fn word_start_before(text: &str, line_start: usize, split_at: usize) -> usize {
    text[line_start..split_at]
        .rfind(char::is_whitespace)
        .map_or(line_start, |idx| {
            let ch_len = text[line_start + idx..]
                .chars()
                .next()
                .map_or(1, char::len_utf8);
            line_start + idx + ch_len
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{elide::ELLIPSIS, font::sans};

    fn lines_of(set: &Set) -> Vec<f32> {
        let mut baselines: Vec<f32> = set.runs.iter().map(|run| run.glyphs[0].y).collect();
        baselines.dedup_by(|one, other| (*one - *other).abs() < 1e-3);
        baselines
    }

    #[test]
    fn text_wraps_between_words_to_its_width() {
        let mut typesetter = Typesetter::default();
        let line = typesetter.set("one one", &sans(), None);
        let one = typesetter.set("one", &sans(), None);
        let set = typesetter.wrapped(
            "one one\none",
            &sans(),
            one.width + 1.0,
            None,
            (Justify::Start, Breaks::Anywhere),
        );
        assert_eq!(lines_of(&set).len(), 3);
        assert!((set.height - 3.0 * line.height).abs() < 1e-3);
        assert!(set.width <= one.width + 1.0);
        let wide = typesetter.wrapped(
            "one one",
            &sans(),
            1000.0,
            None,
            (Justify::Start, Breaks::Anywhere),
        );
        assert!(
            (wide.width - line.width).abs() < 1e-4,
            "one line where it fits"
        );
        let word = typesetter.wrapped(
            "unbreakable",
            &sans(),
            one.width,
            None,
            (Justify::Start, Breaks::Anywhere),
        );
        assert!(
            lines_of(&word).len() > 1,
            "a word wider than the room is broken"
        );
        assert!(word.width <= one.width);
    }

    #[test]
    fn a_title_keeps_its_words_whole_and_cuts_one_too_wide_for_its_line() {
        let mut typesetter = Typesetter::default();
        let one = typesetter.set("one", &sans(), None);
        let ellipsis = typesetter.set(ELLIPSIS, &sans(), None).runs[0].glyphs[0].id;
        let width = one.width + 1.0;
        let title = (Justify::Start, Breaks::BetweenWords);
        let set = typesetter.wrapped("unbreakable one", &sans(), width, Some(3), title);
        let lines = lines_of(&set);
        assert_eq!(lines.len(), 2, "the word broken across lines");
        let last_on = |baseline: f32| {
            set.runs
                .iter()
                .filter(|run| (run.glyphs[0].y - baseline).abs() < 1e-3)
                .flat_map(|run| &run.glyphs)
                .last()
                .map(|glyph| glyph.id)
        };
        assert_eq!(last_on(lines[0]), Some(ellipsis), "the word not cut short");
        assert_ne!(last_on(lines[1]), Some(ellipsis), "the word after it cut");
        assert!(set.width <= width, "{} wide for {width}", set.width);
        let after: Vec<_> = set
            .spots
            .iter()
            .filter(|spot| spot.text.start >= 12)
            .collect();
        assert_eq!(
            (
                after.first().map(|spot| spot.text.start),
                after.last().map(|spot| spot.text.end)
            ),
            (Some(12), Some(15)),
            "the word after it whole"
        );
    }

    #[test]
    fn centred_lines_go_along_the_middle_of_the_widest() {
        let mut typesetter = Typesetter::default();
        let two = typesetter.set("one one", &sans(), None);
        let one = typesetter.set("one", &sans(), None);
        let set = typesetter.wrapped(
            "one one one",
            &sans(),
            two.width + 1.0,
            None,
            (Justify::Centre, Breaks::Anywhere),
        );
        assert!((set.width - two.width).abs() < 1e-3, "{}", set.width);
        let last = set.runs.last().expect("a run").glyphs[0].y;
        let left = set
            .runs
            .iter()
            .flat_map(|run| &run.glyphs)
            .filter(|glyph| (glyph.y - last).abs() < 1e-3)
            .map(|glyph| glyph.x)
            .fold(f32::INFINITY, f32::min);
        assert!(
            (left - (two.width - one.width) / 2.0).abs() < 1.0,
            "the last line starts at {left}"
        );
        let start = typesetter.wrapped(
            "one one one",
            &sans(),
            two.width + 1.0,
            None,
            (Justify::Start, Breaks::Anywhere),
        );
        assert!(start.runs.last().expect("a run").glyphs[0].x.abs() < 1.0);
    }

    #[test]
    fn wrapped_text_left_over_past_its_last_line_ends_in_an_ellipsis() {
        let mut typesetter = Typesetter::default();
        let one = typesetter.set("one", &sans(), None);
        let ellipsis = typesetter.set(ELLIPSIS, &sans(), None).runs[0].glyphs[0].id;
        let ends = |set: &Set| {
            set.runs
                .last()
                .and_then(|run| run.glyphs.last())
                .map(|glyph| glyph.id)
        };
        let width = one.width + 1.0;
        let cut = typesetter.wrapped(
            "one one one",
            &sans(),
            width,
            Some(2),
            (Justify::Start, Breaks::Anywhere),
        );
        assert_eq!(lines_of(&cut).len(), 2);
        assert!((cut.height - 2.0 * one.height).abs() < 1e-3);
        assert!(cut.width <= width);
        assert_eq!(ends(&cut), Some(ellipsis));
        let paragraphs = typesetter.wrapped(
            "one\none\none",
            &sans(),
            width,
            Some(2),
            (Justify::Start, Breaks::Anywhere),
        );
        assert_eq!(lines_of(&paragraphs).len(), 2);
        assert_eq!(
            ends(&paragraphs),
            Some(ellipsis),
            "a paragraph left over too"
        );
        let all = typesetter.wrapped(
            "one one",
            &sans(),
            width,
            Some(2),
            (Justify::Start, Breaks::Anywhere),
        );
        assert_ne!(ends(&all), Some(ellipsis), "nothing left over");
        let blank = typesetter.wrapped(
            "one\n\none",
            &sans(),
            width,
            Some(2),
            (Justify::Start, Breaks::Anywhere),
        );
        assert_eq!(lines_of(&blank).len(), 2, "cut on the blank line");
    }

    #[test]
    fn a_name_wrapped_short_of_lines_keeps_its_end_on_its_last() {
        let mut typesetter = Typesetter::default();
        let name = "holiday photos from the long summer trip.png";
        let width = typesetter.set("holiday photos", &sans(), None).width + 1.0;
        let laid = (Justify::Centre, Breaks::Anywhere);
        let set = typesetter.wrapped_cut_in_middle(name, &sans(), width, Some(2), laid);
        assert_eq!(lines_of(&set).len(), 2);
        assert!(set.width <= width, "{} wide for {width}", set.width);
        let last = set.spots.iter().map(|spot| spot.text.end).max();
        assert_eq!(last, Some(name.len()), "the extension kept");
        let first_line = typesetter.wrapped(name, &sans(), width, Some(1), laid);
        let first_end = first_line.spots.iter().map(|spot| spot.text.end).max();
        assert!(
            set.spots
                .iter()
                .any(|spot| Some(spot.text.start) >= first_end && spot.text.end < name.len() - 4),
            "the second line starts where the first ends"
        );
        let cut = typesetter.wrapped(name, &sans(), width, Some(2), laid);
        assert_ne!(
            cut.spots.iter().map(|spot| spot.text.end).max(),
            Some(name.len()),
            "cut at its end without"
        );
    }

    #[test]
    fn unbroken_filenames_avoid_single_character_orphan_second_lines() {
        let mut typesetter = Typesetter::default();
        let line_texts = |text: &str, set: &Set| -> Vec<String> {
            let mut lines: Vec<(f32, usize, usize)> = Vec::new();
            for spot in &set.spots {
                if spot.text.is_empty() {
                    continue;
                }
                if let Some(last) = lines
                    .last_mut()
                    .filter(|(top, _, _)| (*top - spot.top).abs() < 1.0)
                {
                    last.1 = last.1.min(spot.text.start);
                    last.2 = last.2.max(spot.text.end);
                } else {
                    lines.push((spot.top, spot.text.start, spot.text.end));
                }
            }
            lines
                .into_iter()
                .map(|(_, start, end)| text[start..end].to_owned())
                .collect()
        };

        for (name, prefix) in [
            ("portrait_photo.jpg", "portrait_photo.jp"),
            ("archive_sample.tar.gz", "archive_sample.tar.g"),
            ("abcdefghijklmnopq", "abcdefghijklmnop"),
        ] {
            let width = typesetter.set(prefix, &sans(), None).width + 0.5;
            for justify in [Justify::Start, Justify::Centre] {
                let set = typesetter.wrapped_cut_in_middle(
                    name,
                    &sans(),
                    width,
                    Some(2),
                    (justify, Breaks::Anywhere),
                );
                assert!(set.width <= width + 0.01, "{name}: {} > {width}", set.width);
                let lines = line_texts(name, &set);
                assert_eq!(lines.len(), 2, "{name} ({justify:?}): {lines:?}");
                assert!(
                    lines[1].chars().count() >= MIN_BROKEN_TAIL,
                    "{name} ({justify:?}) produced orphan second line: {lines:?}"
                );
                assert_eq!(format!("{}{}", lines[0], lines[1]), name);
            }
        }
    }

    #[test]
    fn centered_wrap_ignores_hidden_paragraphs_past_line_limit() {
        let mut typesetter = Typesetter::default();
        let font = sans();
        let short_hidden = typesetter.wrapped(
            "hi\nbb\nx",
            &font,
            300.0,
            Some(2),
            (Justify::Centre, Breaks::BetweenWords),
        );
        let wide_hidden = typesetter.wrapped(
            "hi\nbb\nWWWWWWWWWWWWWWWWWWWWWW",
            &font,
            300.0,
            Some(2),
            (Justify::Centre, Breaks::BetweenWords),
        );
        let first_line_left = |set: &Set| {
            set.spots
                .iter()
                .find(|spot| spot.text.start == 0 && !spot.text.is_empty())
                .expect("first line spot")
                .left
        };
        assert!(
            (first_line_left(&wide_hidden) - first_line_left(&short_hidden)).abs() < 0.01,
            "hidden third paragraph shifted centered first line: {} vs {}",
            first_line_left(&wide_hidden),
            first_line_left(&short_hidden),
        );
        assert!(
            (wide_hidden.width - short_hidden.width).abs() < 0.01,
            "hidden third paragraph inflated width: {} vs {}",
            wide_hidden.width,
            short_hidden.width,
        );
    }

    #[test]
    fn centered_anywhere_at_exact_line_limit_with_more_paragraphs_does_not_rewrap() {
        let mut typesetter = Typesetter::default();
        let font = sans();
        let with_dot = typesetter.set("abcdefghijklm.", &font, None).width;
        let with_r = typesetter.set("abcdefghijklm.r", &font, None).width;
        let width = f32::midpoint(with_dot, with_r);
        let text = "abcdefghijklm.rs\nnext";

        let start = typesetter.wrapped(
            text,
            &font,
            width,
            Some(2),
            (Justify::Start, Breaks::Anywhere),
        );
        let centered = typesetter.wrapped(
            text,
            &font,
            width,
            Some(2),
            (Justify::Centre, Breaks::Anywhere),
        );
        let first_line_end = |set: &Set| {
            let first_top = set.spots.first().expect("first spot").top;
            set.spots
                .iter()
                .filter(|spot| (spot.top - first_top).abs() < 0.5)
                .map(|spot| spot.text.end)
                .max()
                .expect("first line end")
        };
        assert_eq!(
            first_line_end(&centered),
            first_line_end(&start),
            "centered wrap must not re-break line 0 at a narrower rebalanced width when rebalancing is skipped"
        );
    }
}
