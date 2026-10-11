//! What the keys are: rows of letters read from the XKB layout in use, a
//! page of numbers and symbols, one of more symbols and one of keys with no
//! text, each with a row along the bottom to change page, type a space and
//! go to the next line.

use xkbcommon::xkb;

/// The width of a letter's key, in the units keys are laid out in.
pub const LETTER: u32 = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Types its text, the shifted one while shift is on.
    Text {
        plain: String,
        shifted: String,
    },
    Shift,
    Backspace,
    Enter,
    Space,
    Page(Page),
    NextLayout,
    Emoji,
    Clipboard,
    Hide,
    /// A key with no text: Tab, Escape, the arrows and the like.
    Control(Control),
    /// Held down for the next key.
    Modifier(Modifier),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Letters,
    Numbers,
    Symbols,
    Controls,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    Escape,
    Tab,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    Delete,
}

impl Control {
    pub fn label(self) -> &'static str {
        match self {
            Self::Escape => "Esc",
            Self::Tab => "Tab",
            Self::Left => "←",
            Self::Right => "→",
            Self::Up => "↑",
            Self::Down => "↓",
            Self::Home => "Home",
            Self::End => "End",
            Self::PageUp => "PgUp",
            Self::PageDown => "PgDn",
            Self::Delete => "Del",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Modifier {
    Control,
    Alt,
    Super,
}

impl Modifier {
    pub fn label(self) -> &'static str {
        match self {
            Self::Control => "Ctrl",
            Self::Alt => "Alt",
            Self::Super => "Super",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Key {
    pub action: Action,
    /// In the units [`LETTER`] counts.
    pub width: u32,
}

impl Key {
    pub fn new(action: Action, width: u32) -> Self {
        Self { action, width }
    }

    fn text(plain: &str, shifted: &str) -> Self {
        Self::new(
            Action::Text {
                plain: plain.to_owned(),
                shifted: shifted.to_owned(),
            },
            LETTER,
        )
    }

    fn symbol(text: &str) -> Self {
        Self::text(text, text)
    }

    /// The accented letters and the like a long press on it offers.
    pub fn accents(&self) -> &'static [&'static str] {
        let Action::Text { plain, .. } = &self.action else {
            return &[];
        };
        match plain.as_str() {
            "a" => &["à", "á", "â", "ä", "æ", "ã", "å", "ā", "ą"],
            "c" => &["ç", "ć", "č"],
            "d" => &["ď", "ð"],
            "e" => &["è", "é", "ê", "ë", "ē", "ė", "ę", "ě"],
            "g" => &["ğ"],
            "i" => &["ì", "í", "î", "ï", "ī", "į", "ı"],
            "l" => &["ł", "ľ"],
            "n" => &["ñ", "ń", "ň"],
            "o" => &["ò", "ó", "ô", "ö", "õ", "ø", "ō", "œ"],
            "r" => &["ř"],
            "s" => &["ß", "ś", "š", "ş"],
            "t" => &["ť", "þ"],
            "u" => &["ù", "ú", "û", "ü", "ū", "ů"],
            "y" => &["ý", "ÿ"],
            "z" => &["ž", "ź", "ż"],
            "е" => &["ё"],
            "ь" => &["ъ"],
            "." => &["…", "!", "?"],
            "," => &[";", ":", "'", "\""],
            "-" => &["–", "—", "_"],
            "$" => &["€", "£", "¥", "¢", "₽"],
            "0" => &["°"],
            _ => &[],
        }
    }
}

const ROWS: [&[&str]; 3] = [
    &[
        "AD01", "AD02", "AD03", "AD04", "AD05", "AD06", "AD07", "AD08", "AD09", "AD10", "AD11",
        "AD12",
    ],
    &[
        "AC01", "AC02", "AC03", "AC04", "AC05", "AC06", "AC07", "AC08", "AC09", "AC10", "AC11",
    ],
    &[
        "AB01", "AB02", "AB03", "AB04", "AB05", "AB06", "AB07", "AB08", "AB09", "AB10",
    ],
];

fn typed(keymap: &xkb::Keymap, key: xkb::Keycode, group: u32, level: u32) -> Option<String> {
    let &sym = keymap.key_get_syms_by_level(key, group, level).first()?;
    let text = xkb::keysym_to_utf8(sym);
    let text = text.trim_end_matches('\0');
    (!text.is_empty() && !text.chars().any(char::is_control)).then(|| text.to_owned())
}

/// The letters of layout `group` of `keymap`, row by row, each plain and
/// shifted.
pub fn letters(keymap: &xkb::Keymap, group: u32) -> Vec<Vec<(String, String)>> {
    ROWS.iter()
        .map(|row| {
            row.iter()
                .filter_map(|name| {
                    let key = keymap.key_by_name(*name)?;
                    let plain = typed(keymap, key, group, 0)?;
                    if !plain.chars().all(char::is_alphabetic) {
                        return None;
                    }
                    let shifted =
                        typed(keymap, key, group, 1).unwrap_or_else(|| plain.to_uppercase());
                    Some((plain, shifted))
                })
                .collect()
        })
        .collect()
}

/// What the keys of `page` are, row by row, the letters' from `letters`,
/// and the key changing layout's there when there are `layouts` more
/// than one. The space bar takes what the bottom row has left of the
/// widest.
pub fn page(page: Page, letters: &[Vec<(String, String)>], layouts: usize) -> Vec<Vec<Key>> {
    let mut rows = match page {
        Page::Letters => letter_page(letters),
        Page::Numbers => numbers(),
        Page::Symbols => symbols(),
        Page::Controls => controls(),
    };
    let widest = rows.iter().map(|row| width(row)).max().unwrap_or(0);
    let mut bottom = bottom_row(page, layouts > 1);
    let space = widest.saturating_sub(width(&bottom)).max(LETTER * 3);
    for key in &mut bottom {
        if key.action == Action::Space {
            key.width = space;
        }
    }
    rows.push(bottom);
    rows
}

fn letter_page(letters: &[Vec<(String, String)>]) -> Vec<Vec<Key>> {
    let row = |row: &Vec<(String, String)>| -> Vec<Key> {
        row.iter()
            .map(|(plain, shifted)| Key::text(plain, shifted))
            .collect()
    };
    let mut rows: Vec<Vec<Key>> = letters.iter().take(2).map(row).collect();
    let mut last = vec![Key::new(Action::Shift, LETTER * 3 / 2)];
    last.extend(letters.get(2).map(row).unwrap_or_default());
    last.push(Key::new(Action::Backspace, LETTER * 3 / 2));
    rows.push(last);
    rows
}

fn symbols_row(text: &str) -> Vec<Key> {
    text.split(' ').map(Key::symbol).collect()
}

fn numbers() -> Vec<Vec<Key>> {
    let mut last = vec![Key::new(Action::Page(Page::Symbols), LETTER * 3 / 2)];
    last.extend(symbols_row("* \" ' : ; ! ?"));
    last.push(Key::new(Action::Backspace, LETTER * 3 / 2));
    vec![
        symbols_row("1 2 3 4 5 6 7 8 9 0"),
        symbols_row("@ # $ % & - + ( ) /"),
        last,
    ]
}

fn symbols() -> Vec<Vec<Key>> {
    let mut last = vec![Key::new(Action::Page(Page::Numbers), LETTER * 3 / 2)];
    last.extend(symbols_row("\\ | < > [ ] _"));
    last.push(Key::new(Action::Backspace, LETTER * 3 / 2));
    vec![
        symbols_row("~ ` ^ = { } € £ ¥ •"),
        symbols_row("° © ® ™ ✓ § ¶ ÷ × π"),
        last,
    ]
}

fn controls() -> Vec<Vec<Key>> {
    let control = |control| Key::new(Action::Control(control), LETTER * 5 / 4);
    let modifier = |modifier| Key::new(Action::Modifier(modifier), LETTER * 3 / 2);
    vec![
        [Control::Escape, Control::Tab, Control::Home, Control::End]
            .into_iter()
            .map(control)
            .chain([Control::PageUp, Control::PageDown, Control::Delete].map(control))
            .collect(),
        vec![
            modifier(Modifier::Control),
            modifier(Modifier::Alt),
            modifier(Modifier::Super),
            control(Control::Up),
        ],
        vec![
            control(Control::Left),
            control(Control::Down),
            control(Control::Right),
            Key::new(Action::Backspace, LETTER * 3 / 2),
        ],
    ]
}

fn bottom_row(page: Page, layouts: bool) -> Vec<Key> {
    let wide = |action| Key::new(action, LETTER * 3 / 2);
    let key = |action| Key::new(action, LETTER);
    let space = Key::new(Action::Space, 0);
    match page {
        Page::Letters => {
            let mut row = vec![wide(Action::Page(Page::Numbers)), key(Action::Emoji)];
            if layouts {
                row.push(key(Action::NextLayout));
            }
            row.extend([
                Key::symbol(","),
                space,
                Key::symbol("."),
                key(Action::Hide),
                wide(Action::Enter),
            ]);
            row
        }
        Page::Numbers | Page::Symbols => vec![
            wide(Action::Page(Page::Letters)),
            key(Action::Page(Page::Controls)),
            key(Action::Clipboard),
            Key::symbol(","),
            space,
            Key::symbol("."),
            wide(Action::Enter),
        ],
        Page::Controls => vec![
            wide(Action::Page(Page::Letters)),
            key(Action::Page(Page::Numbers)),
            space,
            key(Action::Hide),
            wide(Action::Enter),
        ],
    }
}

/// How wide a row is, in the units keys are.
pub fn width(row: &[Key]) -> u32 {
    row.iter().map(|key| key.width).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keymap(layout: &str) -> xkb::Keymap {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        xkb::Keymap::new_from_names(
            &context,
            "evdev",
            "pc105",
            layout,
            "",
            None,
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        )
        .expect("the layout compiles")
    }

    fn plain(rows: &[Vec<(String, String)>]) -> Vec<String> {
        rows.iter()
            .map(|row| row.iter().map(|(plain, _)| plain.as_str()).collect())
            .collect()
    }

    #[test]
    fn the_letters_are_the_layout_s_own() {
        assert_eq!(
            plain(&letters(&keymap("us"), 0)),
            ["qwertyuiop", "asdfghjkl", "zxcvbnm"]
        );
        assert_eq!(
            plain(&letters(&keymap("de"), 0)),
            ["qwertzuiopü", "asdfghjklöä", "yxcvbnm"]
        );
        assert_eq!(
            plain(&letters(&keymap("ru"), 0)),
            ["йцукенгшщзхъ", "фывапролджэ", "ячсмитьбю"]
        );
        assert_eq!(
            plain(&letters(&keymap("fr"), 0)),
            ["azertyuiop", "qsdfghjklmù", "wxcvbn"]
        );
    }

    #[test]
    fn each_layout_of_several_has_its_letters() {
        let keymap = keymap("us,ru");
        assert_eq!(plain(&letters(&keymap, 1))[0], "йцукенгшщзхъ");
        let shifted: String = letters(&keymap, 0)[0]
            .iter()
            .map(|(_, shifted)| shifted.as_str())
            .collect();
        assert_eq!(shifted, "QWERTYUIOP");
    }

    #[test]
    fn the_key_changing_layout_is_there_only_with_several() {
        let letters = letters(&keymap("us"), 0);
        let has = |layouts| {
            page(Page::Letters, &letters, layouts)
                .iter()
                .flatten()
                .any(|key| key.action == Action::NextLayout)
        };
        assert!(!has(1));
        assert!(has(2));
    }
}
