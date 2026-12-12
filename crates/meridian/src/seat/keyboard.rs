//! The keyboard: its keymap, the keys and modifiers the surface with the
//! keyboard hears of, and which surface that is.

use std::{
    ffi::CString,
    io,
    os::fd::{AsFd, BorrowedFd, OwnedFd},
    sync::atomic::{AtomicU64, Ordering},
};

use rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, memfd_create};
use wayland_protocols_misc::{
    zwp_input_method_v2::server::zwp_input_method_keyboard_grab_v2::ZwpInputMethodKeyboardGrabV2,
    zwp_virtual_keyboard_v1::server::zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
};
use wayland_server::{
    Client, DataInit, DisplayHandle, Resource,
    backend::ClientId,
    protocol::{
        wl_keyboard::{self, KeymapFormat, WlKeyboard},
        wl_surface::WlSurface,
    },
};

pub use xkbcommon::xkb::{self, Keycode, Keysym};

use super::{
    events::{InputTime, KeyState},
    serials,
    timestamps::Stamps,
};
use crate::{dispatch::Requests, serial::Serial, state::State};

static KEYMAPS: AtomicU64 = AtomicU64::new(1);

/// The keymap compiled to text in a sealed file, one for every client: a
/// client maps it but cannot change it under the others.
#[derive(Debug)]
pub struct KeymapFile {
    file: OwnedFd,
    size: u32,
    id: u64,
}

impl KeymapFile {
    pub fn new(keymap: &xkb::Keymap) -> io::Result<Self> {
        let text = CString::new(keymap.get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1))
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        let bytes = text.as_bytes_with_nul();
        let file = memfd_create(
            c"meridian-keymap",
            MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
        )?;
        let mut written = 0;
        while written < bytes.len() {
            written += rustix::io::write(&file, &bytes[written..])?;
        }
        fcntl_add_seals(
            &file,
            SealFlags::SHRINK | SealFlags::GROW | SealFlags::WRITE | SealFlags::SEAL,
        )?;
        let size = u32::try_from(bytes.len())
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        Ok(Self {
            file,
            size,
            id: KEYMAPS.fetch_add(1, Ordering::Relaxed),
        })
    }

    pub fn fd(&self) -> BorrowedFd<'_> {
        self.file.as_fd()
    }

    pub fn size(&self) -> u32 {
        self.size
    }

    fn send(&self, keyboard: &WlKeyboard) {
        keyboard.keymap(KeymapFormat::XkbV1, self.fd(), self.size);
        if let Some(data) = keyboard.data::<KeyboardData>() {
            data.keymap.store(self.id, Ordering::Relaxed);
        }
    }

    fn ready(&self, keyboard: &WlKeyboard) {
        let has = keyboard
            .data::<KeyboardData>()
            .is_some_and(|data| data.keymap.load(Ordering::Relaxed) == self.id);
        if !has {
            self.send(keyboard);
        }
    }
}

/// The modifiers in effect, and serialized as clients are told them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ModifiersState {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub caps_lock: bool,
    pub logo: bool,
    pub num_lock: bool,
    pub serialized: SerializedModifiers,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SerializedModifiers {
    pub depressed: u32,
    pub latched: u32,
    pub locked: u32,
    pub layout: u32,
}

impl SerializedModifiers {
    fn of(state: &xkb::State) -> Self {
        Self {
            depressed: state.serialize_mods(xkb::STATE_MODS_DEPRESSED),
            latched: state.serialize_mods(xkb::STATE_MODS_LATCHED),
            locked: state.serialize_mods(xkb::STATE_MODS_LOCKED),
            layout: state.serialize_layout(xkb::STATE_LAYOUT_EFFECTIVE),
        }
    }

    fn send(self, keyboard: &WlKeyboard, serial: Serial) {
        keyboard.modifiers(
            serial.into(),
            self.depressed,
            self.latched,
            self.locked,
            self.layout,
        );
    }
}

impl ModifiersState {
    fn of(state: &xkb::State) -> Self {
        let active = |name| state.mod_name_is_active(name, xkb::STATE_MODS_EFFECTIVE);
        Self {
            ctrl: active(xkb::MOD_NAME_CTRL),
            alt: active(xkb::MOD_NAME_ALT),
            shift: active(xkb::MOD_NAME_SHIFT),
            caps_lock: active(xkb::MOD_NAME_CAPS),
            logo: active(xkb::MOD_NAME_LOGO),
            num_lock: active(xkb::MOD_NAME_NUM),
            serialized: SerializedModifiers::of(state),
        }
    }
}

/// The keyboards' lights.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LedState {
    pub num: bool,
    pub caps: bool,
    pub scroll: bool,
}

