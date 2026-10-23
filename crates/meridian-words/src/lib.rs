//! A language's words, each with how common it is, and the user's own:
//! the words a typed beginning goes on to, the word a mistyped one most
//! likely was, and the word a finger's glide across the keys traced.

mod glide;
mod keys;
mod typed;

use std::{
    cmp::Ordering,
    io,
    path::{Path, PathBuf},
};

use unicode_normalization::UnicodeNormalization;

pub use keys::Keys;

const OWN_RANK: usize = 2000;

/// The words of a language and the user's.
#[derive(Debug, Clone, Default)]
pub struct Lexicon {
    words: Vec<Word>,
    folded: Vec<usize>,
}

#[derive(Debug, Clone)]
struct Word {
    text: String,
    folded: String,
    length: usize,
    weight: f32,
    own: bool,
}

impl Word {
    fn new(text: &str, weight: f32, own: bool) -> Self {
        let folded = fold(text);
        Self {
            text: text.to_owned(),
            length: folded.chars().count(),
            folded,
            weight,
            own,
        }
    }
}

impl Lexicon {
    /// The words of `listed`, a line each: a word, a tab and how many
    /// times it was counted. Lines that are not so are passed over.
    pub fn parse(listed: &str) -> Self {
        let counted: Vec<(&str, f32)> = listed
            .lines()
            .filter_map(|line| {
                let (word, count) = line.split_once('\t')?;
                let count: f32 = count.trim().parse().ok()?;
                (!word.is_empty() && count > 0.0).then_some((word, count))
            })
            .collect();
        let most = counted.iter().map(|&(_, count)| count).fold(1.0, f32::max);
        let words = counted
            .into_iter()
            .map(|(word, count)| Word::new(word, weight(count, most), false))
            .collect();
        let mut lexicon = Self {
            words,
            folded: Vec::new(),
        };
        lexicon.sort();
        lexicon
    }

    fn load(path: &Path) -> io::Result<Self> {
        Ok(Self::parse(&std::fs::read_to_string(path)?))
    }

    /// The words of the language of the XKB layout described as
    /// `description`, as the session's keymap names its layouts.
    pub fn of_layout(description: &str) -> Option<Self> {
        let registry = xkb_root().join("rules/evdev.xml");
        let registry = std::fs::read_to_string(registry).ok()?;
        Self::of_language(&language(&registry, description)?)
    }

    /// The words of the language of an ISO 639-2 code, from the first data
    /// folder that has them.
    pub fn of_language(language: &str) -> Option<Self> {
        let path = data_dirs()
            .into_iter()
            .map(|dir| dir.join("meridian/words").join(format!("{language}.tsv")))
            .find(|path| path.is_file())?;
        Self::load(&path).ok()
    }

    /// Adds `word` as one of the user's, as common as words some way down
    /// the list.
    pub fn add(&mut self, word: &str) {
        if word.is_empty() || self.words.iter().any(|known| known.text == word) {
            return;
        }
        let mut weights: Vec<f32> = self.words.iter().map(|known| known.weight).collect();
        weights.sort_by(|one, other| other.total_cmp(one));
        let weight = weights
            .get(OWN_RANK.min(weights.len().saturating_sub(1)))
            .copied()
            .unwrap_or(1.0);
        self.words.push(Word::new(word, weight, true));
        self.sort();
    }

    /// Takes `word` out of the user's words.
    pub fn remove(&mut self, word: &str) {
        self.words
            .retain(|known| !(known.own && known.text == word));
        self.sort();
    }

    /// The user's words.
    pub fn own(&self) -> impl Iterator<Item = &str> {
        self.words
            .iter()
            .filter(|word| word.own)
            .map(|word| word.text.as_str())
    }

    /// Whether `word` is one, whatever its case.
    pub fn knows(&self, word: &str) -> bool {
        let lower = word.to_lowercase();
        self.matching(&fold(word))
            .any(|index| self.words[index].text.to_lowercase() == lower)
    }

    /// Up to `count` words `typed` goes on to, the commonest first, in the
    /// case it was typed in.
    pub fn complete(&self, typed: &str, count: usize) -> Vec<String> {
        let folded = fold(typed);
        if folded.is_empty() {
            return Vec::new();
        }
        let start = self
            .folded
            .partition_point(|&index| self.words[index].folded.as_str() < folded.as_str());
        let mut found: Vec<&Word> = self.folded[start..]
            .iter()
            .map(|&index| &self.words[index])
            .take_while(|word| word.folded.starts_with(&folded))
            .filter(|word| word.folded != folded)
            .collect();
        found.sort_by(|one, other| other.weight.total_cmp(&one.weight));
        found
            .into_iter()
            .take(count)
            .map(|word| cased_as(typed, &word.text))
            .collect()
    }

    fn matching<'a>(&'a self, folded: &'a str) -> impl Iterator<Item = usize> + 'a {
        let start = self
            .folded
            .partition_point(|&index| self.words[index].folded.as_str() < folded);
        self.folded[start..]
            .iter()
            .copied()
            .take_while(move |&index| self.words[index].folded == folded)
    }

    fn sort(&mut self) {
        self.folded = (0..self.words.len()).collect();
        let words = &self.words;
        self.folded.sort_by(
            |&one, &other| match words[one].folded.cmp(&words[other].folded) {
                Ordering::Equal => words[other].weight.total_cmp(&words[one].weight),
                order => order,
            },
        );
    }
}

