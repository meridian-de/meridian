//! Text fields: a line of text edited by keys and the pointer, with its
//! caret and selection; secret ones show dots for their characters unless
//! revealed, are never copied out or told to input methods, and wipe what
//! they held from memory as it goes.

use std::{borrow::Cow, fmt, ops::Range};

use meridian_canvas::Color;
use meridian_text::{Editable, Font, Typesetter};
use zeroize::Zeroizing;

use crate::view::{Keystroke, Keysym};

/// Text kept secret, as a password: wiped from memory as it is dropped,
/// and never printed.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Secret(Zeroizing<String>);

impl Secret {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn replaced(&self, range: Range<usize>, with: &str) -> Self {
        let mut text = String::with_capacity(self.0.len() - range.len() + with.len());
        text.push_str(&self.0[..range.start]);
        text.push_str(with);
        text.push_str(&self.0[range.end..]);
        Self(Zeroizing::new(text))
    }
}

impl From<String> for Secret {
    fn from(text: String) -> Self {
        Self(Zeroizing::new(text))
    }
}

impl From<&str> for Secret {
    fn from(text: &str) -> Self {
        Self(Zeroizing::new(text.to_owned()))
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Secret(\u{2026})")
    }
}

/// The room a field takes across at least, a few characters, and as it
/// would, a short phrase; it never grows with its text.
pub(crate) const WIDTH: (f32, f32) = (40.0, 160.0);

const DOT: char = '\u{25CF}';

