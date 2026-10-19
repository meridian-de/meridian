//! Text fields: a line of text edited by keys and the pointer, with its
//! caret and selection; secret ones show dots for their characters and
//! wipe what they held from memory as it goes.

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Struck {
    Passed,
    Moved,
    Changed,
}

pub(crate) struct Field {
    pub(crate) text: Secret,
    pub(crate) secret: bool,
    pub(crate) placeholder: String,
    pub(crate) font: Font,
    pub(crate) color: Option<Color>,
    anchor: usize,
    caret: usize,
    pub(crate) scroll: f32,
    line: Option<Editable>,
}

impl Field {
    pub(crate) fn new(text: Secret, secret: bool, placeholder: String, font: Font) -> Self {
        let end = text.0.len();
        Self {
            text,
            secret,
            placeholder,
            font,
            color: None,
            anchor: end,
            caret: end,
            scroll: 0.0,
            line: None,
        }
    }

    pub(crate) fn describe(&mut self, text: Secret, secret: bool, font: Font) {
        if secret != self.secret || font != self.font {
            self.secret = secret;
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

    pub(crate) fn shown(&self) -> Cow<'_, str> {
        if self.secret {
            Cow::Owned(std::iter::repeat_n(DOT, self.text.0.chars().count()).collect())
        } else {
            Cow::Borrowed(self.text.as_str())
        }
    }

    fn to_shown(&self, index: usize) -> usize {
        if self.secret {
            self.text.0[..index].chars().count() * DOT.len_utf8()
        } else {
            index
        }
    }

    fn to_text(&self, index: usize) -> usize {
        if self.secret {
            self.text
                .0
                .char_indices()
                .nth(index / DOT.len_utf8())
                .map_or(self.text.0.len(), |(at, _)| at)
        } else {
            index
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

    pub(crate) fn drawn(&mut self, typesetter: &mut Typesetter) -> (f32, Vec<(f32, f32)>) {
        let (caret, selection) = (self.to_shown(self.caret), self.selection());
        let range = self.to_shown(selection.start)..self.to_shown(selection.end);
        let line = self.line(typesetter);
        let spans = if range.is_empty() {
            Vec::new()
        } else {
            line.spans(range)
        };
        (line.caret(caret), spans)
    }

    /// Moves the line so that the caret shows in `width`, and so that no
    /// room is left at its end while it is longer than that.
    pub(crate) fn follow_caret(&mut self, width: f32, typesetter: &mut Typesetter) {
        let caret = self.to_shown(self.caret);
        let line = self.line(typesetter);
        let (at, length) = (line.caret(caret), line.set.width);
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
            Keysym::Delete | Keysym::KP_Delete => self.delete(true, words, typesetter),
            Keysym::Left | Keysym::KP_Left => self.step(false, words, held.shift, typesetter),
            Keysym::Right | Keysym::KP_Right => self.step(true, words, held.shift, typesetter),
            Keysym::Home | Keysym::KP_Home => self.go(0, held.shift),
            Keysym::End | Keysym::KP_End => self.go(self.text.0.len(), held.shift),
            Keysym::a | Keysym::A if held.control => {
                self.anchor = 0;
                self.caret = self.text.0.len();
                Struck::Moved
            }
            _ => Struck::Passed,
        }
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

    use super::{Field, Secret, Struck};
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
        let (caret, _) = field.drawn(&mut typesetter);
        assert!((caret - 20.0).abs() < 5.0, "{caret}");
    }

    #[test]
    fn text_described_anew_puts_the_caret_at_its_end() {
        let mut typesetter = Typesetter::default();
        let mut field = field("one", false);
        key(&mut field, Keysym::Home, NONE, &mut typesetter);
        field.describe(Secret::from("one"), false, field.font.clone());
        assert_eq!(field.selection(), 0..0, "the same text keeps the caret");
        field.describe(Secret::from(""), false, field.font.clone());
        assert_eq!(field.selection(), 0..0);
        assert_eq!(field.text.as_str(), "");
    }
}
