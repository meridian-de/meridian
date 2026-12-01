//! Text and text fields measured, set and fitted to their room.

use meridian_text::{Breaks, Justify, Set, StyleSpan, Typesetter};

use crate::{
    entry::{self, Field},
    tree::Text,
    view::{Align, Axis, Label, TextSpan},
};

fn style_spans(spans: &[TextSpan]) -> Vec<StyleSpan> {
    spans
        .iter()
        .filter(|span| span.weight.is_some() || span.italic || span.monospace)
        .map(|span| StyleSpan {
            range: span.range.clone(),
            weight: span.weight,
            italic: span.italic,
            monospace: span.monospace,
        })
        .collect()
}

impl Field {
    pub(super) fn measure(
        &mut self,
        axis: Axis,
        for_size: Option<f32>,
        typesetter: &mut Typesetter,
    ) -> (f32, f32) {
        match axis {
            Axis::Across if self.natural_width => {
                let shown = self.shown().into_owned();
                let natural = typesetter
                    .editable_in(&shown, &self.font, None)
                    .set
                    .width
                    .ceil();
                let least = if self.lines {
                    typesetter
                        .narrowest(&shown, &self.font, Breaks::Anywhere)
                        .ceil()
                        .min(natural)
                } else {
                    natural
                };
                (least, natural)
            }
            Axis::Across => entry::WIDTH,
            Axis::Down if self.lines => {
                if let Some(width) = for_size {
                    let gutter = self.gutter_width(typesetter);
                    self.wrap_in((width - gutter).max(1.0));
                }
                let line = typesetter.editable("", &self.font).set.height;
                let height = self.line(typesetter).set.height.max(line);
                if self.natural_width {
                    (height, height)
                } else {
                    (line, height)
                }
            }
            Axis::Down => {
                let height = self.line(typesetter).set.height;
                (height, height)
            }
        }
    }
}

impl Text {
    fn whole(&mut self, typesetter: &mut Typesetter) -> &Set {
        let Self {
            label, font, whole, ..
        } = self;
        whole.get_or_insert_with(|| {
            let styled = style_spans(&label.spans);
            let set = if styled.is_empty() {
                typesetter.set(&label.text, font, None)
            } else {
                typesetter.set_styled(&label.text, font, None, &styled)
            };
            let Some(largest) = label.fitting else {
                return set;
            };
            let wide = if set.width > 0.0 {
                set.height / set.width
            } else {
                1.0
            };
            *font = font.clone().pixel_size(largest * wide.min(1.0));
            if styled.is_empty() {
                typesetter.set(&label.text, font, None)
            } else {
                typesetter.set_styled(&label.text, font, None, &styled)
            }
        })
    }

    /// Measures are rounded up to whole pixels, so that text given its
    /// natural room on whole pixels is never cut short.
    /// A wrapped label is as tall as it is wrapped to the width it is
    /// measured for.
    pub(super) fn measure(
        &mut self,
        axis: Axis,
        for_size: Option<f32>,
        typesetter: &mut Typesetter,
    ) -> (f32, f32) {
        match axis {
            Axis::Down => {
                let height = match for_size {
                    Some(width) if self.label.wrap => {
                        self.fit(width, typesetter);
                        self.shown().map_or(0.0, |set| set.height)
                    }
                    _ => self.whole(typesetter).height,
                };
                (height.ceil(), height.ceil())
            }
            Axis::Across => {
                let natural = self.whole(typesetter).width.ceil();
                let least = if self.label.ellipsize || self.label.lines.is_some() {
                    // Cut short to no room, a line with anything in it is
                    // its ellipsis.
                    if natural > 0.0 {
                        typesetter.ellipsis(&self.font)
                    } else {
                        0.0
                    }
                } else if self.label.wrap {
                    let breaks = if self.label.whole_words {
                        Breaks::BetweenWords
                    } else {
                        Breaks::Anywhere
                    };
                    typesetter.narrowest(&self.label.text, &self.font, breaks)
                } else {
                    natural
                };
                let least = least.ceil().min(natural);
                let widest = self.label.widest.unwrap_or(f32::INFINITY);
                (least, natural.min(widest).max(least))
            }
        }
    }