/// Text-input tells an input method less than this much of a field's text,
/// in bytes.
const SURROUNDING: usize = 4000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Struck {
    Passed,
    Moved,
    Changed,
    Paste,
    Copy { text: String, cut: bool },
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Preedit {
    pub(crate) text: Secret,
    pub(crate) caret: Option<Range<usize>>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Composed {
    pub(crate) delete: (usize, usize),
    pub(crate) commit: Option<Secret>,
    pub(crate) preedit: Option<Preedit>,
}

#[derive(Debug, Default)]
pub(crate) struct Marks {
    pub(crate) caret: Option<f32>,
    pub(crate) selected: Vec<(f32, f32)>,
    pub(crate) composed: Vec<(f32, f32)>,
}

pub(crate) struct Field {
    pub(crate) text: Secret,
    pub(crate) secret: bool,
    pub(crate) revealed: bool,
    pub(crate) placeholder: String,
    pub(crate) digits: bool,
    pub(crate) font: Font,
    pub(crate) color: Option<Color>,
    pub(crate) centred: bool,
    anchor: usize,
    caret: usize,
    pub(crate) scroll: f32,
    preedit: Option<Preedit>,
    line: Option<Editable>,
}

impl Field {
    pub(crate) fn new(text: Secret, secret: bool, placeholder: String, font: Font) -> Self {
        let end = text.0.len();
        Self {
            text,
            secret,
            revealed: false,
            placeholder,
            digits: false,
            font,
            color: None,
            centred: false,
            anchor: end,
            caret: end,
            scroll: 0.0,
            preedit: None,
            line: None,
        }
    }

    pub(crate) fn describe(&mut self, text: Secret, secret: bool, revealed: bool, font: Font) {
        if secret != self.secret || revealed != self.revealed || font != self.font {
            self.secret = secret;
            self.revealed = revealed;
            self.font = font;
            self.line = None;
        }
        if text != self.text {
            self.text = text;
            self.anchor = self.text.0.len();
            self.caret = self.anchor;
            self.line = None;
        }
    }

    pub(crate) fn retypeset(&mut self) {
        self.line = None;
    }

    fn dotted(&self) -> bool {
        self.secret && !self.revealed
    }

    pub(crate) fn shown(&self) -> Cow<'_, str> {
        let text = self.text.as_str();
        let part = |part: &str| -> Cow<'_, str> {
            if self.dotted() {
                Cow::Owned(std::iter::repeat_n(DOT, part.chars().count()).collect())
            } else {
                Cow::Owned(part.to_owned())
            }
        };
        match &self.preedit {
            None if !self.dotted() => Cow::Borrowed(text),
            None => part(text),
            Some(preedit) => {
                let (before, after) = text.split_at(self.caret);
                Cow::Owned([part(before), part(preedit.text.as_str()), part(after)].concat())
            }
        }
    }

    pub(crate) fn blank(&self) -> bool {
        self.text.is_empty() && self.preedit.is_none()
    }

    fn shown_len(&self, part: &str) -> usize {
        if self.dotted() {
            part.chars().count() * DOT.len_utf8()
        } else {
            part.len()
        }
    }

    fn composing(&self) -> Option<(usize, usize)> {
        let preedit = self.preedit.as_ref()?;
        Some((
            self.shown_len(&self.text.0[..self.caret]),
            self.shown_len(preedit.text.as_str()),
        ))
    }

    fn to_shown(&self, index: usize) -> usize {
        let composed = self
            .composing()
            .filter(|_| index > self.caret)
            .map_or(0, |(_, length)| length);
        self.shown_len(&self.text.0[..index]) + composed
    }

    fn to_text(&self, mut index: usize) -> usize {
        if let Some((start, length)) = self.composing() {
            if (start..start + length).contains(&index) {
                return self.caret;
            }
            if index >= start + length {
                index -= length;
            }
        }
        if self.dotted() {
            self.text
                .0
                .char_indices()
                .nth(index / DOT.len_utf8())
                .map_or(self.text.0.len(), |(at, _)| at)
        } else {
            index
        }
    }

    fn shown_caret(&self) -> usize {
        match (&self.preedit, self.composing()) {
            (Some(preedit), Some((start, _))) => {
                let text = preedit.text.as_str();
                let at = preedit.caret.as_ref().map_or(text.len(), |caret| caret.end);
                start + self.shown_len(&text[..text.floor_char_boundary(at)])
            }
            _ => self.to_shown(self.caret),
        }
    }

    pub(crate) fn line(&mut self, typesetter: &mut Typesetter) -> &Editable {
        if self.line.is_none() {
            let shown = self.shown().into_owned();
            self.line = Some(typesetter.editable(&shown, &self.font));
        }
        self.line.as_ref().expect("just laid out")
    }

    pub(crate) fn selection(&self) -> Range<usize> {
        self.anchor.min(self.caret)..self.anchor.max(self.caret)
    }

    pub(crate) fn marks(&mut self, typesetter: &mut Typesetter) -> Marks {
        let caret = self.shown_caret();
        if let Some((start, length)) = self.composing() {
            let preedit = self.preedit.as_ref().expect("composing");
            let text = preedit.text.as_str();
            let at =
                |index: usize| start + self.shown_len(&text[..text.floor_char_boundary(index)]);
            let chosen = preedit
                .caret
                .as_ref()
                .map(|caret| at(caret.start)..at(caret.end));
            let line = self.line(typesetter);
            return Marks {
                caret: chosen
                    .as_ref()
                    .filter(|chosen| chosen.is_empty())
                    .map(|_| line.caret(caret)),
                selected: chosen
                    .filter(|chosen| !chosen.is_empty())
                    .map_or_else(Vec::new, |chosen| line.spans(chosen)),
                composed: line.spans(start..start + length),
            };
        }
        let selection = self.selection();
        let range = self.to_shown(selection.start)..self.to_shown(selection.end);
        let line = self.line(typesetter);
        if range.is_empty() {
            Marks {
                caret: Some(line.caret(caret)),
                ..Marks::default()
            }
        } else {
            Marks {
                selected: line.spans(range),
                ..Marks::default()
            }
        }
    }

    pub(crate) fn top(&mut self, height: f32, typesetter: &mut Typesetter) -> f32 {
        ((height - self.line(typesetter).set.height) / 2.0).floor()
    }

    pub(crate) fn caret(&mut self, typesetter: &mut Typesetter) -> (f32, f32) {
        let caret = self.shown_caret();
        let line = self.line(typesetter);
        (line.caret(caret), line.set.height)
    }

    /// Moves the line so that the caret shows in `width`, and so that no
    /// room is left at its end while it is longer than that; a centered one
    /// fitting there into the middle.
    pub(crate) fn follow_caret(&mut self, width: f32, typesetter: &mut Typesetter) {
        let caret = self.shown_caret();
        let centred = self.centred;
        let line = self.line(typesetter);
        let (at, length) = (line.caret(caret), line.set.width);
        if centred && length <= width {
            self.scroll = -((width - length) / 2.0).floor();
            return;
        }
        let most = (length - width).max(0.0);
        let mut scroll = self.scroll.clamp(0.0, most);
        if at < scroll {
            scroll = at;
        } else if at > scroll + width {
            scroll = at - width;
        }
        self.scroll = scroll;
    }

    pub(crate) fn point(&mut self, x: f32, extend: bool, typesetter: &mut Typesetter) {
        let shown = self.line(typesetter).index_at(x);
        self.caret = self.to_text(shown);
        if !extend {
            self.anchor = self.caret;
        }
    }

    pub(crate) fn select_all(&mut self) {
        self.anchor = 0;
        self.caret = self.text.0.len();
    }

    pub(crate) fn key(&mut self, keystroke: &Keystroke, typesetter: &mut Typesetter) -> Struck {
        if !keystroke.pressed {
            return Struck::Passed;
        }
        let held = keystroke.modifiers;
        if !keystroke.text.is_empty() && !held.control && !held.alt && !held.logo {
            self.insert(&keystroke.text);
            return Struck::Changed;
        }
        let words = held.control;
        match keystroke.keysym {
            Keysym::BackSpace => self.delete(false, words, typesetter),
            Keysym::Delete | Keysym::KP_Delete if held.shift => self.copy(true),
            Keysym::Delete | Keysym::KP_Delete => self.delete(true, words, typesetter),
            Keysym::Left | Keysym::KP_Left => self.step(false, words, held.shift, typesetter),
            Keysym::Right | Keysym::KP_Right => self.step(true, words, held.shift, typesetter),
            Keysym::Home | Keysym::KP_Home => self.go(0, held.shift),
            Keysym::End | Keysym::KP_End => self.go(self.text.0.len(), held.shift),
            Keysym::a | Keysym::A if held.control => {
                self.select_all();
                Struck::Moved
            }
            Keysym::v | Keysym::V if held.control => Struck::Paste,
            Keysym::Insert | Keysym::KP_Insert if held.shift => Struck::Paste,
            Keysym::c | Keysym::C | Keysym::Insert | Keysym::KP_Insert if held.control => {
                self.copy(false)
            }
            Keysym::x | Keysym::X if held.control => self.copy(true),
            _ => Struck::Passed,
        }
    }

    fn copy(&mut self, cut: bool) -> Struck {
        let selection = self.selection();
        if self.secret || selection.is_empty() {
            return Struck::Passed;
        }
        let text = self.text.0[selection].to_owned();
        if cut {
            self.insert("");
        }
        Struck::Copy { text, cut }
    }

    pub(crate) fn paste(&mut self, pasted: &Secret) -> bool {
        let kept = Secret(Zeroizing::new(
            pasted.0.chars().filter(|c| !c.is_control()).collect(),
        ));
        if kept.is_empty() && self.selection().is_empty() {
            return false;
        }
        self.insert(kept.as_str());
        true
    }

    pub(crate) fn compose(&mut self, composed: Composed) -> bool {
        self.preedit = None;
        self.line = None;
        let mut changed = false;
        let (before, after) = composed.delete;
        if before > 0 || after > 0 {
            let text = self.text.as_str();
            let selection = self.selection();
            let start = text.floor_char_boundary(selection.start.saturating_sub(before));
            let end = text.ceil_char_boundary(selection.end.saturating_add(after));
            changed = start < selection.start || end > selection.end;
            self.text = self
                .text
                .replaced(selection.end..end, "")
                .replaced(start..selection.start, "");
            let moved = selection.start - start;
            self.anchor -= moved;
            self.caret -= moved;
        }
        if let Some(commit) = composed.commit {
            changed |= !commit.is_empty() || !self.selection().is_empty();
            self.insert(commit.as_str());
        }
        if let Some(preedit) = composed.preedit.filter(|preedit| !preedit.text.is_empty()) {
            if !self.selection().is_empty() {
                self.insert("");
                changed = true;
            }
            self.preedit = Some(preedit);
        }
        changed
    }

    pub(crate) fn surrounding(&self) -> Option<(String, usize, usize)> {
        if self.secret {
            return None;
        }
        let text = self.text.as_str();
        let start = text.floor_char_boundary(self.caret.saturating_sub(SURROUNDING / 2));
        let end = text.floor_char_boundary(start + SURROUNDING - 1);
        let anchor = self.anchor.clamp(start, end);
        Some((
            text[start..end].to_owned(),
            self.caret - start,
            anchor - start,
        ))
    }

    pub(crate) fn insert(&mut self, text: &str) {
        let selection = self.selection();
        self.text = self.text.replaced(selection.clone(), text);
        self.caret = selection.start + text.len();
        self.anchor = self.caret;
        self.line = None;
    }

    fn delete(&mut self, forward: bool, words: bool, typesetter: &mut Typesetter) -> Struck {
        let mut range = self.selection();
        if range.is_empty() {
            let caret = self.to_shown(self.caret);
            let shown = self.shown().into_owned();
            let line = self.line(typesetter);
            let span = match (forward, words) {
                (false, false) => line.before(&shown, caret),
                (false, true) => line.previous_word(caret)..caret,
                (true, false) => line.after(caret),
                (true, true) => caret..line.next_word(caret),
            };
            range = self.to_text(span.start)..self.to_text(span.end);
        }
        if range.is_empty() {
            return Struck::Passed;
        }
        self.anchor = range.start;
        self.caret = range.end;
        self.insert("");
        Struck::Changed
    }

    fn step(
        &mut self,
        right: bool,
        words: bool,
        extend: bool,
        typesetter: &mut Typesetter,
    ) -> Struck {
        let selection = self.selection();
        if !extend && !selection.is_empty() && !words {
            let to = if right {
                selection.end
            } else {
                selection.start
            };
            return self.go(to, false);
        }
        let caret = self.to_shown(self.caret);
        let line = self.line(typesetter);
        let to = match (right, words) {
            (true, false) => line.right(caret),
            (true, true) => line.next_word(caret),
            (false, false) => line.left(caret),
            (false, true) => line.previous_word(caret),
        };
        let to = self.to_text(to);
        self.go(to, extend)
    }

    fn go(&mut self, to: usize, extend: bool) -> Struck {
        self.caret = to;
        if !extend {
            self.anchor = to;
        }
        Struck::Moved
    }
}