fn xkb_root() -> PathBuf {
    std::env::var_os("XKB_CONFIG_ROOT")
        .map_or_else(|| PathBuf::from("/usr/share/X11/xkb"), PathBuf::from)
}

fn language(registry: &str, description: &str) -> Option<String> {
    let described = format!("<description>{description}</description>");
    let at = registry.find(&described)?;
    let first_code = |from: &str| {
        let start = from.find("<iso639Id>")? + "<iso639Id>".len();
        let end = from[start..].find('<')? + start;
        Some(from[start..end].trim().to_owned())
    };
    let item = &registry[at..];
    let item_end = item.find("</configItem>").unwrap_or(item.len());
    if let Some(code) = first_code(&item[..item_end]) {
        return Some(code);
    }
    let layout = registry[..at].rfind("<layout>")?;
    first_code(&registry[layout..])
}

fn data_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| Path::new(&home).join(".local/share")));
    let system = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|dirs| !dirs.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".to_owned());
    home.into_iter()
        .chain(system.split(':').map(PathBuf::from))
        .collect()
}

fn weight(count: f32, most: f32) -> f32 {
    (count.ln_1p() / most.ln_1p()).clamp(0.0, 1.0)
}

pub(crate) fn fold(word: &str) -> String {
    word.nfd()
        .filter(|character| !unicode_normalization::char::is_combining_mark(*character))
        .flat_map(char::to_lowercase)
        .collect()
}

/// `word` with the first letter of `typed` capitalized as it was, or all
/// of it when `typed` is all capitals and longer than a letter.
pub fn cased_as(typed: &str, word: &str) -> String {
    let letters: Vec<char> = typed.chars().filter(|c| c.is_alphabetic()).collect();
    if letters.len() > 1 && letters.iter().all(|c| c.is_uppercase()) {
        return word.to_uppercase();
    }
    if letters.first().is_some_and(|c| c.is_uppercase()) {
        return capitalized(word);
    }
    word.to_owned()
}

/// `word` with its first letter a capital.
pub fn capitalized(word: &str) -> String {
    let mut characters = word.chars();
    characters.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(characters).collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn qwerty() -> Keys {
        let mut keys = Keys::new(1.0);
        for (row, (letters, shift)) in [("qwertyuiop", 0.0), ("asdfghjkl", 0.5), ("zxcvbnm", 1.5)]
            .into_iter()
            .enumerate()
        {
            for (column, letter) in letters.chars().enumerate() {
                #[expect(clippy::cast_precision_loss, reason = "a few keys")]
                keys.place(letter, (column as f32 + shift, row as f32));
            }
        }
        keys
    }

    pub(crate) const LISTED: &str = "the\t5000000\nto\t3000000\nyou\t2900000\n\
        for\t900000\nhello\t300000\nhelp\t280000\nhell\t90000\nworld\t200000\n\
        word\t150000\nwould\t600000\nquick\t40000\nquiet\t30000\ntie\t25000\n\
        type\t20000\ntyping\t9000\ngood\t400000\ngod\t120000\nfour\t110000\n\
        fir\t2000\ncafé\t15000\nkeyboard\t8000\ngoing\t350000\ngoal\t50000\n";

    #[test]
    fn a_beginning_goes_on_to_the_commonest_words_first() {
        let lexicon = Lexicon::parse(LISTED);
        assert_eq!(lexicon.complete("hel", 3), ["hello", "help", "hell"]);
        assert_eq!(lexicon.complete("Hel", 1), ["Hello"]);
        assert_eq!(lexicon.complete("caf", 1), ["café"]);
        assert!(lexicon.complete("zz", 3).is_empty());
    }

    #[test]
    fn the_user_s_words_are_known_until_taken_out() {
        let mut lexicon = Lexicon::parse(LISTED);
        assert!(!lexicon.knows("Meridian"));
        lexicon.add("Meridian");
        assert!(lexicon.knows("meridian"));
        assert_eq!(lexicon.complete("meri", 1), ["Meridian"]);
        assert_eq!(lexicon.own().collect::<Vec<_>>(), ["Meridian"]);
        lexicon.remove("Meridian");
        assert!(!lexicon.knows("Meridian"));
    }

    #[test]
    fn a_layout_s_language_is_its_own_or_its_layout_s() {
        let registry = "<layout><configItem><name>ua</name>\
            <description>Ukrainian</description><languageList><iso639Id>ukr</iso639Id>\
            </languageList></configItem><variantList><variant><configItem>\
            <name>phonetic</name><description>Ukrainian (phonetic)</description>\
            </configItem></variant><variant><configItem><name>crh</name>\
            <description>Crimean Tatar (Turkish Q)</description><languageList>\
            <iso639Id>crh</iso639Id></languageList></configItem></variant>\
            </variantList></layout>";
        assert_eq!(language(registry, "Ukrainian").as_deref(), Some("ukr"));
        assert_eq!(
            language(registry, "Ukrainian (phonetic)").as_deref(),
            Some("ukr")
        );
        assert_eq!(
            language(registry, "Crimean Tatar (Turkish Q)").as_deref(),
            Some("crh")
        );
        assert_eq!(language(registry, "Klingon"), None);
    }

    #[test]
    fn words_keep_the_case_they_were_typed_in() {
        assert_eq!(cased_as("Teh", "the"), "The");
        assert_eq!(cased_as("TEH", "the"), "THE");
        assert_eq!(cased_as("teh", "the"), "the");
    }
}
