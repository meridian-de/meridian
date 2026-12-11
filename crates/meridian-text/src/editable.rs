use std::ops::Range;

use parley::{Affinity, Alignment, Cluster, Cursor, Layout, Selection};

use crate::{Breaks, Font, Run, Set, Spot, StyleSpan, Typesetter, set::Kept};

struct Paragraph {
    text: String,
    spans: Vec<StyleSpan>,
    byte_start: usize,
    y_top: f32,
    height: f32,
    layout: Layout<()>,
    set: Set,
}

/// Lines of text laid out to be edited: cached per paragraph so edits only
/// re-shape changed paragraphs and drawing only walks visible paragraphs.
/// Places are byte indices into its text.
pub struct Editable {
    paragraphs: Vec<Paragraph>,
    text: String,
    font: Font,
    width: Option<f32>,
    line_height: f32,
    content_width: f32,
    content_height: f32,
}

impl Typesetter {
    /// `text` in `font` on one line, to be edited.
    pub fn editable(&mut self, text: &str, font: &Font) -> Editable {
        self.editable_in(text, font, None)
    }

    /// `text` in `font` to be edited, its lines broken where they would be
    /// wider than `width` when it is given, and at each of its newlines.
    pub fn editable_in(&mut self, text: &str, font: &Font, width: Option<f32>) -> Editable {
        self.editable_in_styled(text, font, width, &[])
    }

    /// Like [`Self::editable_in`], applying inline typographic `spans` (weight,
    /// italic, monospace) to their byte ranges across paragraphs.
    pub fn editable_in_styled(
        &mut self,
        text: &str,
        font: &Font,
        width: Option<f32>,
        spans: &[StyleSpan],
    ) -> Editable {
        let line_height = self.lay_out(" ", font, None).height();
        let slices: Vec<&str> = text.split('\n').collect();
        let local_spans = partition_paragraph_spans(&slices, spans);
        let paragraphs: Vec<Paragraph> = slices
            .into_iter()
            .zip(local_spans)
            .map(|(slice, para_spans)| {
                self.shape_paragraph(slice, font, width, line_height, para_spans)
            })
            .collect();
        let mut editable = Editable {
            paragraphs,
            text: text.to_owned(),
            font: font.clone(),
            width,
            line_height,
            content_width: 0.0,
            content_height: 0.0,
        };
        editable.recompute_layout();
        editable
    }

    fn shape_paragraph(
        &mut self,
        slice: &str,
        font: &Font,
        width: Option<f32>,
        line_height: f32,
        spans: Vec<StyleSpan>,
    ) -> Paragraph {
        let layout = if spans.is_empty() {
            self.lay_out(slice, font, width)
        } else {
            self.lay_out_styled(
                slice,
                font,
                width,
                Breaks::Anywhere,
                Alignment::Start,
                &spans,
            )
        };
        let mut set = Set::default();
        set.add(&layout, Kept::Whole, 0);
        let height = if slice.is_empty() {
            line_height
        } else {
            set.height.max(line_height)
        };
        Paragraph {
            text: slice.to_owned(),
            spans,
            byte_start: 0,
            y_top: 0.0,
            height,
            layout,
            set,
        }
    }
}

impl Editable {
    /// Width of the widest shaped line in pixels.
    #[must_use]
    pub const fn width(&self) -> f32 {
        self.content_width
    }

    /// Total laid-out height across all paragraphs in pixels.
    #[must_use]
    pub const fn height(&self) -> f32 {
        self.content_height
    }

    /// Incrementally updates `self` for `text`, `font`, and `width`,
    /// re-shaping only paragraphs whose text changed when `font` and `width`
    /// are unchanged. Returns the number of paragraphs shaped.
    pub fn update(
        &mut self,
        typesetter: &mut Typesetter,
        text: &str,
        font: &Font,
        width: Option<f32>,
    ) -> usize {
        self.update_styled(typesetter, text, font, width, &[])
    }