    pub(super) fn fit(&mut self, width: f32, typesetter: &mut Typesetter) {
        let natural = self.whole(typesetter).width.ceil();
        let fits_whole = width >= natural
            && (!self.label.wrap
                || (!self.label.centred
                    && !self.label.text.contains('\n')
                    && self.label.lines.is_none_or(|n| n >= 1)));
        if (!self.label.wrap && !self.label.ellipsize) || fits_whole {
            self.fitted = None;
        } else if self
            .fitted
            .as_ref()
            .is_none_or(|(fitted, _)| fitted.to_bits() != width.to_bits())
        {
            let Label {
                text,
                wrap,
                centred,
                lines,
                in_middle,
                whole_words,
                spans,
                ..
            } = &self.label;
            let styled = style_spans(spans);
            let set = if !styled.is_empty() {
                if *wrap {
                    let justify = if *centred {
                        Justify::Centre
                    } else {
                        Justify::Start
                    };
                    let breaks = if *whole_words {
                        Breaks::BetweenWords
                    } else {
                        Breaks::Anywhere
                    };
                    typesetter.wrapped_styled(
                        text,
                        &self.font,
                        width,
                        *lines,
                        (justify, breaks),
                        &styled,
                    )
                } else {
                    typesetter.set_styled(text, &self.font, Some(width), &styled)
                }
            } else if *wrap {
                let justify = if *centred {
                    Justify::Centre
                } else {
                    Justify::Start
                };
                let breaks = if *whole_words {
                    Breaks::BetweenWords
                } else {
                    Breaks::Anywhere
                };
                if *in_middle {
                    typesetter.wrapped_cut_in_middle(
                        text,
                        &self.font,
                        width,
                        *lines,
                        (justify, breaks),
                    )
                } else {
                    typesetter.wrapped(text, &self.font, width, *lines, (justify, breaks))
                }
            } else if *in_middle {
                typesetter.set_cut_in_middle(text, &self.font, width)
            } else {
                typesetter.set(text, &self.font, Some(width))
            };
            self.fitted = Some((width, set));
        }
    }

    pub(crate) fn shown(&self) -> Option<&Set> {
        self.fitted
            .as_ref()
            .map(|(_, set)| set)
            .or(self.whole.as_ref())
    }

    /// Where its text is drawn from in a place `width` by `height`, put
    /// along it as `aligned` says.
    pub(crate) fn origin(&self, width: f32, height: f32, aligned: Align) -> Option<(f32, f32)> {
        let set = self.shown()?;
        let room = width - set.width;
        let x = match aligned {
            Align::Start => 0.0,
            Align::End => room.floor(),
            Align::Center | Align::Fill => (room / 2.0).floor(),
            Align::Fraction(share) => (room * share.clamp(0.0, 1.0)).floor(),
        };
        Some((x, ((height - set.height) / 2.0).floor()))
    }

    pub(crate) fn link_at(&self, (x, y): (f32, f32)) -> Option<usize> {
        let spot = self.shown()?.spots.iter().find(|spot| {
            !spot.text.is_empty()
                && (spot.left..spot.right).contains(&x)
                && (spot.top..spot.bottom).contains(&y)
        })?;
        self.label
            .links
            .iter()
            .position(|link| link.start <= spot.text.start && spot.text.end <= link.end)
    }