impl LedState {
    fn of(state: &xkb::State) -> Self {
        Self {
            num: state.led_name_is_active(xkb::LED_NAME_NUM),
            caps: state.led_name_is_active(xkb::LED_NAME_CAPS),
            scroll: state.led_name_is_active(xkb::LED_NAME_SCROLL),
        }
    }
}

/// The layouts, variants and options a keymap is made from.
#[derive(Debug, Clone, Copy, Default)]
pub struct XkbConfig<'a> {
    pub layout: &'a str,
    pub variant: &'a str,
    pub options: Option<&'a str>,
}

impl XkbConfig<'_> {
    fn compile(&self, context: &xkb::Context) -> io::Result<xkb::Keymap> {
        xkb::Keymap::new_from_names(
            context,
            "",
            "",
            self.layout,
            self.variant,
            self.options.map(str::to_owned),
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        )
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "xkbcommon compiled no keymap"))
    }
}

/// The symbols a key gives, read as it went down or up.
#[derive(Debug, Clone)]
pub struct KeySyms {
    /// With the modifiers and layout in effect.
    pub modified: Vec<Keysym>,
    /// On the first level of the layout in effect, as if no modifier were
    /// held.
    pub raw: Vec<Keysym>,
    /// The first raw one when it is Latin or no character, else the first
    /// Latin letter of another layout: what a shortcut naming a letter is
    /// matched against on a layout without Latin letters.
    pub latin: Option<Keysym>,
    /// The level-1 ASCII digit on layouts where top-row digits require Shift
    /// (such as AZERTY or Czech), used as a fallback for digit shortcuts.
    pub shifted_digit: Option<Keysym>,
}

impl KeySyms {
    /// The one symbol the key gives, as when it types.
    pub fn modified_sym(&self) -> Keysym {
        self.modified.first().copied().unwrap_or(Keysym::NoSymbol)
    }
}

#[derive(Debug)]
enum Grab {
    Method(ZwpInputMethodKeyboardGrabV2),
}

struct Virtual {
    object: ZwpVirtualKeyboardV1,
    typed: Option<Typed>,
}

struct Typed {
    file: KeymapFile,
    state: xkb::State,
    held: Vec<u32>,
    modifiers: SerializedModifiers,
}

/// Keys told to a surface apart from the one with the keyboard, with modifiers
/// of their own: those at a PC whose session a stream has, for its lock.
pub struct KeysAside {
    state: xkb::State,
    surface: Option<WlSurface>,
    held: Vec<Keycode>,
}

pub struct Keyboard {
    context: xkb::Context,
    keymap: xkb::Keymap,
    state: xkb::State,
    file: KeymapFile,
    resources: Vec<WlKeyboard>,
    focus: Option<WlSurface>,
    last_enter: Option<Serial>,
    last_press: Option<(Serial, WlSurface)>,
    held: Vec<Keycode>,
    forwarded: Vec<Keycode>,
    modifiers: ModifiersState,
    leds: LedState,
    repeat: (i32, i32),
    grab: Option<Grab>,
    virtuals: Vec<Virtual>,
    typed_by: Option<ZwpVirtualKeyboardV1>,
    text_keys: meridian_typing::TextKeys,
    text_keymap: Option<KeymapFile>,
    text_typed: bool,
}

impl Keyboard {
    pub fn new(config: XkbConfig<'_>, rate: i32, delay: i32) -> io::Result<Self> {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let keymap = config.compile(&context)?;
        let state = xkb::State::new(&keymap);
        let file = KeymapFile::new(&keymap)?;
        Ok(Self {
            modifiers: ModifiersState::of(&state),
            leds: LedState::of(&state),
            context,
            keymap,
            state,
            file,
            resources: Vec::new(),
            focus: None,
            last_enter: None,
            last_press: None,
            held: Vec::new(),
            forwarded: Vec::new(),
            repeat: (rate, delay),
            grab: None,
            virtuals: Vec::new(),
            typed_by: None,
            text_keys: meridian_typing::TextKeys::default(),
            text_keymap: None,
            text_typed: false,
        })
    }

    pub fn current_focus(&self) -> Option<&WlSurface> {
        self.focus.as_ref()
    }

    pub fn last_enter(&self) -> Option<Serial> {
        self.last_enter
    }

    pub fn last_press(&self) -> Option<&(Serial, WlSurface)> {
        self.last_press.as_ref()
    }

    pub fn modifier_state(&self) -> ModifiersState {
        self.modifiers
    }

    pub fn led_state(&self) -> LedState {
        self.leds
    }

    pub fn keymap(&self) -> &xkb::Keymap {
        &self.keymap
    }