    /// Incrementally updates `self` for `text`, `font`, `width`, and inline
    /// typographic `spans`, re-shaping only paragraphs whose text or local
    /// spans changed. Returns the number of paragraphs shaped.
    pub fn update_styled(
        &mut self,
        typesetter: &mut Typesetter,
        text: &str,
        font: &Font,
        width: Option<f32>,
        spans: &[StyleSpan],
    ) -> usize {
        if self.font != *font || self.width.map(f32::to_bits) != width.map(f32::to_bits) {
            *self = typesetter.editable_in_styled(text, font, width, spans);
            return self.paragraphs.len();
        }
        if self.text == text
            && spans.is_empty()
            && self.paragraphs.iter().all(|para| para.spans.is_empty())
        {
            return 0;
        }
        let slices: Vec<&str> = text.split('\n').collect();
        let mut local_spans = partition_paragraph_spans(&slices, spans);
        let old_len = self.paragraphs.len();
        let new_len = slices.len();
        let same_para = |old_idx: usize, new_idx: usize| {
            self.paragraphs[old_idx].text == slices[new_idx]
                && self.paragraphs[old_idx].spans == local_spans[new_idx]
        };
        let prefix = (0..old_len.min(new_len))
            .take_while(|&i| same_para(i, i))
            .count();
        if prefix == old_len && prefix == new_len {
            return 0;
        }
        let max_suffix = (old_len - prefix).min(new_len - prefix);
        let suffix = (0..max_suffix)
            .take_while(|&i| same_para(old_len - 1 - i, new_len - 1 - i))
            .count();
        let changed_range = prefix..(new_len - suffix);
        let shaped = changed_range.len();
        let replacement: Vec<Paragraph> = changed_range
            .map(|i| {
                typesetter.shape_paragraph(
                    slices[i],
                    font,
                    width,
                    self.line_height,
                    std::mem::take(&mut local_spans[i]),
                )
            })
            .collect();
        self.paragraphs
            .splice(prefix..old_len - suffix, replacement);
        self.text.clear();
        self.text.push_str(text);
        self.recompute_layout();
        shaped
    }

    fn recompute_layout(&mut self) {
        let mut byte_start = 0_usize;
        let mut y_top = 0.0_f32;
        let mut max_width = 0.0_f32;
        for para in &mut self.paragraphs {
            para.byte_start = byte_start;
            para.y_top = y_top;
            max_width = max_width.max(para.set.width);
            y_top += para.height;
            byte_start += para.text.len() + 1;
        }
        self.content_width = max_width;
        self.content_height = y_top;
    }

    fn paragraph_for_byte(&self, index: usize) -> usize {
        let clamped = index.min(self.text.len());
        self.paragraphs
            .partition_point(|para| para.byte_start <= clamped)
            .saturating_sub(1)
    }

    fn paragraph_for_y(&self, y: f32) -> usize {
        if y <= 0.0 || self.paragraphs.len() <= 1 {
            return 0;
        }
        let idx = self
            .paragraphs
            .partition_point(|para| para.y_top + para.height <= y);
        idx.min(self.paragraphs.len() - 1)
    }

    fn cursor_in(para: &Paragraph, index: usize) -> Cursor {
        let local = index.saturating_sub(para.byte_start).min(para.text.len());
        Cursor::from_byte_index(&para.layout, local, Affinity::Downstream)
    }

    /// How far from the line's start a caret at `index` stands.
    pub fn caret(&self, index: usize) -> f32 {
        self.caret_place(index).0
    }

    /// The place nearest `x` from the line's start.
    pub fn index_at(&self, x: f32) -> usize {
        self.index_at_point(x, 0.0)
    }

    /// Where a caret at `index` stands: across from the start of its line,
    /// down from the top of the first, and how tall it is.
    pub fn caret_place(&self, index: usize) -> (f32, f32, f32) {
        let para = &self.paragraphs[self.paragraph_for_byte(index)];
        if para.text.is_empty() {
            return (0.0, para.y_top, para.height);
        }
        let place = Self::cursor_in(para, index).geometry(&para.layout, 0.0);
        (
            place.x0 as f32,
            para.y_top + place.y0 as f32,
            (place.y1 - place.y0).max(f64::from(self.line_height)) as f32,
        )
    }

