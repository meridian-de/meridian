//! The strip of words in the toolbar's place: after a glide the word it
//! typed in the middle and the next likeliest beside it, and while a word
//! is typed the word in the middle and what it may be beside it. A tap on
//! one beside types it in place of the one in the middle; after a glide
//! the toolbar's buttons come back with the next key, and while typing
//! once the word ends. A long press keeps a word the lists do not have
//! among the user's own.

use std::rc::Rc;

use meridian_toolkit::{View, empty, row, style::Style};

use super::{Keys, Message, glide::spaced, look};

const TYPED: usize = 1;

pub struct Strip {
    words: [Option<String>; 3],
    offered: Offered,
    bold: usize,
}

enum Offered {
    Glide { lead: bool },
    Word,
}

impl Strip {
    /// After a glide that typed the first of `found`, with a space before
    /// it when `lead`.
    pub fn after_glide(found: Vec<String>, lead: bool) -> Self {
        let mut found = found.into_iter();
        let typed = found.next();
        Self {
            words: [found.next(), typed, found.next()],
            offered: Offered::Glide { lead },
            bold: TYPED,
        }
    }

    /// While `word` is typed, with `offered` beside it, the first of them
    /// what space corrects it to when `corrected`.
    pub fn typed(word: String, offered: Vec<String>, corrected: bool) -> Self {
        let mut offered = offered.into_iter();
        Self {
            words: [offered.next(), Some(word), offered.next()],
            offered: Offered::Word,
            bold: if corrected { 0 } else { TYPED },
        }
    }

    pub fn glided(&self) -> bool {
        matches!(self.offered, Offered::Glide { .. })
    }

    /// What space corrects the word typed to.
    pub fn correction(&self) -> Option<String> {
        if self.bold == TYPED {
            return None;
        }
        self.words[self.bold].clone()
    }

    pub fn view(&self, style: &Style) -> View<Message> {
        row(self
            .words
            .iter()
            .enumerate()
            .map(|(index, word)| match word {
                Some(word) => look::strip_word(
                    style,
                    word,
                    index == self.bold,
                    Message::Pick(index),
                    Message::Keep(index),
                ),
                None => empty().expand(true, false),
            }))
        .homogeneous()
        .spacing(look::TOOL_SPACING)
    }
}

impl Keys {
    pub(super) fn pick(&mut self, index: usize) {
        let Some(mut strip) = self.strip.take() else {
            return;
        };
        let Some(picked) = strip.words.get(index).cloned().flatten() else {
            return;
        };
        match strip.offered {
            Offered::Glide { .. } if index == TYPED => {}
            Offered::Glide { lead } => {
                let Some((glided, was)) = self.still_replaced() else {
                    return;
                };
                self.replace(&glided, spaced(&picked, lead), was, true);
                strip.words.swap(TYPED, index);
                self.strip = Some(strip);
            }
            Offered::Word if index == TYPED => self.type_text(" "),
            Offered::Word => {
                let word = self.word.clone();
                self.replace(&word, spaced(&picked, false), word.clone(), true);
            }
        }
    }

    pub(super) fn keep(&mut self, index: usize) {
        let Some(word) = self
            .strip
            .as_ref()
            .and_then(|strip| strip.words.get(index).cloned().flatten())
        else {
            return;
        };
        let Some(words) = &mut self.words else {
            return;
        };
        if words.knows(&word) {
            return;
        }
        Rc::make_mut(words).add(&word);
        self.kept.keep_word(&word);
        self.offer();
    }

    pub(super) fn follow_own_words(&mut self) {
        let Some(words) = &mut self.words else {
            return;
        };
        let kept = self.kept.own_words();
        let own: Vec<String> = words.own().map(str::to_owned).collect();
        if own.iter().all(|word| kept.contains(word)) && kept.iter().all(|word| own.contains(word))
        {
            return;
        }
        let words = Rc::make_mut(words);
        for word in own.iter().filter(|word| !kept.contains(word)) {
            words.remove(word);
        }
        for word in kept.iter().filter(|word| !own.contains(word)) {
            words.add(word);
        }
    }
}
