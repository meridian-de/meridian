//! Glides: a finger moving off the letter it came down on traces a word
//! over the letters, typed as it lifts with a space after it, one before
//! it where the text would run on, and a capital where a sentence starts.
//! Backspace right after takes the word back, and punctuation takes the
//! place of its space. The words are those of the layout's language, read
//! on another thread as the layout changes. A trail in the accent follows
//! the finger, thinning and fading behind it.

use std::rc::Rc;

use meridian_toolkit::{
    Paint, Segment, Spring, Trace, View, path,
    style::{Style, alpha},
};
use meridian_typing::Modifiers;
use meridian_words::{Keys as Letters, Lexicon, capitalized};

use super::{Keys, Message, Shift, look, press::Press, strip::Strip};
use crate::layout::Action;

const GLIDE_FROM: f32 = 0.5;
const TRAIL: f32 = 2.5;
const TRAIL_WIDTH: f32 = 8.0;
const TRAIL_PIECES: usize = 6;
const STRIP: usize = 3;
const OPENING: [char; 11] = ['(', '[', '{', '"', '\'', '«', '„', '“', '‘', '¿', '¡'];
/// What takes the place of the space after a glided word.
const CLOSING: [char; 6] = ['.', ',', '!', '?', ';', ':'];

impl Keys {
    pub(super) fn read_words(&mut self) {
        let Some(layout) = self
            .layouts
            .names
            .get(self.layouts.active.max(1) - 1)
            .cloned()
        else {
            return;
        };
        if self.words_of.as_ref() == Some(&layout) {
            return;
        }
        self.words_of = Some(layout.clone());
        self.words = None;
        let sender = self.sender.clone();
        let own = self.kept.own_words();
        glib::spawn_future_local(async move {
            let read = layout.clone();
            let words = gio::spawn_blocking(move || {
                let mut words = Lexicon::of_layout(&read)?;
                for word in &own {
                    words.add(word);
                }
                Some(words)
            })
            .await
            .ok()
            .flatten();
            if words.is_none() {
                tracing::info!("no words for the layout {layout}: the letters glide no words");
            }
            sender.send(Message::Words(layout, words.map(Rc::new)));
        });
    }

    pub(super) fn take_words(&mut self, layout: &str, words: Option<Rc<Lexicon>>) {
        if self.words_of.as_deref() == Some(layout) {
            self.words = words;
        }
    }

    pub(super) fn glides_from(&self, key: usize, away: f32) -> bool {
        letter(&self.grid.keys[key].key.action).is_some()
            && self
                .key_width(key)
                .is_some_and(|width| away > GLIDE_FROM * width)
            && self.words.is_some()
            && self.modifiers_held() == Modifiers::NONE
            && !self.seat.field().secret
            && self.kept.glides()
    }

    pub(super) fn begin_glide(&mut self, at: (f32, f32)) {
        let Some(press) = self.presses.first_mut() else {
            return;
        };
        press.gliding = true;
        press.done = true;
        press.held = None;
        press.path.push(at);
        if let Some(key) = press.key {
            self.let_go_of_key(key);
        }
    }

    pub(super) fn end_glide(&mut self, press: &Press) {
        let found = self
            .words
            .as_ref()
            .zip(self.letters())
            .map(|(words, letters)| words.glide(&press.path, &letters, STRIP))
            .unwrap_or_default();
        if found.is_empty() {
            if let Some(key) = press.key {
                self.type_key(key, 0);
            }
            return;
        }
        // In capitals while shift is, with a capital while it is on for a
        // letter, and after a space unless the text before the cursor ends
        // in one or opens there.
        let found: Vec<String> = found
            .iter()
            .map(|word| {
                if self.shift == Shift::Locked {
                    word.to_uppercase()
                } else if self.upper() {
                    capitalized(word)
                } else {
                    word.clone()
                }
            })
            .collect();
        let lead = self
            .last_before()
            .is_some_and(|last| !last.is_whitespace() && !OPENING.contains(&last));
        self.type_word(&found[0], lead);
        self.strip = Some(Strip::glided(found, lead));
    }