    /// The layouts, in order.
    pub fn layouts(&self) -> impl Iterator<Item = u32> + use<> {
        0..self.keymap.num_layouts()
    }

    pub fn layout_name(&self, layout: u32) -> &str {
        self.keymap.layout_get_name(layout)
    }

    pub fn active_layout(&self) -> u32 {
        self.state.serialize_layout(xkb::STATE_LAYOUT_EFFECTIVE)
    }

    /// The symbols of a key on the first level of a layout.
    pub fn raw_syms_in_layout(&self, code: Keycode, layout: u32) -> &[Keysym] {
        self.keymap.key_get_syms_by_level(code, layout, 0)
    }

    /// The key that gives a symbol in the layout in effect, on any level.
    pub fn keycode_for_keysym(&self, keysym: Keysym) -> Option<Keycode> {
        let layout = self.active_layout();
        let mut found = None;
        self.keymap.key_for_each(|keymap, code| {
            if found.is_some() {
                return;
            }
            for level in 0..keymap.num_levels_for_key(code, layout) {
                if keymap
                    .key_get_syms_by_level(code, layout, level)
                    .contains(&keysym)
                {
                    found = Some(code);
                    return;
                }
            }
        });
        found
    }

    /// The key that types a symbol in the layout in effect, and whether it
    /// takes Shift: levels past those are reached by holding what a client
    /// might take for a shortcut.
    pub fn key_typing(&self, keysym: Keysym) -> Option<(Keycode, bool)> {
        let layout = self.active_layout();
        let mut found = None;
        self.keymap.key_for_each(|keymap, code| {
            let has = |level| {
                keymap
                    .key_get_syms_by_level(code, layout, level)
                    .contains(&keysym)
            };
            if has(0) && found.is_none_or(|(_, shifted)| shifted) {
                found = Some((code, false));
            } else if has(1) && found.is_none() {
                found = Some((code, true));
            }
        });
        found
    }

    pub fn key_syms(&self, code: Keycode) -> KeySyms {
        let layout = self.state.key_get_layout(code);
        let raw = self.keymap.key_get_syms_by_level(code, layout, 0).to_vec();
        let latin = raw.first().copied().and_then(|first| {
            if first
                .key_char()
                .is_none_or(|character| character.is_ascii())
            {
                return Some(first);
            }
            self.layouts()
                .filter(|&other| other != layout)
                .find_map(|other| {
                    self.raw_syms_in_layout(code, other)
                        .first()
                        .copied()
                        .filter(|sym| {
                            sym.key_char()
                                .is_some_and(|key| key.is_ascii() && !key.is_ascii_control())
                        })
                })
                .or(Some(first))
        });
        let shifted_digit = self
            .keymap
            .key_get_syms_by_level(code, layout, 1)
            .first()
            .copied()
            .filter(|sym| sym.key_char().is_some_and(|ch| ch.is_ascii_digit()));
        KeySyms {
            modified: self.state.key_get_syms(code).to_vec(),
            raw,
            latin,
            shifted_digit,
        }
    }

    #[cfg(test)]
    pub(crate) fn update_key_for_test(&mut self, code: Keycode, state: KeyState) {
        let _ = self.update_key(code, state);
    }

    #[cfg(test)]
    pub(crate) fn select_layout_for_test(&mut self, layout: u32) {
        let modifiers = self.modifiers.serialized;
        let _ = self.set_mask(
            modifiers.depressed,
            modifiers.latched,
            modifiers.locked,
            layout % self.keymap.num_layouts().max(1),
        );
    }

    fn update_key(&mut self, code: Keycode, state: KeyState) -> Option<Changed> {
        let direction = match state {
            KeyState::Pressed if self.held.contains(&code) => return None,
            KeyState::Pressed => {
                self.held.push(code);
                xkb::KeyDirection::Down
            }
            KeyState::Released => {
                let at = self.held.iter().position(|&held| held == code)?;
                self.held.swap_remove(at);
                xkb::KeyDirection::Up
            }
        };
        let components = self.state.update_key(code, direction);
        Some(self.state_changed(components))
    }

    fn state_changed(&mut self, components: xkb::StateComponent) -> Changed {
        let modifiers = components != 0 && {
            let now = ModifiersState::of(&self.state);
            std::mem::replace(&mut self.modifiers, now) != now
        };
        let leds = {
            let now = LedState::of(&self.state);
            std::mem::replace(&mut self.leds, now) != now
        };
        Changed { modifiers, leds }
    }

    fn typed(&self, object: &ZwpVirtualKeyboardV1) -> Option<&Typed> {
        self.virtuals
            .iter()
            .find(|keyboard| keyboard.object == *object)
            .and_then(|keyboard| keyboard.typed.as_ref())
    }