    /// The place nearest (`x`, `y`) from the top left of its lines.
    pub fn index_at_point(&self, x: f32, y: f32) -> usize {
        let para = &self.paragraphs[self.paragraph_for_y(y)];
        let local_y = (y - para.y_top).clamp(0.0, para.height);
        para.byte_start + Cursor::from_point(&para.layout, x, local_y).index()
    }

    /// The place nearest `x` on the line above `index`, or below it when
    /// `down`; none from its first line up or its last down.
    pub fn vertical(&self, index: usize, x: f32, down: bool) -> Option<usize> {
        let (_, top, height) = self.caret_place(index);
        let y = if down { top + height + 1.0 } else { top - 1.0 };
        (y >= 0.0 && y < self.content_height).then(|| self.index_at_point(x, y))
    }

    /// Where the line `index` is on starts and ends, as Home and End move.
    pub fn line_ends(&self, index: usize) -> (usize, usize) {
        let para = &self.paragraphs[self.paragraph_for_byte(index)];
        let cursor = Self::cursor_in(para, index);
        let selection = Selection::new(cursor, cursor);
        (
            para.byte_start + selection.line_start(&para.layout, false).focus().index(),
            para.byte_start + selection.line_end(&para.layout, false).focus().index(),
        )
    }

    /// Collects glyph runs from paragraphs intersecting `band` (`Some((min_y, max_y))`)
    /// or from all paragraphs when `band` is `None`.
    pub fn runs_in_band(&self, band: Option<(f32, f32)>) -> Set {
        let range = self.paragraph_band(band);
        let mut runs = Vec::new();
        let mut spots = Vec::new();
        for para in &self.paragraphs[range] {
            runs.extend(
                para.set
                    .runs
                    .iter()
                    .filter_map(|run| shift_run(run, para.y_top, para.byte_start, band)),
            );
            spots.extend(
                para.set
                    .spots
                    .iter()
                    .filter_map(|spot| shift_spot(spot, para.y_top, para.byte_start, band)),
            );
        }
        Set {
            width: self.content_width,
            height: self.content_height,
            runs,
            spots,
        }
    }

    fn paragraph_band(&self, band: Option<(f32, f32)>) -> Range<usize> {
        let Some((min_y, max_y)) = band else {
            return 0..self.paragraphs.len();
        };
        let first = self
            .paragraphs
            .partition_point(|para| para.y_top + para.height < min_y);
        let last = self.paragraphs.partition_point(|para| para.y_top <= max_y);
        first..last
    }

    /// 1-based line number, top, and bottom of the first visual line of each
    /// newline-delimited logical line in the text.
    pub fn logical_line_tops(&self) -> Vec<(usize, f32, f32)> {
        self.logical_line_tops_in_band(None)
    }

    /// Same as [`Self::logical_line_tops`], restricted to logical lines
    /// intersecting `band`.
    pub fn logical_line_tops_in_band(&self, band: Option<(f32, f32)>) -> Vec<(usize, f32, f32)> {
        let range = self.paragraph_band(band);
        let mut out = Vec::with_capacity(range.len());
        for (offset, para) in self.paragraphs[range.clone()].iter().enumerate() {
            let line_no = range.start + offset + 1;
            let first_height = if para.text.is_empty() {
                para.height
            } else {
                para.layout
                    .get(0)
                    .map(|line| line.metrics().line_height)
                    .filter(|&height| height > 0.0)
                    .unwrap_or(para.height)
            };
            out.push((line_no, para.y_top, para.y_top + first_height));
        }
        out
    }

    /// Where `range` is drawn: each span's left, top, right and bottom from
    /// the top left of its lines.
    pub fn boxes(&self, range: Range<usize>) -> Vec<[f32; 4]> {
        if range.start >= range.end {
            return Vec::new();
        }
        let first = self.paragraph_for_byte(range.start);
        let last = self.paragraph_for_byte(range.end);
        let mut out = Vec::new();
        for para in &self.paragraphs[first..=last] {
            let para_end = para.byte_start + para.text.len();
            let local_start = range
                .start
                .saturating_sub(para.byte_start)
                .min(para.text.len());
            let local_end = range
                .end
                .saturating_sub(para.byte_start)
                .min(para.text.len());
            if local_start < local_end {
                let selection = Selection::new(
                    Cursor::from_byte_index(&para.layout, local_start, Affinity::Downstream),
                    Cursor::from_byte_index(&para.layout, local_end, Affinity::Downstream),
                );
                for (rect, _) in selection.geometry(&para.layout) {
                    out.push([
                        rect.x0 as f32,
                        para.y_top + rect.y0 as f32,
                        rect.x1 as f32,
                        para.y_top + rect.y1 as f32,
                    ]);
                }
            } else if para.text.is_empty() && range.start <= para.byte_start && range.end > para_end
            {
                out.push([0.0, para.y_top, 4.0, para.y_top + para.height]);
            }
        }
        out
    }

