//! Typing through a virtual keyboard as a keyboard with a key for every
//! character would type, whatever layouts the session has: the keymap it is
//! given has the modifiers, the keys with no text and a key for each
//! character typed lately, and is given again only for a character it
//! lacks.

use std::{
    fmt::Write as _,
    io::Write,
    ops::BitOr,
    os::fd::AsFd,
    time::{SystemTime, UNIX_EPOCH},
};

use wayland_client::protocol::wl_keyboard;
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1;

const MODIFIERS: [(&str, &str); 4] = [
    ("Shift_L", "Shift"),
    ("Control_L", "Control"),
    ("Alt_L", "Mod1"),
    ("Super_L", "Mod4"),
];
const FIRST_MODIFIER: u32 = 9;
const FIRST_NAMED: u32 = FIRST_MODIFIER + MODIFIERS.len() as u32;
const FIRST_CHARACTER: u32 = FIRST_NAMED + Named::ALL.len() as u32;
const MOST_CHARACTERS: usize = 200;
const NAME: &str = "meridian-typing";

/// Whether the keymap text is a dedicated typing map (false for the
/// session's map).
pub fn typing_keymap(keymap: &str) -> bool {
    keymap.contains(&format!("xkb_keycodes \"{NAME}\""))
}

/// A stretch of text and what types it: the keymap to hand the client, if
/// it needs another than the last, and the protocol's codes of the keys to tap
/// in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stretch {
    pub keymap: Option<String>,
    pub codes: Vec<u32>,
}

/// The keys of text a compositor types itself, having no virtual keyboard to
/// hand keymaps to. A character keeps its key from one text to the next, as an
/// X11 client asks for the keymap only as it reads a key, and has to find that
/// key in whichever keymap is the newest by then.
#[derive(Debug, Default)]
pub struct TextKeys {
    characters: Vec<char>,
    given: bool,
}

impl TextKeys {
    /// What types `text`, in as many keymaps as its characters take.
    pub fn stretches(&mut self, text: &str) -> Vec<Stretch> {
        let mut stretches = Vec::new();
        let mut codes = Vec::new();
        for character in text.chars() {
            let code = if let Some(named) = named_for(character) {
                named.code()
            } else {
                let at = self.characters.iter().position(|&had| had == character);
                if at.is_none() && self.characters.len() == MOST_CHARACTERS {
                    stretches.push(Stretch {
                        keymap: (!self.given).then(|| keymap(&self.characters)),
                        codes: std::mem::take(&mut codes),
                    });
                    self.characters.clear();
                }
                let index = at.unwrap_or_else(|| {
                    self.characters.push(character);
                    self.given = false;
                    self.characters.len() - 1
                });
                FIRST_CHARACTER + index as u32
            };
            codes.push(code - 8);
        }
        stretches.push(Stretch {
            keymap: (!self.given).then(|| keymap(&self.characters)),
            codes,
        });
        self.given = true;
        stretches
    }
}

fn named_for(character: char) -> Option<Named> {
    match character {
        '\n' | '\r' => Some(Named::Return),
        '\t' => Some(Named::Tab),
        '\x08' => Some(Named::BackSpace),
        '\x1b' => Some(Named::Escape),
        _ => None,
    }
}

/// A key with no text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Named {
    Escape,
    Tab,
    BackSpace,
    Return,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    Delete,
    F1,
    F2,
    F3,
    F4,
    F5,
    F6,
    F7,
    F8,
    F9,
    F10,
    F11,
    F12,
}

impl Named {
    /// F1 to F12, in order.
    pub const FUNCTIONS: [Self; 12] = [
        Self::F1,
        Self::F2,
        Self::F3,
        Self::F4,
        Self::F5,
        Self::F6,
        Self::F7,
        Self::F8,
        Self::F9,
        Self::F10,
        Self::F11,
        Self::F12,
    ];
    const ALL: [Self; 25] = [
        Self::Escape,
        Self::Tab,
        Self::BackSpace,
        Self::Return,
        Self::Left,
        Self::Right,
        Self::Up,
        Self::Down,
        Self::Home,
        Self::End,
        Self::PageUp,
        Self::PageDown,
        Self::Delete,
        Self::F1,
        Self::F2,
        Self::F3,
        Self::F4,
        Self::F5,
        Self::F6,
        Self::F7,
        Self::F8,
        Self::F9,
        Self::F10,
        Self::F11,
        Self::F12,
    ];