    fn typed_mut(&mut self, object: &ZwpVirtualKeyboardV1) -> Option<&mut Typed> {
        self.virtuals
            .iter_mut()
            .find(|keyboard| keyboard.object == *object)
            .and_then(|keyboard| keyboard.typed.as_mut())
    }

    fn typing(&self) -> Option<&Typed> {
        self.typed_by.as_ref().and_then(|object| self.typed(object))
    }

    fn source_file(&self) -> &KeymapFile {
        self.typing().map_or(&self.file, |typed| &typed.file)
    }

    /// Keys to tell apart from the keyboard's own, in the layout in use and
    /// with its Caps Lock and Num Lock.
    pub fn keys_aside(&self) -> KeysAside {
        let mut state = xkb::State::new(&self.keymap);
        let modifiers = self.modifiers.serialized;
        state.update_mask(0, 0, modifiers.locked, 0, 0, modifiers.layout);
        KeysAside {
            state,
            surface: None,
            held: Vec::new(),
        }
    }

    /// Tells `surface` of a key, the keyboard coming to it first if it has
    /// not. The keyboard's own focus knows nothing of it.
    pub fn send_aside(
        &self,
        keys: &mut KeysAside,
        surface: &WlSurface,
        code: Keycode,
        state: KeyState,
        time: InputTime,
    ) {
        let direction = match state {
            KeyState::Pressed if keys.held.contains(&code) => return,
            KeyState::Pressed => {
                keys.held.push(code);
                xkb::KeyDirection::Down
            }
            KeyState::Released => {
                let Some(at) = keys.held.iter().position(|&held| held == code) else {
                    return;
                };
                keys.held.swap_remove(at);
                xkb::KeyDirection::Up
            }
        };
        let serial = Serial::next();
        if keys.surface.as_ref() != Some(surface) {
            keys.surface = Some(surface.clone());
            let modifiers = SerializedModifiers::of(&keys.state);
            for keyboard in self.ready_keyboards_of(surface) {
                keyboard.enter(serial.into(), surface, Vec::new());
                modifiers.send(keyboard, serial);
            }
        }
        let changed = keys.state.update_key(code, direction);
        let wayland_state = match state {
            KeyState::Pressed => wl_keyboard::KeyState::Pressed,
            KeyState::Released => wl_keyboard::KeyState::Released,
        };
        let modifiers = SerializedModifiers::of(&keys.state);
        for keyboard in self.ready_keyboards_of(surface) {
            stamp(keyboard, time);
            keyboard.key(serial.into(), time.millis(), code.raw() - 8, wayland_state);
            if changed != 0 {
                modifiers.send(keyboard, serial);
            }
        }
        serials::note(surface, serial);
    }

    fn source_modifiers(&self) -> SerializedModifiers {
        self.typing()
            .map_or(self.modifiers.serialized, |typed| typed.modifiers)
    }