    /// The place a character or cluster right of `index`, as the right
    /// arrow moves.
    pub fn right(&self, index: usize) -> usize {
        let p_idx = self.paragraph_for_byte(index);
        let para = &self.paragraphs[p_idx];
        let para_end = para.byte_start + para.text.len();
        if index >= para_end {
            return if p_idx + 1 < self.paragraphs.len() {
                para_end + 1
            } else {
                para_end
            };
        }
        para.byte_start
            + Self::cursor_in(para, index)
                .next_visual(&para.layout)
                .index()
    }

    pub fn left(&self, index: usize) -> usize {
        let p_idx = self.paragraph_for_byte(index);
        let para = &self.paragraphs[p_idx];
        if index <= para.byte_start {
            return if p_idx > 0 {
                let prev = &self.paragraphs[p_idx - 1];
                prev.byte_start + prev.text.len()
            } else {
                0
            };
        }
        para.byte_start
            + Self::cursor_in(para, index)
                .previous_visual(&para.layout)
                .index()
    }

    /// Where the word after `index` ends, past what is no word before
    /// it, as Ctrl with the right arrow moves and with Delete deletes.
    pub fn next_word(&self, index: usize) -> usize {
        let rest = &self.text[index..];
        let start = rest.find(is_word).unwrap_or(rest.len());
        let end = rest[start..]
            .find(|character| !is_word(character))
            .map_or(rest.len(), |end| start + end);
        index + end
    }

    /// Where the word before `index` starts, past what is no word after
    /// it, as Ctrl with the left arrow moves and with Backspace deletes.
    pub fn previous_word(&self, index: usize) -> usize {
        let before = &self.text[..index];
        let end = before
            .rfind(is_word)
            .map_or(0, |at| at + next_len(before, at));
        before[..end]
            .rfind(|character| !is_word(character))
            .map_or(0, |at| at + next_len(before, at))
    }

    /// What Backspace at `index` deletes of `text`, the text laid out: the
    /// character before it, or the whole emoji.
    pub fn before(&self, text: &str, index: usize) -> Range<usize> {
        let Some(prev) = index.checked_sub(1) else {
            return index..index;
        };
        if text.as_bytes().get(prev) == Some(&b'\n') {
            return prev..index;
        }
        let para = &self.paragraphs[self.paragraph_for_byte(prev)];
        let local_prev = prev.saturating_sub(para.byte_start);
        let Some(cluster) = Cluster::from_byte_index(&para.layout, local_prev) else {
            return index..index;
        };
        let end = para.byte_start + cluster.text_range().end;
        let start = if cluster.is_emoji() {
            para.byte_start + cluster.text_range().start
        } else {
            text.get(..end)
                .and_then(|text| text.char_indices().next_back())
                .map_or(end, |(start, _)| start)
        };
        start..end
    }

    /// What Delete at `index` deletes: the cluster after it.
    pub fn after(&self, index: usize) -> Range<usize> {
        if self.text.as_bytes().get(index) == Some(&b'\n') {
            return index..(index + 1);
        }
        let para = &self.paragraphs[self.paragraph_for_byte(index)];
        let local = index.saturating_sub(para.byte_start);
        Cluster::from_byte_index(&para.layout, local).map_or(index..index, |cluster| {
            let range = cluster.text_range();
            (para.byte_start + range.start)..(para.byte_start + range.end)
        })
    }