    fn keysym(self) -> &'static str {
        match self {
            Self::Escape => "Escape",
            Self::Tab => "Tab",
            Self::BackSpace => "BackSpace",
            Self::Return => "Return",
            Self::Left => "Left",
            Self::Right => "Right",
            Self::Up => "Up",
            Self::Down => "Down",
            Self::Home => "Home",
            Self::End => "End",
            Self::PageUp => "Prior",
            Self::PageDown => "Next",
            Self::Delete => "Delete",
            Self::F1 => "F1",
            Self::F2 => "F2",
            Self::F3 => "F3",
            Self::F4 => "F4",
            Self::F5 => "F5",
            Self::F6 => "F6",
            Self::F7 => "F7",
            Self::F8 => "F8",
            Self::F9 => "F9",
            Self::F10 => "F10",
            Self::F11 => "F11",
            Self::F12 => "F12",
        }
    }

    fn code(self) -> u32 {
        let index = Self::ALL
            .iter()
            .position(|&named| named == self)
            .unwrap_or(0);
        FIRST_NAMED + index as u32
    }
}

/// Modifiers held for a key, by their bits in the keymap.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Modifiers(u32);

impl Modifiers {
    pub const NONE: Self = Self(0);
    pub const SHIFT: Self = Self(1);
    pub const CONTROL: Self = Self(1 << 2);
    pub const ALT: Self = Self(1 << 3);
    pub const SUPER: Self = Self(1 << 6);
}

impl BitOr for Modifiers {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

/// What is pressed: a key with no text, or a character's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Named(Named),
    Character(char),
}

pub struct Typist {
    keyboard: ZwpVirtualKeyboardV1,
    characters: Vec<char>,
    given: bool,
}

impl Typist {
    pub fn new(keyboard: ZwpVirtualKeyboardV1) -> Self {
        Self {
            keyboard,
            characters: Vec::new(),
            given: false,
        }
    }

    /// Types `text` into what has the keyboard.
    ///
    /// # Errors
    /// When the keymap with its characters cannot be written.
    pub fn type_text(&mut self, text: &str) -> std::io::Result<()> {
        let characters: Vec<char> = text.chars().collect();
        self.have(&characters)?;
        for character in characters {
            self.tap(self.code_of(character), Modifiers::NONE);
        }
        Ok(())
    }

    /// Presses `key` and lets go of it, `modifiers` held meanwhile.
    ///
    /// # Errors
    /// When a keymap with its key cannot be written.
    pub fn press(&mut self, key: Key, modifiers: Modifiers) -> std::io::Result<()> {
        let code = match key {
            Key::Named(named) => {
                self.have(&[])?;
                named.code()
            }
            Key::Character(character) => {
                self.have(&[character])?;
                self.code_of(character)
            }
        };
        self.tap(code, modifiers);
        Ok(())
    }

    fn code_of(&self, character: char) -> u32 {
        let index = self
            .characters
            .iter()
            .position(|&had| had == character)
            .unwrap_or(0);
        FIRST_CHARACTER + index as u32
    }

    fn have(&mut self, characters: &[char]) -> std::io::Result<()> {
        let mut missing: Vec<char> = characters
            .iter()
            .copied()
            .filter(|character| !self.characters.contains(character))
            .collect();
        missing.dedup();
        if self.given && missing.is_empty() {
            return Ok(());
        }
        if self.characters.len() + missing.len() > MOST_CHARACTERS {
            self.characters.clear();
        }
        for character in characters {
            if !self.characters.contains(character) {
                self.characters.push(*character);
            }
        }
        self.give_keymap()?;
        self.given = true;
        Ok(())
    }

    fn give_keymap(&self) -> std::io::Result<()> {
        let keymap = keymap(&self.characters);
        let file = rustix::fs::memfd_create("keymap", rustix::fs::MemfdFlags::CLOEXEC)?;
        let mut file = std::fs::File::from(file);
        file.write_all(keymap.as_bytes())?;
        self.keyboard.keymap(
            wl_keyboard::KeymapFormat::XkbV1.into(),
            file.as_fd(),
            u32::try_from(keymap.len()).unwrap_or(u32::MAX),
        );
        Ok(())
    }