#[cfg(test)]
mod tests {
    use meridian_text::{Font, Typesetter};

    use super::{Composed, Field, Preedit, Secret, Struck};
    use crate::view::{Keystroke, Keysym, Modifiers};

    fn field(text: &str, secret: bool) -> Field {
        Field::new(
            Secret::from(text),
            secret,
            String::new(),
            Font::from_description("Adwaita Sans 11"),
        )
    }

    fn press(keysym: Keysym, text: &str, modifiers: Modifiers) -> Keystroke {
        Keystroke {
            keysym,
            plain: keysym,
            text: text.to_owned(),
            modifiers,
            pressed: true,
            repeat: false,
        }
    }

    fn key(
        field: &mut Field,
        keysym: Keysym,
        modifiers: Modifiers,
        typesetter: &mut Typesetter,
    ) -> Struck {
        field.key(&press(keysym, "", modifiers), typesetter)
    }

    const NONE: Modifiers = Modifiers {
        shift: false,
        control: false,
        alt: false,
        logo: false,
    };
    const SHIFT: Modifiers = Modifiers {
        shift: true,
        ..NONE
    };
    const CONTROL: Modifiers = Modifiers {
        control: true,
        ..NONE
    };

    #[test]
    fn keys_type_move_select_and_delete() {
        let mut typesetter = Typesetter::default();
        let mut field = field("one two", false);
        assert_eq!(
            field.key(&press(Keysym::exclam, "!", NONE), &mut typesetter),
            Struck::Changed
        );
        assert_eq!(field.text.as_str(), "one two!");
        key(&mut field, Keysym::Left, CONTROL, &mut typesetter);
        key(&mut field, Keysym::BackSpace, CONTROL, &mut typesetter);
        assert_eq!(field.text.as_str(), "two!");
        key(&mut field, Keysym::End, SHIFT, &mut typesetter);
        assert_eq!(field.selection(), 0..4);
        field.key(&press(Keysym::x, "x", NONE), &mut typesetter);
        assert_eq!(field.text.as_str(), "x");
        key(&mut field, Keysym::Home, NONE, &mut typesetter);
        key(&mut field, Keysym::Delete, NONE, &mut typesetter);
        assert_eq!(field.text.as_str(), "");
        assert_eq!(
            key(&mut field, Keysym::BackSpace, NONE, &mut typesetter),
            Struck::Passed,
            "nothing to delete"
        );
        assert_eq!(
            field.key(&press(Keysym::a, "a", CONTROL), &mut typesetter),
            Struck::Moved,
            "Ctrl+A selects, types nothing"
        );
        assert_eq!(
            key(&mut field, Keysym::Tab, NONE, &mut typesetter),
            Struck::Passed
        );
    }

