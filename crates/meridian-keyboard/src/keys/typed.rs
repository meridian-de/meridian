//! Words tapped out letter by letter: while one is typed the strip offers
//! the words it may go on to or have been meant as, and space corrects
//! one the words do not know to the likeliest, which the strip shows in
//! bold. Text typed in place of other, a word glided, tapped on the strip
//! or corrected, is put back by Backspace right after, and punctuation
//! right after a word given its space takes the place of the space. The
//! word typed is read from the field's text before the cursor, so none of
//! it is offered where a field does not tell its text, nor in fields for
//! secrets, numbers, addresses or terminals.

use super::{Keys, strip::Strip};
use crate::seat::Field;

/// What takes the place of the space after a word given one.
const CLOSING: [char; 6] = ['.', ',', '!', '?', ';', ':'];
const OFFERED: usize = 2;

/// Text typed in place of other, which Backspace right after puts back.
pub struct Replaced {
    typed: String,
    was: String,
    spaced: bool,
}

impl Keys {
    pub(super) fn replace(&mut self, deleting: &str, typed: String, was: String, spaced: bool) {
        self.seat.replace_before(deleting, &typed);
        self.took(&typed);
        self.strip = None;
        self.replaced = Some(Replaced { typed, was, spaced });
    }

    pub(super) fn still_replaced(&mut self) -> Option<(String, String)> {
        let replaced = self.replaced.take()?;
        let field = self.seat.field();
        (!field.active || !field.tells_text || field.before.ends_with(&replaced.typed))
            .then_some((replaced.typed, replaced.was))
    }

    pub(super) fn take_back(&mut self) -> bool {
        let Some((typed, was)) = self.still_replaced() else {
            return false;
        };
        self.seat.replace_before(&typed, &was);
        self.took(&was);
        true
    }

    pub(super) fn type_tapped(&mut self, text: &str) {
        let mut characters = text.chars();
        let closing = characters
            .next()
            .is_some_and(|first| CLOSING.contains(&first))
            && characters.next().is_none();
        let spaced = self
            .replaced
            .as_ref()
            .is_some_and(|replaced| replaced.spaced);
        if closing && spaced && self.still_replaced().is_some() {
            self.seat.replace_before(" ", text);
            self.took(text);
        } else {
            self.type_text(text);
        }
    }

    pub(super) fn type_space(&mut self) {
        let corrected = self.strip.as_ref().and_then(Strip::correction);
        match corrected {
            Some(corrected) => {
                let word = self.word.clone();
                self.replace(&word, format!("{corrected} "), format!("{word} "), false);
            }
            None => self.type_text(" "),
        }
    }

    pub(super) fn follow_word(&mut self, field: &Field) {
        let replaced = self.replaced.as_ref().is_some_and(|replaced| {
            !field.active || !field.tells_text || field.before.ends_with(&replaced.typed)
        });
        if replaced {
            return;
        }
        self.replaced = None;
        self.word = if field.active && field.tells_text && field.words {
            word_before(&field.before)
        } else {
            String::new()
        };
        self.offer();
    }

    pub(super) fn offer(&mut self) {
        self.strip = None;
        let completes = self.kept.completes();
        let corrects = self.kept.corrects();
        if self.word.is_empty() || !(completes || corrects) {
            return;
        }
        let Some((words, letters)) = self.words.as_ref().zip(self.letters()) else {
            return;
        };
        let corrections = words.corrections(&self.word, &letters, OFFERED + 1);
        let correction = corrections
            .first()
            .filter(|likeliest| corrects && words.corrects(&self.word) && **likeliest != self.word)
            .cloned();
        let mut offered: Vec<String> = correction.iter().cloned().collect();
        if completes {
            let likely = corrections
                .into_iter()
                .chain(words.complete(&self.word, OFFERED + 1));
            for word in likely {
                if offered.len() == OFFERED {
                    break;
                }
                if word.to_lowercase() != self.word.to_lowercase() && !offered.contains(&word) {
                    offered.push(word);
                }
            }
        } else if correction.is_none() {
            return;
        }
        self.strip = Some(Strip::typed(
            self.word.clone(),
            offered,
            correction.is_some(),
        ));
    }
}

fn word_before(before: &str) -> String {
    let start = before
        .char_indices()
        .rev()
        .take_while(|&(_, character)| character.is_alphabetic() || character == '\'')
        .last()
        .map_or(before.len(), |(at, _)| at);
    before[start..].trim_start_matches('\'').to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_word_before_the_cursor_is_its_letters_and_apostrophes() {
        assert_eq!(word_before("say hel"), "hel");
        assert_eq!(word_before("it's don't"), "don't");
        assert_eq!(word_before("'quoted"), "quoted");
        assert_eq!(word_before("end. "), "");
        assert_eq!(word_before("слово"), "слово");
        assert_eq!(word_before(""), "");
    }
}