    fn tap(&self, code: u32, modifiers: Modifiers) {
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_millis() as u32);
        if modifiers != Modifiers::NONE {
            self.keyboard.modifiers(modifiers.0, 0, 0, 0);
        }
        self.keyboard
            .key(time, code - 8, wl_keyboard::KeyState::Pressed.into());
        self.keyboard
            .key(time, code - 8, wl_keyboard::KeyState::Released.into());
        if modifiers != Modifiers::NONE {
            self.keyboard.modifiers(0, 0, 0, 0);
        }
    }
}

fn keymap(characters: &[char]) -> String {
    let (mut codes, mut symbols) = (String::new(), String::new());
    let mut key = |code: u32, keysym: &str| {
        let _ = write!(codes, "<K{code}> = {code};");
        let _ = write!(symbols, "key <K{code}> {{ [ {keysym} ] }};");
    };
    for (code, (keysym, _)) in (FIRST_MODIFIER..).zip(MODIFIERS) {
        key(code, keysym);
    }
    for named in Named::ALL {
        key(named.code(), named.keysym());
    }
    for (code, &character) in (FIRST_CHARACTER..).zip(characters) {
        key(code, &format!("U{:04X}", u32::from(character)));
    }
    // Xwayland drops a keymap that binds no modifier, keeping its own.
    for (code, (_, modifier)) in (FIRST_MODIFIER..).zip(MODIFIERS) {
        let _ = write!(symbols, "modifier_map {modifier} {{ <K{code}> }};");
    }
    let last = FIRST_CHARACTER + u32::try_from(characters.len()).unwrap_or(0);
    format!(
        "xkb_keymap {{\n\
         xkb_keycodes \"{NAME}\" {{ minimum = 8; maximum = {last}; {codes} }};\n\
         xkb_types {{ include \"complete\" }};\n\
         xkb_compatibility {{ include \"complete\" }};\n\
         xkb_symbols {{ {symbols} }};\n\
         }};\n\0"
    )
}

#[cfg(test)]
mod tests {
    use xkbcommon::xkb;

    use super::*;

    #[test]
    fn the_keymap_has_a_key_for_each_character_and_each_named_key() {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let keymap = xkb::Keymap::new_from_string(
            &context,
            keymap(&['ж', '😀']),
            xkb::KEYMAP_FORMAT_TEXT_V1,
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        )
        .expect("the keymap compiles");
        let typed = |code: u32| {
            let state = xkb::State::new(&keymap);
            state.key_get_utf8(xkb::Keycode::new(code))
        };
        assert_eq!(typed(FIRST_CHARACTER), "ж");
        assert_eq!(typed(FIRST_CHARACTER + 1), "😀");
        let state = xkb::State::new(&keymap);
        assert_eq!(
            state.key_get_one_sym(xkb::Keycode::new(Named::BackSpace.code())),
            xkb::Keysym::BackSpace
        );
        assert!(typing_keymap(&super::keymap(&[])));
        let control = keymap.mod_get_index(xkb::MOD_NAME_CTRL);
        assert_eq!(1 << control, Modifiers::CONTROL.0);
        let shift = keymap.mod_get_index(xkb::MOD_NAME_SHIFT);
        assert_eq!(1 << shift, Modifiers::SHIFT.0);
    }

    #[test]
    fn text_past_a_keymap_s_keys_goes_on_in_another() {
        let text: String = (0..MOST_CHARACTERS as u32 + 5)
            .filter_map(|at| char::from_u32(0x4e00 + at))
            .collect();
        let stretches = TextKeys::default().stretches(&format!("{text}\n"));
        assert_eq!(stretches.len(), 2);
        assert!(stretches.iter().all(|stretch| stretch.keymap.is_some()));
        assert_eq!(stretches[0].codes.len(), MOST_CHARACTERS);
        assert_eq!(stretches[1].codes.len(), 6);
        assert_eq!(
            stretches[1].codes[5],
            Named::Return.code() - 8,
            "a newline is the Return key"
        );
    }

    #[test]
    fn a_character_keeps_its_key_from_one_text_to_the_next() {
        let mut keys = TextKeys::default();
        let first = keys.stretches("öд").remove(0);
        assert!(first.keymap.is_some());
        let again = keys.stretches("дö").remove(0);
        assert_eq!(again.keymap, None, "nothing new to give");
        assert_eq!(again.codes, [first.codes[1], first.codes[0]]);
        let more = keys.stretches("✓ö").remove(0);
        assert!(more.keymap.is_some());
        assert_eq!(more.codes[1], first.codes[0]);
    }
}