    #[test]
    fn a_secret_shows_dots_and_is_edited_by_characters() {
        let mut typesetter = Typesetter::default();
        let mut field = field("pässwörd", true);
        assert_eq!(field.shown(), "\u{25CF}".repeat(8));
        key(&mut field, Keysym::Left, NONE, &mut typesetter);
        key(&mut field, Keysym::Left, NONE, &mut typesetter);
        key(&mut field, Keysym::BackSpace, NONE, &mut typesetter);
        assert_eq!(field.text.as_str(), "pässwrd");
        key(&mut field, Keysym::Left, SHIFT, &mut typesetter);
        key(&mut field, Keysym::Left, SHIFT, &mut typesetter);
        assert_eq!(&field.text.as_str()[field.selection()], "sw");
        field.key(&press(Keysym::z, "z", NONE), &mut typesetter);
        assert_eq!(field.text.as_str(), "päszrd");
        key(&mut field, Keysym::Left, CONTROL, &mut typesetter);
        assert_eq!(field.selection(), 0..0, "no words in dots, as GTK has it");
        assert_eq!(format!("{:?}", field.text), "Secret(\u{2026})");
    }

    #[test]
    fn a_secret_revealed_shows_its_text_and_still_is_never_copied_or_told() {
        let mut typesetter = Typesetter::default();
        let mut field = field("open sesame", true);
        let font = field.font.clone();
        field.describe(field.text.clone(), true, true, font.clone());
        assert_eq!(field.shown(), "open sesame");
        key(&mut field, Keysym::Left, CONTROL, &mut typesetter);
        assert_eq!(field.selection(), 5..5, "words, as it shows them");
        key(&mut field, Keysym::a, CONTROL, &mut typesetter);
        assert_eq!(
            key(&mut field, Keysym::c, CONTROL, &mut typesetter),
            Struck::Passed
        );
        assert_eq!(field.surrounding(), None);
        field.describe(field.text.clone(), true, false, font);
        assert_eq!(field.shown(), "\u{25CF}".repeat(11));
    }