    fn ready_keyboards_of<'a>(
        &'a self,
        surface: &'a WlSurface,
    ) -> impl Iterator<Item = &'a WlKeyboard> {
        let file = self.source_file();
        let alive = surface.is_alive();
        self.resources
            .iter()
            .filter(move |keyboard| alive && keyboard.id().same_client_as(&surface.id()))
            .inspect(move |keyboard| file.ready(keyboard))
    }

    fn send_modifiers(&self, serial: Serial, locked: bool) {
        match self.grab.as_ref().filter(|_| !locked) {
            Some(Grab::Method(grab)) => {
                let modifiers = self.modifiers.serialized;
                grab.modifiers(
                    serial.into(),
                    modifiers.depressed,
                    modifiers.latched,
                    modifiers.locked,
                    modifiers.layout,
                );
            }
            None => self.send_focus_modifiers(serial),
        }
    }

    fn send_focus_modifiers(&self, serial: Serial) {
        let Some(focus) = &self.focus else {
            return;
        };
        let modifiers = self.source_modifiers();
        for keyboard in self.ready_keyboards_of(focus) {
            modifiers.send(keyboard, serial);
        }
        serials::note(focus, serial);
    }

    fn entered_keys(&self) -> Vec<u8> {
        match self.typing() {
            Some(typed) => typed
                .held
                .iter()
                .flat_map(|code| code.to_ne_bytes())
                .collect(),
            None => self
                .forwarded
                .iter()
                .flat_map(|code| (code.raw() - 8).to_ne_bytes())
                .collect(),
        }
    }

    fn enter(&mut self, surface: &WlSurface, serial: Serial) {
        let keys = self.entered_keys();
        let modifiers = self.source_modifiers();
        for keyboard in self.ready_keyboards_of(surface) {
            keyboard.enter(serial.into(), surface, keys.clone());
            modifiers.send(keyboard, serial);
        }
        serials::note(surface, serial);
        self.last_enter = Some(serial);
    }

    fn leave(&self, surface: &WlSurface, serial: Serial) {
        if !surface.is_alive() {
            return;
        }
        for keyboard in self
            .resources
            .iter()
            .filter(|keyboard| keyboard.id().same_client_as(&surface.id()))
        {
            keyboard.leave(serial.into(), surface);
        }
        serials::note(surface, serial);
    }

    fn set_keymap(&mut self, keymap: xkb::Keymap) -> io::Result<Changed> {
        let file = KeymapFile::new(&keymap)?;
        // Bits name other modifiers in another keymap, so the locks are
        // carried by name.
        let mut locked = 0;
        for (name, on) in [
            (xkb::MOD_NAME_NUM, self.modifiers.num_lock),
            (xkb::MOD_NAME_CAPS, self.modifiers.caps_lock),
        ] {
            let bit = keymap.mod_get_index(name);
            if on && bit != xkb::MOD_INVALID {
                locked |= 1 << bit;
            }
        }
        let layout = self
            .active_layout()
            .min(keymap.num_layouts().saturating_sub(1));
        let mut state = xkb::State::new(&keymap);
        // Keycodes are evdev's in every keymap, so the keys held are held in
        // the new one too.
        for &code in &self.held {
            state.update_key(code, xkb::KeyDirection::Down);
        }
        state.update_mask(
            state.serialize_mods(xkb::STATE_MODS_DEPRESSED),
            state.serialize_mods(xkb::STATE_MODS_LATCHED),
            locked,
            0,
            0,
            layout,
        );
        self.keymap = keymap;
        self.state = state;
        self.file = file;
        if self.typed_by.is_none() {
            for keyboard in &self.resources {
                self.file.send(keyboard);
            }
        }
        Ok(self.state_changed(xkb::STATE_MODS_EFFECTIVE))
    }

    fn set_mask(&mut self, depressed: u32, latched: u32, locked: u32, layout: u32) -> Changed {
        let components = self
            .state
            .update_mask(depressed, latched, locked, 0, 0, layout);
        self.state_changed(components)
    }
}

/// What a key or a change to the state changed.
#[derive(Debug, Clone, Copy, Default)]
pub struct Changed {
    pub modifiers: bool,
    pub leds: bool,
}

impl State {
    pub(crate) fn update_key(
        &mut self,
        code: Keycode,
        state: KeyState,
    ) -> Option<(Changed, KeySyms)> {
        let changed = self.seat.keyboard.update_key(code, state)?;
        let syms = self.seat.keyboard.key_syms(code);
        if changed.leds {
            self.backend.update_leds(self.seat.keyboard.leds);
        }
        Some((changed, syms))
    }

    pub(crate) fn forward_key(
        &mut self,
        code: Keycode,
        state: KeyState,
        serial: Serial,
        time: InputTime,
        changed: Changed,
    ) {
        let locked = self.locked();
        let keyboard = &mut self.seat.keyboard;
        match state {
            KeyState::Pressed => keyboard.forwarded.push(code),
            KeyState::Released => keyboard.forwarded.retain(|&held| held != code),
        }
        let wayland_state = match state {
            KeyState::Pressed => wl_keyboard::KeyState::Pressed,
            KeyState::Released => wl_keyboard::KeyState::Released,
        };
        match keyboard.grab.as_ref().filter(|_| !locked) {
            Some(Grab::Method(grab)) => {
                grab.key(serial.into(), time.millis(), code.raw() - 8, wayland_state);
            }
            None => {
                let text_typed = std::mem::take(&mut keyboard.text_typed);
                if keyboard.typed_by.take().is_some() || text_typed {
                    keyboard.send_focus_modifiers(serial);
                }
                if let Some(focus) = &keyboard.focus {
                    for wl_keyboard in keyboard.ready_keyboards_of(focus) {
                        stamp(wl_keyboard, time);
                        wl_keyboard.key(
                            serial.into(),
                            time.millis(),
                            code.raw() - 8,
                            wayland_state,
                        );
                    }
                    serials::note(focus, serial);
                    if state == KeyState::Pressed {
                        keyboard.last_press = Some((serial, focus.clone()));
                    }
                }
            }
        }
        if changed.modifiers {
            keyboard.send_modifiers(serial, locked);
        }
    }