    pub(crate) fn byte_at(&self, (x, y): (f32, f32)) -> usize {
        let Some(set) = self.shown() else {
            return 0;
        };
        let spots: Vec<_> = set
            .spots
            .iter()
            .filter(|spot| !spot.text.is_empty())
            .collect();
        if spots.is_empty() {
            return 0;
        }
        let mut nearest_line = f32::INFINITY;
        let mut best_line_top = spots[0].top;
        for spot in &spots {
            let gap = if y < spot.top {
                spot.top - y
            } else if y > spot.bottom {
                y - spot.bottom
            } else {
                0.0
            };
            if gap < nearest_line {
                nearest_line = gap;
                best_line_top = spot.top;
            }
        }
        let line: Vec<_> = spots
            .into_iter()
            .filter(|spot| (spot.top - best_line_top).abs() < 1.0)
            .collect();
        let mut best = line[0];
        let mut nearest_col = f32::INFINITY;
        for spot in line {
            let gap = if x < spot.left {
                spot.left - x
            } else if x > spot.right {
                x - spot.right
            } else {
                0.0
            };
            if gap < nearest_col {
                nearest_col = gap;
                best = spot;
            }
        }
        let mid = f32::midpoint(best.left, best.right);
        if x >= mid {
            best.text.end.min(self.label.text.len())
        } else {
            best.text.start.min(self.label.text.len())
        }
    }

    pub(crate) fn point(&mut self, (x, y): (f32, f32), extend: bool) {
        let at = self.byte_at((x, y));
        let anchor = if extend {
            self.selection.map_or(at, |(anchor, _)| anchor)
        } else {
            at
        };
        self.selection = Some((anchor, at));
    }

    pub(crate) fn select_word(&mut self) {
        let text = self.label.text.as_str();
        let at = self.selection.map_or(0, |(_, caret)| caret.min(text.len()));
        if text.is_empty() {
            self.selection = None;
            return;
        }
        let is_word = |c: char| c.is_alphanumeric() || c == '_';
        let start = text[..at]
            .char_indices()
            .rev()
            .take_while(|&(_, c)| is_word(c))
            .last()
            .map_or(at, |(idx, _)| idx);
        let end = text[at..]
            .char_indices()
            .take_while(|&(_, c)| is_word(c))
            .last()
            .map_or(at, |(idx, c)| at + idx + c.len_utf8());
        if start < end {
            self.selection = Some((start, end));
        }
    }

    pub(crate) fn selected_range(&self) -> Option<std::ops::Range<usize>> {
        let (anchor, caret) = self.selection?;
        let len = self.label.text.len();
        let (start, end) = (anchor.min(caret).min(len), anchor.max(caret).min(len));
        (start < end).then_some(start..end)
    }

    pub(crate) fn selected_text(&self) -> Option<String> {
        let range = self.selected_range()?;
        self.label.text.get(range).map(str::to_owned)
    }

    pub(crate) fn selection_boxes(&self) -> Vec<[f32; 4]> {
        let (Some(range), Some(set)) = (self.selected_range(), self.shown()) else {
            return Vec::new();
        };
        let mut boxes: Vec<[f32; 4]> = Vec::new();
        for spot in &set.spots {
            if spot.text.is_empty() || spot.text.end <= range.start || spot.text.start >= range.end
            {
                continue;
            }
            if let Some(last) = boxes.last_mut()
                && (last[1] - spot.top).abs() < 1.0
                && (last[3] - spot.bottom).abs() < 1.0
            {
                last[0] = last[0].min(spot.left);
                last[2] = last[2].max(spot.right);
            } else {
                boxes.push([spot.left, spot.top, spot.right, spot.bottom]);
            }
        }
        boxes
    }

    pub(crate) fn key(&mut self, keystroke: &crate::view::Keystroke) -> LabelKey {
        if !keystroke.pressed {
            return LabelKey::Passed;
        }
        let mods = &keystroke.modifiers;
        let ctrl = mods.control && !mods.alt && !mods.logo;
        let sym = keystroke.latin_keysym.unwrap_or(keystroke.keysym);
        if ctrl && matches!(sym, crate::Keysym::c | crate::Keysym::C) {
            return self
                .selected_text()
                .map_or(LabelKey::Passed, LabelKey::Copy);
        }
        if ctrl && matches!(sym, crate::Keysym::a | crate::Keysym::A) {
            self.selection = Some((0, self.label.text.len()));
            return LabelKey::Changed;
        }
        if keystroke.keysym == crate::Keysym::Escape && self.selected_range().is_some() {
            self.selection = None;
            return LabelKey::Changed;
        }
        if mods.shift && !mods.alt && !mods.logo {
            return self.shift_extend(keystroke.keysym, mods.control);
        }
        LabelKey::Passed
    }

