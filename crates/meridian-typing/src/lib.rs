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
const MAX_CHARACTERS: usize = 200;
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
        let Ok(()) = self.step_text::<std::convert::Infallible>(text, |keymap, codes| {
            stretches.push(Stretch {
                keymap,
                codes: codes.to_vec(),
            });
            Ok(())
        });
        stretches
    }

    fn step_text<E>(
        &mut self,
        text: &str,
        mut emit: impl FnMut(Option<String>, &[u32]) -> Result<(), E>,
    ) -> Result<(), E> {
        let mut codes = Vec::new();
        for character in text.chars() {
            if let Some(named) = named_for(character) {
                codes.push(named.code() - 8);
                continue;
            }
            let at = self.characters.iter().position(|&had| had == character);
            if at.is_none() && self.characters.len() == MAX_CHARACTERS {
                if !codes.is_empty() {
                    let map = (!self.given).then(|| keymap(&self.characters));
                    emit(map, &codes)?;
                    self.given = true;
                    codes.clear();
                }
                self.given = false;
                self.characters.clear();
            }
            let index = at.unwrap_or_else(|| {
                self.given = false;
                self.characters.push(character);
                self.characters.len() - 1
            });
            codes.push(FIRST_CHARACTER + index as u32 - 8);
        }
        let map = (!self.given).then(|| keymap(&self.characters));
        emit(map, &codes)?;
        self.given = true;
        Ok(())
    }

    fn step_press<E>(
        &mut self,
        key: Key,
        emit: impl FnOnce(Option<String>, u32) -> Result<(), E>,
    ) -> Result<(), E> {
        let code = match key {
            Key::Named(named) => named.code(),
            Key::Character(character) => {
                if let Some(named) = named_for(character) {
                    named.code()
                } else {
                    self.ensure_character(character)
                }
            }
        };
        let map = (!self.given).then(|| keymap(&self.characters));
        emit(map, code - 8)?;
        self.given = true;
        Ok(())
    }

    fn ensure_character(&mut self, character: char) -> u32 {
        if let Some(index) = self.characters.iter().position(|&had| had == character) {
            return FIRST_CHARACTER + index as u32;
        }
        if self.characters.len() == MAX_CHARACTERS {
            self.given = false;
            self.characters.clear();
        }
        self.given = false;
        self.characters.push(character);
        FIRST_CHARACTER + (self.characters.len() - 1) as u32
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
    keys: TextKeys,
}

impl Typist {
    pub fn new(keyboard: ZwpVirtualKeyboardV1) -> Self {
        Self {
            keyboard,
            keys: TextKeys::default(),
        }
    }

    /// Types `text` into what has the keyboard.
    ///
    /// # Errors
    /// When the keymap with its characters cannot be written.
    pub fn type_text(&mut self, text: &str) -> std::io::Result<()> {
        let keyboard = &self.keyboard;
        self.keys.step_text(text, |map, codes| {
            if let Some(map) = map {
                give_keymap(keyboard, &map)?;
            }
            for &code in codes {
                tap(keyboard, code, Modifiers::NONE);
            }
            Ok(())
        })
    }

    /// Presses `key` and lets go of it, `modifiers` held meanwhile.
    ///
    /// # Errors
    /// When a keymap with its key cannot be written.
    pub fn press(&mut self, key: Key, modifiers: Modifiers) -> std::io::Result<()> {
        let keyboard = &self.keyboard;
        self.keys.step_press(key, |map, code| {
            if let Some(map) = map {
                give_keymap(keyboard, &map)?;
            }
            tap(keyboard, code, modifiers);
            Ok(())
        })
    }
}

fn give_keymap(keyboard: &ZwpVirtualKeyboardV1, keymap: &str) -> std::io::Result<()> {
    let file = rustix::fs::memfd_create("keymap", rustix::fs::MemfdFlags::CLOEXEC)?;
    let mut file = std::fs::File::from(file);
    file.write_all(keymap.as_bytes())?;
    keyboard.keymap(
        wl_keyboard::KeymapFormat::XkbV1.into(),
        file.as_fd(),
        u32::try_from(keymap.len()).unwrap_or(u32::MAX),
    );
    Ok(())
}