    /// The word around `index`, as a double click picks; none where there
    /// is no word.
    pub fn word_at(&self, index: usize) -> Range<usize> {
        let start = self.text[..index]
            .rfind(|character| !is_word(character))
            .map_or(0, |at| at + next_len(&self.text, at));
        let end = self.text[index..]
            .find(|character| !is_word(character))
            .map_or(self.text.len(), |end| index + end);
        start..end
    }

    /// Where `range` is drawn, from the line's start: each span's start and
    /// end, left to right.
    pub fn spans(&self, range: Range<usize>) -> Vec<(f32, f32)> {
        self.boxes(range)
            .into_iter()
            .map(|[x0, _, x1, _]| (x0, x1))
            .collect()
    }
}

fn shift_run(run: &Run, y_top: f32, byte_start: usize, band: Option<(f32, f32)>) -> Option<Run> {
    let top = run.top + y_top;
    let bottom = run.bottom + y_top;
    if run.glyphs.is_empty() || band.is_some_and(|(min_y, max_y)| bottom < min_y || top > max_y) {
        return None;
    }
    let mut shifted = run.clone();
    shifted.top = top;
    shifted.bottom = bottom;
    if y_top != 0.0 || byte_start != 0 {
        for glyph in &mut shifted.glyphs {
            glyph.y += y_top;
            glyph.start += byte_start;
            glyph.end += byte_start;
        }
    }
    Some(shifted)
}

fn shift_spot(
    spot: &Spot,
    y_top: f32,
    byte_start: usize,
    band: Option<(f32, f32)>,
) -> Option<Spot> {
    let top = spot.top + y_top;
    let bottom = spot.bottom + y_top;
    band.is_none_or(|(min_y, max_y)| bottom >= min_y && top <= max_y)
        .then(|| Spot {
            left: spot.left,
            top,
            right: spot.right,
            bottom,
            text: (spot.text.start + byte_start)..(spot.text.end + byte_start),
            underline: spot.underline + y_top,
            underline_size: spot.underline_size,
        })
}

fn partition_paragraph_spans(slices: &[&str], spans: &[StyleSpan]) -> Vec<Vec<StyleSpan>> {
    let mut out = vec![Vec::new(); slices.len()];
    if spans.is_empty() || slices.is_empty() {
        return out;
    }
    let mut starts = Vec::with_capacity(slices.len());
    let mut offset = 0_usize;
    for slice in slices {
        starts.push(offset);
        offset += slice.len() + 1;
    }
    for span in spans {
        if span.range.start >= span.range.end {
            continue;
        }
        let first = starts
            .partition_point(|&start| start <= span.range.start)
            .saturating_sub(1);
        for idx in first..slices.len() {
            let byte_start = starts[idx];
            if byte_start >= span.range.end {
                break;
            }
            let start = span.range.start.max(byte_start);
            let end = span.range.end.min(byte_start + slices[idx].len());
            if start < end {
                out[idx].push(StyleSpan {
                    range: (start - byte_start)..(end - byte_start),
                    weight: span.weight,
                    italic: span.italic,
                    monospace: span.monospace,
                });
            }
        }
    }
    out
}

fn is_word(character: char) -> bool {
    character.is_alphanumeric() || character == '_'
}