    pub(crate) fn tell_modifiers(&self, changed: Changed) {
        let locked = self.locked();
        let keyboard = &self.seat.keyboard;
        let grabbed = !locked && keyboard.grab.is_some();
        if changed.modifiers && (grabbed || keyboard.typed_by.is_none()) {
            keyboard.send_modifiers(Serial::next(), locked);
        }
    }

    pub(crate) fn set_keyboard_focus(&mut self, focus: Option<WlSurface>) {
        let keyboard = &mut self.seat.keyboard;
        if keyboard.focus == focus {
            return;
        }
        let serial = Serial::next();
        if let Some(left) = keyboard.focus.take() {
            keyboard.leave(&left, serial);
        }
        keyboard.last_enter = None;
        keyboard.text_typed = false;
        if let Some(entered) = &focus {
            keyboard.enter(entered, serial);
        }
        let focused = focus.clone();
        keyboard.focus = focus;
        self.keyboard_focus_changed(focused.as_ref());
    }

    fn keyboard_focus_changed(&mut self, focused: Option<&WlSurface>) {
        self.text_input_focus(focused);
        let client = focused.and_then(|surface| self.display.get_client(surface.id()).ok());
        self.selection_focus(client.map(|client| client.id()));
        self.focus_x11(focused);
        self.shortcuts_follow_focus(focused);
    }

    pub(crate) fn grab_keyboard_for(&mut self, grab: ZwpInputMethodKeyboardGrabV2) {
        if self.locked() {
            return;
        }
        let keyboard = &mut self.seat.keyboard;
        grab.keymap(
            KeymapFormat::XkbV1,
            keyboard.file.fd(),
            keyboard.file.size(),
        );
        let (rate, delay) = keyboard.repeat;
        grab.repeat_info(rate, delay);
        let modifiers = keyboard.modifiers.serialized;
        grab.modifiers(
            Serial::next().into(),
            modifiers.depressed,
            modifiers.latched,
            modifiers.locked,
            modifiers.layout,
        );
        keyboard.grab = Some(Grab::Method(grab));
    }

    pub(crate) fn ungrab_keyboard_for(&mut self, grab: &ZwpInputMethodKeyboardGrabV2) {
        let keyboard = &mut self.seat.keyboard;
        if matches!(&keyboard.grab, Some(Grab::Method(held)) if held == grab) {
            keyboard.grab = None;
        }
    }

    pub(crate) fn unset_keyboard_grab(&mut self) {
        self.seat.keyboard.grab = None;
    }

    pub(crate) fn set_xkb_config(&mut self, config: XkbConfig<'_>) -> io::Result<()> {
        let locked = self.locked();
        let keyboard = &mut self.seat.keyboard;
        let keymap = config.compile(&keyboard.context)?;
        keyboard.set_keymap(keymap)?;
        if !locked && let Some(Grab::Method(grab)) = &keyboard.grab {
            grab.keymap(
                KeymapFormat::XkbV1,
                keyboard.file.fd(),
                keyboard.file.size(),
            );
        }
        self.backend.update_leds(self.seat.keyboard.leds);
        // Modifiers follow a keymap whatever they are, as their bits may
        // mean others in it.
        self.tell_modifiers(Changed {
            modifiers: true,
            leds: false,
        });
        Ok(())
    }

    pub(crate) fn set_repeat(&mut self, rate: i32, delay: i32) {
        let locked = self.locked();
        let keyboard = &mut self.seat.keyboard;
        keyboard.repeat = (rate, delay);
        for wl_keyboard in &keyboard.resources {
            if wl_keyboard.version() >= 4 {
                wl_keyboard.repeat_info(rate, delay);
            }
        }
        if !locked && let Some(Grab::Method(grab)) = &keyboard.grab {
            grab.repeat_info(rate, delay);
        }
    }

    pub(crate) fn set_layout(&mut self, layout: u32) {
        let keyboard = &mut self.seat.keyboard;
        let count = keyboard.keymap.num_layouts().max(1);
        let modifiers = keyboard.modifiers.serialized;
        let changed = keyboard.set_mask(
            modifiers.depressed,
            modifiers.latched,
            modifiers.locked,
            layout % count,
        );
        self.tell_modifiers(changed);
    }

    pub(crate) fn cycle_layout(&mut self, backward: bool) {
        let keyboard = &self.seat.keyboard;
        let count = keyboard.keymap.num_layouts().max(1);
        let active = keyboard.active_layout();
        let next = if backward {
            (active + count - 1) % count
        } else {
            (active + 1) % count
        };
        self.set_layout(next);
    }

