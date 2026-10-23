//! The strip of words in the toolbar's place after a glide: the word it
//! typed in the middle, the next likeliest beside it. A tap on one beside
//! types it in place of the one in the middle, and the toolbar's buttons
//! come back with the next key. A long press keeps a word the lists do not
//! have among the user's own.

use std::rc::Rc;

use meridian_toolkit::{View, empty, row, style::Style};

use super::{Keys, Message, look};

const TYPED: usize = 1;

pub struct Strip {
    /// Left to right, any of them missing but the one typed.
    pub words: [Option<String>; 3],
    /// A space was typed before the word, and goes before another tapped.
    pub lead: bool,
}

impl Strip {
    /// After a glide that typed the first of `found`, with a space before
    /// it when `lead`.
    pub fn glided(found: Vec<String>, lead: bool) -> Self {
        let mut found = found.into_iter();
        let typed = found.next();
        Self {
            words: [found.next(), typed, found.next()],
            lead,
        }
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
                    index == TYPED,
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
        let Some(word) = strip.words.get(index).cloned().flatten() else {
            return;
        };
        if index == TYPED || !self.take_back_glide() {
            return;
        }
        self.type_word(&word, strip.lead);
        strip.words.swap(TYPED, index);
        self.strip = Some(strip);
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