fn tap(keyboard: &ZwpVirtualKeyboardV1, keycode: u32, modifiers: Modifiers) {
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u32);
    if modifiers != Modifiers::NONE {
        keyboard.modifiers(modifiers.0, 0, 0, 0);
    }
    keyboard.key(time, keycode, wl_keyboard::KeyState::Pressed.into());
    keyboard.key(time, keycode, wl_keyboard::KeyState::Released.into());
    if modifiers != Modifiers::NONE {
        keyboard.modifiers(0, 0, 0, 0);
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
        let text: String = (0..MAX_CHARACTERS as u32 + 5)
            .filter_map(|at| char::from_u32(0x4e00 + at))
            .collect();
        let stretches = TextKeys::default().stretches(&format!("{text}\n"));
        assert_eq!(stretches.len(), 2);
        assert!(stretches.iter().all(|stretch| stretch.keymap.is_some()));
        assert_eq!(stretches[0].codes.len(), MAX_CHARACTERS);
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

    #[test]
    fn typist_uses_named_keys_chunks_past_limit_and_deduplicates_non_adjacent() {
        use wayland_client::{Connection, Proxy};

        let (client, _server) = std::os::unix::net::UnixStream::pair().expect("socket pair");
        let connection = Connection::from_socket(client).expect("connection");
        let keyboard = ZwpVirtualKeyboardV1::inert(connection.backend().downgrade());
        let mut typist = Typist::new(keyboard);

        typist.type_text("a\nb\tc").expect("type named whitespace");
        assert!(
            !typist.keys.characters.contains(&'\n') && !typist.keys.characters.contains(&'\t'),
            "newlines and tabs must use Named keys instead of Unicode character slots"
        );

        let over_limit: String = (0..MAX_CHARACTERS as u32 + 30)
            .filter_map(|at| char::from_u32(0x4e00 + at))
            .collect();
        typist.type_text(&over_limit).expect("type over limit");
        assert!(
            typist.keys.characters.len() <= MAX_CHARACTERS,
            "character slots {} must never exceed {MAX_CHARACTERS}",
            typist.keys.characters.len()
        );

        let (client2, _server2) = std::os::unix::net::UnixStream::pair().expect("socket pair");
        let connection2 = Connection::from_socket(client2).expect("connection");
        let keyboard2 = ZwpVirtualKeyboardV1::inert(connection2.backend().downgrade());
        let mut dedup = Typist::new(keyboard2);
        let base: String = (0..MAX_CHARACTERS as u32 - 2)
            .filter_map(|at| char::from_u32(0x4e00 + at))
            .collect();
        dedup.type_text(&base).expect("fill 198 slots");
        dedup.type_text("XYX").expect("type non-adjacent duplicate");
        assert_eq!(
            dedup.keys.characters.len(),
            MAX_CHARACTERS,
            "non-adjacent duplicate XYX must fit in the 2 remaining slots without resetting"
        );
    }

    #[test]
    fn stretches_do_not_emit_empty_prefix_when_full() {
        let mut keys = TextKeys::default();
        let full: String = (0..MAX_CHARACTERS as u32)
            .filter_map(|at| char::from_u32(0x4e00 + at))
            .collect();
        let _ = keys.stretches(&full);
        let next = keys.stretches("a");
        assert_eq!(next.len(), 1);
        assert!(next[0].keymap.is_some());
        assert_eq!(next[0].codes.len(), 1);
    }

    fn compile_keymap(context: &xkb::Context, map: String) -> xkb::State {
        let compiled = xkb::Keymap::new_from_string(
            context,
            map,
            xkb::KEYMAP_FORMAT_TEXT_V1,
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        )
        .expect("keymap compiles");
        xkb::State::new(&compiled)
    }

    #[test]
    fn failed_keymap_delivery_keeps_given_false_until_next_success() {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let mut keys = TextKeys::default();
        let mut keymaps = Vec::new();
        let mut tapped = Vec::new();

        keys.step_text::<std::io::Error>("a", |map, codes| {
            keymaps.extend(map);
            tapped.extend_from_slice(codes);
            Ok(())
        })
        .expect("first keymap succeeds");
        assert!(keys.given);

        let failed = keys.step_text("b", |map, _| {
            assert!(map.is_some());
            Err(std::io::Error::other("memfd failed"))
        });
        assert!(failed.is_err());
        assert!(!keys.given);

        keys.step_text::<std::io::Error>("b\n\t", |map, codes| {
            keymaps.push(map.expect("must resend keymap after earlier failure"));
            tapped.extend_from_slice(codes);
            Ok(())
        })
        .expect("retry succeeds");
        assert!(keys.given);

        let state = compile_keymap(&context, keymaps.pop().expect("compiled keymap"));
        assert_eq!(state.key_get_utf8(xkb::Keycode::new(tapped[1] + 8)), "b");
        assert_eq!(
            state.key_get_one_sym(xkb::Keycode::new(tapped[2] + 8)),
            xkb::Keysym::Return
        );
        assert_eq!(
            state.key_get_one_sym(xkb::Keycode::new(tapped[3] + 8)),
            xkb::Keysym::Tab
        );

        let press_failed = keys.step_press(Key::Character('c'), |map, _| {
            assert!(map.is_some());
            Err(std::io::Error::other("memfd failed"))
        });
        assert!(press_failed.is_err());
        assert!(!keys.given);

        let mut press_result = None;
        keys.step_press::<std::io::Error>(Key::Character('c'), |map, code| {
            press_result = Some((map.expect("press retry must resend keymap"), code));
            Ok(())
        })
        .expect("press retry succeeds");
        let (press_map, press_code) = press_result.expect("press emitted");
        let press_state = compile_keymap(&context, press_map);
        assert_eq!(
            press_state.key_get_utf8(xkb::Keycode::new(press_code + 8)),
            "c"
        );
    }
}
