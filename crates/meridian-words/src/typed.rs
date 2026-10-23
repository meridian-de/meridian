//! The word a typed one most likely was.

use crate::{Lexicon, cased_as, fold, keys::Keys};

const NEIGHBOUR: f32 = 0.4;
const OTHER: f32 = 1.0;
const SPARE: f32 = 1.0;
const SWAPPED: f32 = 0.8;
const TOUCHING: f32 = 1.3;
const RARITY: f32 = 2.0;

impl Lexicon {
    /// Up to `count` words `typed` most likely was, the likeliest first, in
    /// the case it was typed in; itself among them when it is a word.
    pub fn corrections(&self, typed: &str, keys: &Keys, count: usize) -> Vec<String> {
        let mut mistakes = Mistakes::new(typed, keys);
        let length = mistakes.typed.len();
        if length == 0 {
            return Vec::new();
        }
        let most = allowed(length);
        let mut found: Vec<(f32, &str)> = Vec::new();
        // In the order of their spelling, words beginning alike follow
        // each other: they share the rows of what they begin with, and once
        // a beginning is past the mistakes allowed, every word after it
        // beginning so is too.
        let mut next = 0;
        while let Some(&index) = self.folded.get(next) {
            let word = &self.words[index];
            mistakes.begin(&word.folded);
            match mistakes.advance(most) {
                Reach::Past(beginning) => {
                    let end = word
                        .folded
                        .char_indices()
                        .nth(beginning)
                        .map_or(word.folded.len(), |(at, _)| at);
                    next += self.beginning_so(next, &word.folded[..end]);
                    continue;
                }
                Reach::Made(made) => {
                    if made <= most && word.length.abs_diff(length) as f32 <= most / SPARE {
                        found.push((made + (1.0 - word.weight) * RARITY, word.text.as_str()));
                    }
                }
            }
            next += 1;
        }
        found.sort_by(|one, other| one.0.total_cmp(&other.0));
        let mut words: Vec<String> = Vec::new();
        for (_, word) in found {
            let cased = cased_as(typed, word);
            if !words.contains(&cased) {
                words.push(cased);
            }
            if words.len() == count {
                break;
            }
        }
        words
    }

    fn beginning_so(&self, from: usize, beginning: &str) -> usize {
        let rest = &self.folded[from..];
        let begins = |&index: &usize| self.words[index].folded.starts_with(beginning);
        let mut step = 1;
        while step < rest.len() && begins(&rest[step]) {
            step *= 2;
        }
        let low = step / 2;
        let high = step.min(rest.len());
        low + rest[low..high].partition_point(begins)
    }

    /// The word `typed` is corrected to as it ends: none when it is not
    /// one to correct, or when no word is close enough.
    pub fn correction(&self, typed: &str, keys: &Keys) -> Option<String> {
        if !self.corrects(typed) {
            return None;
        }
        self.corrections(typed, keys, 1)
            .into_iter()
            .next()
            .filter(|word| word != typed)
    }

    /// Whether `typed` is corrected as it ends, to the likeliest of its
    /// corrections other than itself: not while it is a word, a single
    /// letter or has more than letters in it.
    pub fn corrects(&self, typed: &str) -> bool {
        let letters = typed
            .chars()
            .all(|c| c.is_alphabetic() || c == '\'' || c == '-');
        letters && typed.chars().count() > 1 && !self.knows(typed)
    }
}

fn allowed(letters: usize) -> f32 {
    match letters {
        0..=2 => 0.5,
        3..=5 => 1.0,
        _ => 2.0,
    }
}

struct Mistakes {
    typed: Vec<char>,
    touching: Vec<Vec<char>>,
    word: Vec<char>,
    rows: Vec<f32>,
    least: Vec<f32>,
    held: usize,
}

enum Reach {
    Past(usize),
    Made(f32),
}

impl Mistakes {
    fn new(typed: &str, keys: &Keys) -> Self {
        let typed: Vec<char> = fold(typed).chars().collect();
        let touching = typed
            .iter()
            .map(|&letter| {
                keys.centre(letter)
                    .map(|centre| keys.near(centre, TOUCHING))
                    .unwrap_or_default()
            })
            .collect();
        let rows = (0..=typed.len())
            .map(|column| column as f32 * SPARE)
            .collect();
        Self {
            typed,
            touching,
            word: Vec::new(),
            rows,
            least: vec![0.0],
            held: 1,
        }
    }

    fn begin(&mut self, folded: &str) {
        let mut shared = 0;
        let mut length = 0;
        for (at, character) in folded.chars().enumerate() {
            length = at + 1;
            if shared == at && self.word.get(at) == Some(&character) {
                shared += 1;
            } else if at < self.word.len() {
                self.word[at] = character;
            } else {
                self.word.push(character);
            }
        }
        self.word.truncate(length);
        self.held = self.held.min(shared + 1);
    }