    #[test]
    fn a_centred_line_is_in_the_middle_while_it_fits() {
        let mut typesetter = Typesetter::default();
        let mut field = field("short", false);
        field.centred = true;
        let width = field.line(&mut typesetter).set.width;
        field.follow_caret(width + 40.0, &mut typesetter);
        assert!((field.scroll + 20.0).abs() <= 1.0, "{}", field.scroll);
        field.follow_caret(width / 2.0, &mut typesetter);
        assert!(
            (field.scroll - width / 2.0).abs() < 0.5,
            "moved to show the caret"
        );
    }

    #[test]
    fn the_line_moves_to_show_the_caret() {
        let mut typesetter = Typesetter::default();
        let mut field = field("a line far longer than its field", false);
        field.follow_caret(40.0, &mut typesetter);
        let end = field.line(&mut typesetter).set.width;
        assert!((field.scroll - (end - 40.0)).abs() < 0.5);
        key(&mut field, Keysym::Home, NONE, &mut typesetter);
        field.follow_caret(40.0, &mut typesetter);
        assert!(field.scroll.abs() < f32::EPSILON);
        field.point(20.0, false, &mut typesetter);
        let (caret, _) = field.caret(&mut typesetter);
        assert!((caret - 20.0).abs() < 5.0, "{caret}");
    }

    #[test]
    fn text_described_anew_puts_the_caret_at_its_end() {
        let mut typesetter = Typesetter::default();
        let mut field = field("one", false);
        key(&mut field, Keysym::Home, NONE, &mut typesetter);
        field.describe(Secret::from("one"), false, false, field.font.clone());
        assert_eq!(field.selection(), 0..0, "the same text keeps the caret");
        field.describe(Secret::from(""), false, false, field.font.clone());
        assert_eq!(field.selection(), 0..0);
        assert_eq!(field.text.as_str(), "");
    }

    fn preedit(text: &str, caret: Option<std::ops::Range<usize>>) -> Preedit {
        Preedit {
            text: Secret::from(text),
            caret,
        }
    }