fn next_len(text: &str, at: usize) -> usize {
    text[at..].chars().next().map_or(0, char::len_utf8)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Weight, font::sans};

    #[test]
    fn a_caret_moves_by_characters_and_words_and_stands_between_glyphs() {
        let mut typesetter = Typesetter::default();
        let line = typesetter.editable("one two", &sans());
        assert!(line.caret(0).abs() < f32::EPSILON);
        let after_one = line.caret(3);
        assert!(after_one > 0.0 && after_one < line.caret(7));
        assert!((line.caret(7) - line.width()).abs() < 0.5);
        assert_eq!(line.index_at(after_one + 0.4), 3);
        assert_eq!(line.index_at(-10.0), 0);
        assert_eq!(line.index_at(1000.0), 7);
        assert_eq!(line.right(0), 1);
        assert_eq!(line.left(7), 6);
        assert_eq!(line.next_word(0), 3);
        assert_eq!(line.next_word(3), 7);
        assert_eq!(line.previous_word(7), 4);
        assert_eq!(line.previous_word(4), 0);
        assert_eq!(line.word_at(5), 4..7);
        let punctuated = typesetter.editable("one two!", &sans());
        assert_eq!(punctuated.previous_word(8), 4, "past what is no word");
        assert_eq!(punctuated.next_word(7), 8);
        let spans = line.spans(4..7);
        assert_eq!(spans.len(), 1);
        assert!(
            (spans[0].0 - line.caret(4)).abs() < 0.5 && (spans[0].1 - line.caret(7)).abs() < 0.5
        );
    }

    #[test]
    fn backspace_deletes_a_character_or_a_whole_emoji() {
        let mut typesetter = Typesetter::default();
        // An e and a combining acute, then a family made of four people.
        let text = "e\u{301}\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}\u{200D}\u{1F466}";
        let line = typesetter.editable(text, &sans());
        let accent = "e\u{301}".len();
        assert_eq!(line.before(text, text.len()), accent..text.len());
        assert_eq!(line.before(text, accent), 1..accent);
        assert_eq!(line.after(0), 0..accent);
        assert_eq!(line.before(text, 0), 0..0);
    }

    #[test]
    fn an_empty_line_is_as_tall_as_one_with_text() {
        let mut typesetter = Typesetter::default();
        let empty = typesetter.editable("", &sans());
        let full = typesetter.editable("Meridian", &sans());
        assert!(empty.height() > 0.0);
        assert!((empty.height() - full.height()).abs() < 0.5);
        assert!(empty.caret(0).abs() < f32::EPSILON);
    }

    #[test]
    fn lines_of_an_editable_are_moved_between_and_ended() {
        let mut typesetter = Typesetter::default();
        let font = Font::BODY;
        let one = typesetter.editable_in("ab", &font, Some(200.0));
        let lines = typesetter.editable_in("ab\ncd", &font, Some(200.0));
        let (_, first, height) = lines.caret_place(1);
        let (_, second, _) = lines.caret_place(4);
        assert!(second >= first + height - 0.5, "{first} {second}");
        let x = lines.caret_place(1).0;
        assert_eq!(lines.vertical(1, x, true), Some(4));
        assert_eq!(lines.vertical(4, x, false), Some(1));
        assert_eq!(lines.vertical(1, x, false), None);
        assert_eq!(lines.vertical(4, x, true), None);
        assert_eq!(lines.line_ends(4), (3, 5));
        assert_eq!(lines.index_at_point(0.0, second + 1.0), 3);
        assert!((lines.height() - 2.0 * one.height()).abs() < 1.0);
        let open = typesetter.editable_in("ab\n", &font, Some(200.0));
        assert!((open.height() - lines.height()).abs() < 1.0);
        let wrapped = typesetter.editable_in("word word word word", &font, Some(40.0));
        assert!(wrapped.height() > 2.0 * one.height());
        assert_eq!(lines.boxes(0..5).len(), 2);
    }

    #[test]
    fn editable_update_reshapes_only_changed_paragraphs_and_slices_visible_band() {
        let mut typesetter = Typesetter::default();
        let font = Font::MONOSPACE;
        let mut lines: Vec<String> = (0..100).map(|i| format!("log line {i:04}")).collect();
        let initial = lines.join("\n");
        let mut editable = typesetter.editable_in(&initial, &font, Some(400.0));
        let line_h = editable.height() / 100.0;

        // Editing one paragraph in the middle reshapes only that single paragraph.
        lines[50] = "log line 0050 edited".to_owned();
        let edited = lines.join("\n");
        assert_eq!(
            editable.update(&mut typesetter, &edited, &font, Some(400.0)),
            1
        );

        // Appending two lines reshapes only the two new paragraphs.
        lines.push("log line 0100".to_owned());
        lines.push("log line 0101".to_owned());
        let appended = lines.join("\n");
        assert_eq!(
            editable.update(&mut typesetter, &appended, &font, Some(400.0)),
            2
        );
        assert_eq!(editable.logical_line_tops().len(), 102);

        // Viewport band slices only the paragraphs inside the band.
        let band_top = 40.0 * line_h;
        let band_bot = 45.0 * line_h;
        let band_lines = editable.logical_line_tops_in_band(Some((band_top, band_bot)));
        assert!(band_lines.len() <= 7, "got {} lines", band_lines.len());
        let band_set = editable.runs_in_band(Some((band_top, band_bot)));
        assert!(!band_set.runs.is_empty());
        assert!(
            band_set
                .runs
                .iter()
                .all(|run| run.bottom >= band_top && run.top <= band_bot)
        );

        // Empty paragraphs report the full line height instead of a 1 px floor.
        let with_blank = typesetter.editable_in("first\n\nthird", &font, Some(400.0));
        let tops = with_blank.logical_line_tops();
        assert_eq!(tops.len(), 3);
        let blank_height = tops[1].2 - tops[1].1;
        let first_height = tops[0].2 - tops[0].1;
        assert!(
            (blank_height - first_height).abs() < 1.0,
            "blank line height {blank_height} vs first line {first_height}"
        );
    }

    #[test]
    fn editable_styled_shapes_spans_incrementally_and_shifts_spots() {
        let mut typesetter = Typesetter::default();
        let text = "plain line\nbold word";
        let bold_start = "plain line\n".len();
        let span = StyleSpan {
            range: bold_start..(bold_start + 4),
            weight: Some(Weight::BOLD),
            italic: false,
            monospace: false,
        };
        let mut editable =
            typesetter.editable_in_styled(text, &Font::BODY, None, std::slice::from_ref(&span));
        let set = editable.runs_in_band(None);
        assert!(
            set.spots
                .iter()
                .any(|spot| spot.text.start >= bold_start && spot.text.end <= bold_start + 4),
            "runs_in_band must expose byte-shifted spots for second paragraph"
        );
        // Updating with identical text and spans reshapes 0 paragraphs.
        assert_eq!(
            editable.update_styled(&mut typesetter, text, &Font::BODY, None, &[span]),
            0
        );
        // Changing only the second paragraph's span reshapes only 1 paragraph.
        let mono_span = StyleSpan {
            range: bold_start..(bold_start + 4),
            weight: None,
            italic: false,
            monospace: true,
        };
        assert_eq!(
            editable.update_styled(&mut typesetter, text, &Font::BODY, None, &[mono_span]),
            1
        );
    }

    #[test]
    fn runs_in_band_retains_lines_whose_ascenders_or_descenders_enter_band() {
        let mut typesetter = Typesetter::default();
        let editable = typesetter.editable_in("Hg\nHg\nHg", &Font::BODY, Some(400.0));
        let full = editable.runs_in_band(None);
        assert_eq!(full.runs.len(), 3);

        let middle_run = &full.runs[1];
        let baseline = middle_run.glyphs[0].y;
        let middle_spot = full
            .spots
            .iter()
            .find(|spot| spot.top <= baseline && baseline <= spot.bottom)
            .expect("spot for middle line");
        assert!(middle_spot.top + 2.0 < baseline);
        assert!(baseline + 2.0 < middle_spot.bottom);

        // Band intersecting only the ascender region above the middle baseline.
        let ascender_band = (middle_spot.top, baseline - 1.0);
        let ascender_set = editable.runs_in_band(Some(ascender_band));
        assert!(
            ascender_set
                .runs
                .iter()
                .any(|run| (run.glyphs[0].y - baseline).abs() < 0.01),
            "middle line ascender must not be culled when baseline lies below band"
        );

        // Band intersecting only the descender region below the middle baseline.
        let descender_band = (baseline + 1.0, middle_spot.bottom);
        let descender_set = editable.runs_in_band(Some(descender_band));
        assert!(
            descender_set
                .runs
                .iter()
                .any(|run| (run.glyphs[0].y - baseline).abs() < 0.01),
            "middle line descender must not be culled when baseline lies above band"
        );

        // Band strictly below the middle line must exclude it.
        let below_set = editable.runs_in_band(Some((middle_spot.bottom + 1.0, editable.height())));
        assert!(
            below_set
                .runs
                .iter()
                .all(|run| (run.glyphs[0].y - baseline).abs() > 0.5),
            "middle line must be culled when band starts past its line bottom"
        );
    }
}