    fn shift_extend(&mut self, keysym: crate::Keysym, by_word: bool) -> LabelKey {
        let text = self.label.text.as_str();
        let (anchor, caret) = self.selection.unwrap_or((0, 0));
        let caret = caret.min(text.len());
        let next = match keysym {
            crate::Keysym::Left | crate::Keysym::KP_Left if by_word => {
                prev_word_boundary(text, caret)
            }
            crate::Keysym::Right | crate::Keysym::KP_Right if by_word => {
                next_word_boundary(text, caret)
            }
            crate::Keysym::Left | crate::Keysym::KP_Left => text[..caret]
                .char_indices()
                .next_back()
                .map_or(0, |(idx, _)| idx),
            crate::Keysym::Right | crate::Keysym::KP_Right => text[caret..]
                .chars()
                .next()
                .map_or(text.len(), |c| caret + c.len_utf8()),
            crate::Keysym::Up | crate::Keysym::KP_Up if !by_word => {
                self.vertical_caret(caret, false)
            }
            crate::Keysym::Down | crate::Keysym::KP_Down if !by_word => {
                self.vertical_caret(caret, true)
            }
            crate::Keysym::Home | crate::Keysym::KP_Home => 0,
            crate::Keysym::End | crate::Keysym::KP_End => text.len(),
            _ => return LabelKey::Passed,
        };
        self.selection = Some((anchor, next));
        LabelKey::Changed
    }

    fn vertical_caret(&self, caret: usize, down: bool) -> usize {
        let Some(set) = self.shown() else {
            return if down { self.label.text.len() } else { 0 };
        };
        let mut lines: Vec<(f32, f32)> = Vec::new();
        for spot in &set.spots {
            if !lines.iter().any(|&(top, _)| (top - spot.top).abs() < 1.0) {
                lines.push((spot.top, spot.bottom));
            }
        }
        lines.sort_by(|a, b| a.0.total_cmp(&b.0));
        if lines.is_empty() {
            return if down { self.label.text.len() } else { 0 };
        }
        let current = set
            .spots
            .iter()
            .find(|spot| spot.text.start <= caret && caret <= spot.text.end)
            .or_else(|| set.spots.iter().rfind(|spot| spot.text.end <= caret))
            .or_else(|| set.spots.first());
        let Some(spot) = current else {
            return if down { self.label.text.len() } else { 0 };
        };
        let x = if caret <= spot.text.start {
            spot.left
        } else {
            spot.right
        };
        let line_idx = lines
            .iter()
            .position(|&(top, _)| (top - spot.top).abs() < 1.0)
            .unwrap_or(0);
        let target = if down {
            if line_idx + 1 >= lines.len() {
                return self.label.text.len();
            }
            lines[line_idx + 1]
        } else {
            if line_idx == 0 {
                return 0;
            }
            lines[line_idx - 1]
        };
        self.byte_at((x, f32::midpoint(target.0, target.1)))
    }
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn prev_word_boundary(text: &str, caret: usize) -> usize {
    let mut chars = text[..caret].char_indices().rev().peekable();
    while chars.peek().is_some_and(|&(_, c)| !is_word_char(c)) {
        chars.next();
    }
    let mut boundary = chars.peek().map_or(0, |&(idx, _)| idx);
    for (idx, c) in chars {
        if !is_word_char(c) {
            break;
        }
        boundary = idx;
    }
    boundary
}

fn next_word_boundary(text: &str, caret: usize) -> usize {
    let mut chars = text[caret..].char_indices().peekable();
    while chars.peek().is_some_and(|&(_, c)| !is_word_char(c)) {
        chars.next();
    }
    let mut end = text.len();
    for (rel, c) in chars {
        if !is_word_char(c) {
            return caret + rel;
        }
        end = caret + rel + c.len_utf8();
    }
    end
}

pub(crate) enum LabelKey {
    Passed,
    Changed,
    Copy(String),
}