    pub(super) fn type_word(&mut self, word: &str, lead: bool) {
        let text = if lead {
            format!(" {word} ")
        } else {
            format!("{word} ")
        };
        self.type_text(&text);
        self.glided = Some(text);
    }

    fn last_before(&self) -> Option<char> {
        let field = self.seat.field();
        if field.active {
            field.before.chars().next_back()
        } else {
            self.last_typed
        }
    }

    fn still_glided(&mut self) -> Option<String> {
        let glided = self.glided.take()?;
        let field = self.seat.field();
        (!field.active || field.before.ends_with(&glided)).then_some(glided)
    }

    pub(super) fn take_back_glide(&mut self) -> bool {
        let Some(glided) = self.still_glided() else {
            return false;
        };
        self.seat.delete_before(&glided);
        true
    }

    pub(super) fn close_up(&mut self, text: &str) {
        let mut characters = text.chars();
        let closing = characters
            .next()
            .is_some_and(|first| CLOSING.contains(&first))
            && characters.next().is_none();
        if closing && self.still_glided().is_some() {
            self.seat.delete_before(" ");
        }
    }

    fn letters(&self) -> Option<Letters> {
        let mut letters: Option<Letters> = None;
        for (index, placed) in self.grid.keys.iter().enumerate() {
            let (Some(letter), Some(width), Some((x, y, w, h))) = (
                letter(&placed.key.action),
                self.key_width(index),
                self.key_place(index),
            ) else {
                continue;
            };
            letters
                .get_or_insert_with(|| Letters::new(width))
                .place(letter, (x + w / 2.0, y + h / 2.0));
        }
        letters
    }

    pub(super) fn key_width(&self, index: usize) -> Option<f32> {
        self.key_place(index)
            .map(|(_, _, width, _)| width + 2.0 * look::KEY_MARGIN)
    }

    pub(super) fn trail(&self, style: &Style) -> Vec<View<Message>> {
        let Some(press) = self.presses.iter().find(|press| press.gliding) else {
            return Vec::new();
        };
        let Some(letter) = press.key.and_then(|key| self.key_width(key)) else {
            return Vec::new();
        };
        if !self.kept.glide_trail() {
            return Vec::new();
        }
        let points = behind(&press.path, TRAIL * letter);
        let last = points.len().saturating_sub(1);
        let (width, height) = self.grid.size;
        (0..TRAIL_PIECES)
            .filter_map(|piece| {
                let (from, to) = (
                    piece * last / TRAIL_PIECES,
                    (piece + 1) * last / TRAIL_PIECES,
                );
                if to <= from {
                    return None;
                }
                let segments = (from..=to)
                    .map(|at| {
                        let (x, y) = (points[at].0 / width, points[at].1 / height);
                        if at == from {
                            Segment::Move(x, y)
                        } else {
                            Segment::Line(x, y)
                        }
                    })
                    .collect();
                let share = (piece + 1) as f32 / TRAIL_PIECES as f32;
                let paint = Paint::Color(alpha(style.accent.background, share));
                Some(
                    path(segments, Trace::Line(TRAIL_WIDTH * share, paint))
                        .key(("trail", piece))
                        .animate(Spring::QUICK),
                )
            })
            .collect()
    }
}

fn letter(action: &Action) -> Option<char> {
    let Action::Text { plain, .. } = action else {
        return None;
    };
    let mut characters = plain.chars();
    let letter = characters.next().filter(|first| first.is_alphabetic())?;
    characters.next().is_none().then_some(letter)
}

fn behind(path: &[(f32, f32)], length: f32) -> &[(f32, f32)] {
    let mut start = path.len().saturating_sub(1);
    let mut along = 0.0;
    while start > 0 && along < length {
        let (one, other) = (path[start], path[start - 1]);
        along += (one.0 - other.0).hypot(one.1 - other.1);
        start -= 1;
    }
    &path[start..]
}