    pub(crate) fn set_lock_modifiers(&mut self, num_lock: bool, caps_lock: bool) {
        let keyboard = &mut self.seat.keyboard;
        let index = |name| keyboard.keymap.mod_get_index(name);
        let mut locked = keyboard.modifiers.serialized.locked;
        for (name, on) in [
            (xkb::MOD_NAME_NUM, num_lock),
            (xkb::MOD_NAME_CAPS, caps_lock),
        ] {
            let bit = index(name);
            if bit == xkb::MOD_INVALID {
                continue;
            }
            if on {
                locked |= 1 << bit;
            } else {
                locked &= !(1 << bit);
            }
        }
        let modifiers = keyboard.modifiers.serialized;
        let changed = keyboard.set_mask(
            modifiers.depressed,
            modifiers.latched,
            locked,
            modifiers.layout,
        );
        if changed.leds {
            self.backend.update_leds(self.seat.keyboard.leds);
        }
        self.tell_modifiers(changed);
    }

    pub(super) fn virtual_keyboard_added(&mut self, object: ZwpVirtualKeyboardV1) {
        self.seat.keyboard.virtuals.push(Virtual {
            object,
            typed: None,
        });
    }

    pub(super) fn virtual_keymap(
        &mut self,
        object: &ZwpVirtualKeyboardV1,
        keymap: &xkb::Keymap,
    ) -> io::Result<()> {
        let locked = self.locked();
        let file = KeymapFile::new(keymap)?;
        let keyboard = &mut self.seat.keyboard;
        let Some(entry) = keyboard
            .virtuals
            .iter_mut()
            .find(|keyboard| keyboard.object == *object)
        else {
            return Ok(());
        };
        let state = xkb::State::new(keymap);
        let held = entry
            .typed
            .take()
            .map(|typed| typed.held)
            .unwrap_or_default();
        entry.typed = Some(Typed {
            file,
            modifiers: SerializedModifiers::of(&state),
            state,
            held,
        });
        if keyboard.typed_by.as_ref() == Some(object) && (locked || keyboard.grab.is_none()) {
            keyboard.send_focus_modifiers(Serial::next());
        }
        Ok(())
    }

    pub(super) fn virtual_keyboard_ready(&self, object: &ZwpVirtualKeyboardV1) -> bool {
        self.seat.keyboard.typed(object).is_some()
    }

    pub(super) fn virtual_key(
        &mut self,
        object: &ZwpVirtualKeyboardV1,
        time: u32,
        code: u32,
        pressed: bool,
    ) {
        self.seat_used();
        self.backend.log_event(
            "input",
            format_args!("virtual key={code} pressed={pressed}"),
        );
        let serial = Serial::next();
        let keyboard = &mut self.seat.keyboard;
        let Some(typed) = keyboard.typed_mut(object) else {
            return;
        };
        match (pressed, typed.held.iter().position(|&held| held == code)) {
            (true, None) => typed.held.push(code),
            (false, Some(at)) => {
                typed.held.swap_remove(at);
            }
            _ => return,
        }
        let direction = if pressed {
            xkb::KeyDirection::Down
        } else {
            xkb::KeyDirection::Up
        };
        typed.state.update_key(Keycode::new(code + 8), direction);
        let modifiers = SerializedModifiers::of(&typed.state);
        let modifiers_changed = std::mem::replace(&mut typed.modifiers, modifiers) != modifiers;
        let text_typed = std::mem::take(&mut keyboard.text_typed);
        if keyboard.typed_by.as_ref() != Some(object) || text_typed {
            keyboard.typed_by = Some(object.clone());
            keyboard.send_focus_modifiers(serial);
        }
        let Some(focus) = &keyboard.focus else {
            return;
        };
        let state = if pressed {
            wl_keyboard::KeyState::Pressed
        } else {
            wl_keyboard::KeyState::Released
        };
        for wl_keyboard in keyboard.ready_keyboards_of(focus) {
            stamp(wl_keyboard, InputTime::from_millis(time));
            wl_keyboard.key(serial.into(), time, code, state);
        }
        serials::note(focus, serial);
        if pressed {
            keyboard.last_press = Some((serial, focus.clone()));
        }
        if modifiers_changed {
            keyboard.send_focus_modifiers(serial);
        }
    }

    pub(super) fn virtual_modifiers(
        &mut self,
        object: &ZwpVirtualKeyboardV1,
        modifiers: SerializedModifiers,
    ) {
        let keyboard = &mut self.seat.keyboard;
        let Some(typed) = keyboard.typed_mut(object) else {
            return;
        };
        typed.state.update_mask(
            modifiers.depressed,
            modifiers.latched,
            modifiers.locked,
            0,
            0,
            modifiers.layout,
        );
        typed.modifiers = SerializedModifiers::of(&typed.state);
        keyboard.typed_by = Some(object.clone());
        keyboard.send_focus_modifiers(Serial::next());
    }