    #[test]
    fn an_input_method_deletes_round_the_selection_commits_and_composes() {
        let mut typesetter = Typesetter::default();
        let mut field = field("say hello", false);
        key(&mut field, Keysym::Left, SHIFT, &mut typesetter);
        let composed = Composed {
            delete: (2, 0),
            commit: Some(Secret::from("X")),
            preedit: None,
        };
        assert!(field.compose(composed));
        assert_eq!(
            field.text.as_str(),
            "say heX",
            "two bytes before the selection, then it"
        );
        assert_eq!(field.selection(), 7..7);

        let composing = Composed {
            preedit: Some(preedit("ny", Some(1..1))),
            ..Composed::default()
        };
        assert!(
            !field.compose(composing),
            "only composed, the text is the same"
        );
        assert_eq!(field.shown(), "say heXny");
        let marks = field.marks(&mut typesetter);
        let line = field.line(&mut typesetter);
        assert_eq!(marks.composed, line.spans(7..9));
        assert_eq!(marks.caret, Some(line.caret(8)), "within what is composed");
        let past = line.caret(9);
        field.point(past, false, &mut typesetter);
        assert_eq!(
            field.selection(),
            7..7,
            "past what is composed is the caret"
        );

        field.compose(Composed::default());
        assert_eq!(field.shown(), "say heX", "what is not composed again goes");
    }

    #[test]
    fn what_is_composed_in_a_secret_shows_as_dots_and_none_of_it_is_told() {
        let mut typesetter = Typesetter::default();
        let mut field = field("pw", true);
        assert_eq!(field.surrounding(), None);
        field.compose(Composed {
            preedit: Some(preedit("äb", None)),
            ..Composed::default()
        });
        assert_eq!(field.shown(), "\u{25CF}".repeat(4));
        assert_eq!(field.marks(&mut typesetter).caret, None, "hidden");
        field.compose(Composed {
            commit: Some(Secret::from("äb")),
            ..Composed::default()
        });
        assert_eq!(field.text.as_str(), "pwäb");
    }

    #[test]
    fn an_input_method_is_told_the_text_round_the_caret() {
        let mut typesetter = Typesetter::default();
        let mut field = field("one two", false);
        key(&mut field, Keysym::Left, CONTROL, &mut typesetter);
        key(&mut field, Keysym::End, SHIFT, &mut typesetter);
        assert_eq!(field.surrounding(), Some(("one two".to_owned(), 7, 4)));

        let long = "é".repeat(3000);
        let field = super::Field::new(
            Secret::from(long.as_str()),
            false,
            String::new(),
            Font::from_description("Adwaita Sans 11"),
        );
        let (text, caret, anchor) = field.surrounding().unwrap();
        assert!(text.len() < super::SURROUNDING);
        assert_eq!((caret, anchor), (text.len(), text.len()));
        assert!(long.ends_with(&text));
    }

    #[test]
    fn the_clipboard_keys_copy_cut_and_paste_but_never_copy_a_secret() {
        let mut typesetter = Typesetter::default();
        let mut field = field("one two", false);
        key(&mut field, Keysym::Left, CONTROL, &mut typesetter);
        key(&mut field, Keysym::End, SHIFT, &mut typesetter);
        let copied = Struck::Copy {
            text: "two".to_owned(),
            cut: false,
        };
        assert_eq!(key(&mut field, Keysym::c, CONTROL, &mut typesetter), copied);
        assert_eq!(field.text.as_str(), "one two");
        assert_eq!(
            key(&mut field, Keysym::x, CONTROL, &mut typesetter),
            Struck::Copy {
                text: "two".to_owned(),
                cut: true
            }
        );
        assert_eq!(field.text.as_str(), "one ");
        assert_eq!(
            key(&mut field, Keysym::v, CONTROL, &mut typesetter),
            Struck::Paste
        );
        assert!(field.paste(&Secret::from("t\two\n")));
        assert_eq!(field.text.as_str(), "one two", "no control characters");

        let mut secret = super::Field::new(
            Secret::from("pw"),
            true,
            String::new(),
            Font::from_description("Adwaita Sans 11"),
        );
        key(&mut secret, Keysym::a, CONTROL, &mut typesetter);
        assert_eq!(
            key(&mut secret, Keysym::c, CONTROL, &mut typesetter),
            Struck::Passed
        );
        assert_eq!(
            key(&mut secret, Keysym::x, CONTROL, &mut typesetter),
            Struck::Passed
        );
        assert!(secret.paste(&Secret::from("sesame\n")));
        assert_eq!(secret.text.as_str(), "sesame", "pasted over all of it");
    }
}