    fn advance(&mut self, most: f32) -> Reach {
        let columns = self.typed.len() + 1;
        let rows = self.word.len() + 1;
        if self.least.len() < rows {
            self.rows.resize(rows * columns, 0.0);
            self.least.resize(rows, 0.0);
        }
        let at = |row: usize, column: usize| row * columns + column;
        for row in self.held..rows {
            let letter = self.word[row - 1];
            self.rows[at(row, 0)] = row as f32 * SPARE;
            let mut least = self.rows[at(row, 0)];
            for column in 1..columns {
                let typed = self.typed[column - 1];
                let instead = if typed == letter {
                    0.0
                } else if self.touching[column - 1].contains(&letter) {
                    NEIGHBOUR
                } else {
                    OTHER
                };
                let mut cost = (self.rows[at(row - 1, column - 1)] + instead)
                    .min(self.rows[at(row - 1, column)] + SPARE)
                    .min(self.rows[at(row, column - 1)] + SPARE);
                if row > 1
                    && column > 1
                    && typed == self.word[row - 2]
                    && self.typed[column - 2] == letter
                {
                    cost = cost.min(self.rows[at(row - 2, column - 2)] + SWAPPED);
                }
                self.rows[at(row, column)] = cost;
                least = least.min(cost);
            }
            self.least[row] = least;
            self.held = row + 1;
            // Every row on comes from one of the two before it, and costs
            // only add up.
            if least > most && self.least[row - 1] > most {
                return Reach::Past(row);
            }
        }
        Reach::Made(self.rows[at(rows - 1, columns - 1)])
    }

    #[cfg(test)]
    fn making(&mut self, folded: &str, most: f32) -> Option<f32> {
        self.begin(folded);
        match self.advance(most) {
            Reach::Made(made) if made <= most => Some(made),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{LISTED, qwerty};

    #[test]
    fn a_mistyped_word_is_corrected_to_the_likeliest_close_one() {
        let lexicon = Lexicon::parse(LISTED);
        let keys = qwerty();
        assert_eq!(lexicon.correction("teh", &keys).as_deref(), Some("the"));
        assert_eq!(lexicon.correction("hrllo", &keys).as_deref(), Some("hello"));
        assert_eq!(lexicon.correction("Wprld", &keys).as_deref(), Some("World"));
        assert_eq!(lexicon.correction("cafe", &keys).as_deref(), Some("café"));
    }

    #[test]
    fn words_and_what_is_not_only_letters_are_left_as_typed() {
        let lexicon = Lexicon::parse(LISTED);
        let keys = qwerty();
        assert_eq!(lexicon.correction("hell", &keys), None);
        assert_eq!(lexicon.correction("2nd", &keys), None);
        assert_eq!(lexicon.correction("xqzvbk", &keys), None);
        let lexicon = Lexicon::parse("a\t9000000\n");
        assert_eq!(lexicon.correction("q", &keys), None);
    }

    #[test]
    fn a_neighbouring_key_s_letter_is_a_likelier_mistake() {
        let mut mistakes = Mistakes::new("gor", &qwerty());
        let near = mistakes.making("for", 2.0).expect("close enough");
        let far = mistakes.making("nor", 2.0).expect("close enough");
        assert!(near < far, "{near} beside {far}");
    }

    #[test]
    fn corrections_are_as_each_word_held_alone_would_have_them() {
        let listed = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../data/words/eng.tsv"
        ))
        .expect("the English words")
        .lines()
        .take(3000)
        .collect::<Vec<_>>()
        .join("\n");
        let lexicon = Lexicon::parse(&listed);
        let keys = qwerty();
        for typed in [
            "teh", "hrllo", "wprld", "becuase", "q", "th", "peopel", "tyoing",
        ] {
            let length = fold(typed).chars().count();
            let most = allowed(length);
            let mut alone: Vec<(f32, &str)> = lexicon
                .folded
                .iter()
                .map(|&index| &lexicon.words[index])
                .filter(|word| word.length.abs_diff(length) as f32 <= most / SPARE)
                .filter_map(|word| {
                    let made = Mistakes::new(typed, &keys).making(&word.folded, most)?;
                    Some((made + (1.0 - word.weight) * RARITY, word.text.as_str()))
                })
                .collect();
            alone.sort_by(|one, other| one.0.total_cmp(&other.0));
            let mut expected: Vec<String> = Vec::new();
            for (_, word) in alone {
                let cased = cased_as(typed, word);
                if !expected.contains(&cased) {
                    expected.push(cased);
                }
            }
            expected.truncate(20);
            assert_eq!(lexicon.corrections(typed, &keys, 20), expected, "{typed}");
        }
    }

    #[test]
    fn words_past_the_mistakes_allowed_are_left_out_and_only_they() {
        let keys = qwerty();
        let words: Vec<&str> = LISTED
            .lines()
            .filter_map(|line| line.split('\t').next())
            .collect();
        for typed in ["teh", "hrllo", "wprld", "gor", "keybaord", "tyoing", "q"] {
            for word in &words {
                let made = Mistakes::new(typed, &keys)
                    .making(word, f32::INFINITY)
                    .expect("any word");
                for most in [0.5, 1.0, 2.0] {
                    assert_eq!(
                        Mistakes::new(typed, &keys).making(word, most),
                        (made <= most).then_some(made),
                        "{typed} into {word} within {most}"
                    );
                }
            }
        }
        // Two letters swapped reach back past a row already past it.
        for (typed, word) in [
            ("pcytbaxwi", "cpytvxawi"),
            ("gidkef", "fkeekf"),
            ("qtmnxagf", "qfnmxgaf"),
        ] {
            let made = Mistakes::new(typed, &keys)
                .making(word, f32::INFINITY)
                .expect("any word");
            let most = made.max(allowed(typed.len()));
            assert_eq!(
                Mistakes::new(typed, &keys).making(word, most),
                Some(made),
                "{typed} into {word}"
            );
        }
    }
}