    pub(super) fn virtual_keyboard_gone(&mut self, object: &ZwpVirtualKeyboardV1) {
        let keyboard = &mut self.seat.keyboard;
        let Some(at) = keyboard
            .virtuals
            .iter()
            .position(|keyboard| keyboard.object == *object)
        else {
            return;
        };
        let typing = keyboard.typed_by.as_ref() == Some(object);
        let held = keyboard.virtuals[at]
            .typed
            .as_ref()
            .map(|typed| typed.held.clone())
            .unwrap_or_default();
        if typing && let Some(focus) = &keyboard.focus {
            let time = InputTime::now();
            for code in held {
                let serial = Serial::next();
                for wl_keyboard in keyboard.ready_keyboards_of(focus) {
                    stamp(wl_keyboard, time);
                    wl_keyboard.key(
                        serial.into(),
                        time.millis(),
                        code,
                        wl_keyboard::KeyState::Released,
                    );
                }
                serials::note(focus, serial);
            }
        }
        keyboard.virtuals.swap_remove(at);
        if typing {
            keyboard.typed_by = None;
            keyboard.send_focus_modifiers(Serial::next());
        }
    }

    pub(crate) fn type_in_own_keymaps(&mut self, text: &str) -> io::Result<()> {
        self.seat_used();
        let time = InputTime::now();
        let keyboard = &mut self.seat.keyboard;
        let Some(focus) = keyboard.focus.clone().filter(WlSurface::is_alive) else {
            return Err(io::Error::other("nothing has the keyboard"));
        };
        for stretch in keyboard.text_keys.stretches(text) {
            if let Some(keymap) = stretch.keymap {
                let keymap = xkb::Keymap::new_from_string(
                    &keyboard.context,
                    keymap,
                    xkb::KEYMAP_FORMAT_TEXT_V1,
                    xkb::KEYMAP_COMPILE_NO_FLAGS,
                )
                .ok_or_else(|| io::Error::other("xkbcommon compiled no keymap"))?;
                keyboard.text_keymap = Some(KeymapFile::new(&keymap)?);
            }
            let Some(file) = &keyboard.text_keymap else {
                continue;
            };
            let client_keyboards = keyboard
                .resources
                .iter()
                .filter(|wl_keyboard| wl_keyboard.id().same_client_as(&focus.id()))
                .collect::<Vec<_>>();
            let serial = Serial::next();
            for wl_keyboard in &client_keyboards {
                file.ready(wl_keyboard);
                SerializedModifiers::default().send(wl_keyboard, serial);
            }
            serials::note(&focus, serial);
            for code in stretch.codes {
                for key_state in [
                    wl_keyboard::KeyState::Pressed,
                    wl_keyboard::KeyState::Released,
                ] {
                    let serial = Serial::next();
                    for wl_keyboard in &client_keyboards {
                        stamp(wl_keyboard, time);
                        wl_keyboard.key(serial.into(), time.millis(), code, key_state);
                    }
                    serials::note(&focus, serial);
                    if key_state == wl_keyboard::KeyState::Pressed {
                        keyboard.last_press = Some((serial, focus.clone()));
                    }
                }
            }
        }
        keyboard.text_typed = true;
        Ok(())
    }

    pub(super) fn keyboard_bound(&mut self, wl_keyboard: WlKeyboard) {
        let keyboard = &mut self.seat.keyboard;
        keyboard.source_file().send(&wl_keyboard);
        if wl_keyboard.version() >= 4 {
            let (rate, delay) = keyboard.repeat;
            wl_keyboard.repeat_info(rate, delay);
        }
        if let Some(focus) = keyboard.focus.clone()
            && wl_keyboard.id().same_client_as(&focus.id())
        {
            let serial = keyboard.last_enter.unwrap_or_else(Serial::next);
            wl_keyboard.enter(serial.into(), &focus, keyboard.entered_keys());
            keyboard.source_modifiers().send(&wl_keyboard, serial);
        }
        keyboard.resources.push(wl_keyboard);
    }
}

#[derive(Debug, Default)]
pub(super) struct KeyboardData {
    keymap: AtomicU64,
    pub(super) stamps: Stamps,
}

fn stamp(wl_keyboard: &WlKeyboard, time: InputTime) {
    if let Some(data) = wl_keyboard.data::<KeyboardData>() {
        data.stamps.stamp(time);
    }
}

impl Requests<WlKeyboard> for KeyboardData {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &WlKeyboard,
        _request: wl_keyboard::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &WlKeyboard) {
        state
            .seat
            .keyboard
            .resources
            .retain(|keyboard| keyboard != resource);
    }
}
