//! Keys: the shortcuts Meridian keeps, and the rest to the focused window.

use std::{io, time::Duration};

use calloop::timer::{TimeoutAction, Timer};
use tracing::warn;

use crate::{
    control::{KeyAction, StyleAsk, Switch},
    outputs::Output,
    protocols::shortcuts::meridian_shortcut_v1::MeridianShortcutV1,
    seat::{
        events::{InputTime, KeyState},
        keyboard::{KeySyms, Keycode, Keysym, ModifiersState, XkbConfig, xkb},
    },
    serial::Serial,
    settings::{Action, KeyboardLayout, Modifiers, ShellAction, Side, lower},
    state::State,
    tiling::Tile,
    window::{Window, WindowId, center},
};

const FIND_TERMINAL: &str = "for terminal in xdg-terminal-exec ptyxis kgx foot alacritty kitty \
     konsole xterm; do command -v \"$terminal\" >/dev/null && exec \"$terminal\"; done";

fn program_name(command: &str) -> &str {
    command
        .split_whitespace()
        .next()
        .and_then(|program| program.rsplit('/').next())
        .unwrap_or("command")
}

const KEYCODES: std::ops::RangeInclusive<u32> = 8..=767;
const ABOVE_TAB: u32 = 49;
const MUTE: u32 = 121;
const POWER: u32 = 124;
const WAKE_UP: u32 = 151;
const COMPOSE: u32 = 135;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Taken {
    Quit,
    SwitchVt(i32),
    Shortcut(Action, Modifiers),
    Global(MeridianShortcutV1),
    Overview(Keysym, Option<char>),
    Switcher(Keysym),
    GiveUpPick,
    CloseMenus,
    Release,
    Captured,
    GiveInputBack,
}

/// Where a key comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyOrigin {
    /// A keyboard on the seat, the control socket or the host compositor.
    Local,
    /// Remote control over EIS. It never switches virtual terminals.
    Remote,
}

/// Super pressed and let go with nothing else in between opens and closes
/// the overview.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SuperTap {
    #[default]
    Up,
    /// Held, with nothing else pressed since.
    Alone,
    /// Let go alone.
    Tapped,
}

impl State {
    pub(crate) fn key(
        &mut self,
        code: Keycode,
        state: KeyState,
        time: InputTime,
        origin: KeyOrigin,
    ) {
        if code.raw() < 8 {
            return;
        }
        if self.stream_session.is_some() {
            if origin == KeyOrigin::Local {
                if self.key_at_pc(code, state, time) {
                    return;
                }
            } else {
                self.key_from_stream();
            }
        }
        let pressed = state == KeyState::Pressed;
        let dark = self.displays_dark();
        if pressed {
            self.idle.pressed_in_the_dark = dark;
        }
        // Only a press lights the displays: the power button is let go of
        // after the machine was told to sleep and turned them off. The
        // sound's keys set it in the dark, as while music plays on with the
        // screen off, without using the seat.
        if dark && sound_key(code) {
        } else if pressed {
            self.wake_to_key(code);
        } else {
            self.seat_stirred();
        }
        if let Some(repeat) = self.shell_actions.repeat.take() {
            self.loop_handle.remove(repeat);
        }
        let serial = Serial::next();
        if pressed && origin == KeyOrigin::Local && typing_key(code) {
            self.hardware_key_pressed();
        }
        let keyless_menus = self
            .open_menus()
            .is_some_and(|menus| !menus.takes_keyboard());
        let Some((changed, syms)) = self.update_key(code, state) else {
            return;
        };
        self.follow_super(pressed, &syms);
        let modifiers = self.seat.keyboard.modifier_state();
        let taken = if pressed && keyless_menus && syms.modified.contains(&Keysym::Escape) {
            self.taken_keys.insert(code);
            Some(Taken::CloseMenus)
        } else {
            self.take_key(code, pressed, &modifiers, &syms, time, origin)
        };
        if taken.is_some() {
            self.tell_modifiers(changed);
        } else {
            self.forward_key(code, state, serial, time, changed);
            if pressed
                && self.shell.desktop.behaviour.pointer_hides_while_typing
                && !syms.raw.iter().copied().all(is_modifier)
            {
                self.rest_pointer();
            }
        }
        if let Some(taken) = taken {
            self.apply_taken(taken, code, time);
        }
        let modifiers = self.seat.keyboard.modifier_state();
        self.switcher_modifiers(&modifiers);
        self.drag_modifiers(&modifiers);
        // A key can switch layouts by the keymap's own options too.
        self.tell_keyboard_layout();
        if self.super_tap == SuperTap::Tapped {
            self.super_tap = SuperTap::Up;
            if !self.desktop_out_of_reach() {
                self.toggle_overview();
            }
        }
    }

    fn apply_taken(&mut self, taken: Taken, code: Keycode, time: InputTime) {
        match taken {
            Taken::Quit => self.stop(),
            Taken::SwitchVt(vt) => self.backend.change_vt(vt),
            Taken::Shortcut(Action::Shell(ShellAction::PowerButton), _)
                if self.waking.woke_by(time) =>
            {
                tracing::debug!("the press that woke the machine is not taken");
            }
            Taken::Shortcut(Action::Shell(ShellAction::PowerButton), _) if self.power_waits() => {
                self.power_pressed(code);
            }
            Taken::Shortcut(action, held) => {
                if let Action::Shell(action) = action
                    && action.repeats()
                {
                    self.repeat_shell_action(action);
                }
                self.run_action(action, held);
            }
            Taken::Global(shortcut) => {
                self.global_shortcuts.press(code, shortcut, time.millis());
            }
            Taken::GiveUpPick => self.give_up_pick(time),
            Taken::CloseMenus => self.release_menus(time),
            Taken::Overview(keysym, typed) => self.overview_key(keysym, typed),
            Taken::Switcher(keysym) => self.switcher_key(keysym),
            Taken::Captured => self.capture_key(code.raw() - 8, true, time),
            Taken::GiveInputBack => self.give_input_back(None),
            Taken::Release => {
                self.power_released(code);
                self.capture_key(code.raw() - 8, false, time);
            }
        }
    }

    fn follow_super(&mut self, pressed: bool, syms: &KeySyms) {
        let is_super = syms
            .raw
            .iter()
            .any(|&sym| sym == Keysym::Super_L || sym == Keysym::Super_R);
        self.super_tap = match (pressed, is_super, self.super_tap) {
            // With the shortcuts given away, the tap is the window's as well.
            (true, true, _) if self.shortcuts_inhibited() => SuperTap::Up,
            (true, true, _) => SuperTap::Alone,
            (false, true, SuperTap::Alone) => SuperTap::Tapped,
            _ => SuperTap::Up,
        };
    }

    fn take_key(
        &mut self,
        code: Keycode,
        pressed: bool,
        modifiers: &ModifiersState,
        syms: &KeySyms,
        time: InputTime,
        origin: KeyOrigin,
    ) -> Option<Taken> {
        if !pressed {
            let taken = self.taken_keys.remove(&code);
            if taken {
                self.global_shortcuts.release(code, time.millis());
            }
            return taken.then_some(Taken::Release);
        }
        let held = Modifiers {
            shift: modifiers.shift,
            ctrl: modifiers.ctrl,
            alt: modifiers.alt,
            logo: modifiers.logo,
        };
        let modified = syms.modified.clone();
        let taken = if held
            == (Modifiers {
                ctrl: true,
                alt: true,
                ..Modifiers::default()
            })
            && modified.contains(&Keysym::BackSpace)
            && !self.locked()
        {
            Some(Taken::Quit)
        } else if let Some(taken) = taken_from_anyone(&modified, origin, held) {
            Some(taken)
        } else if self.input_capture.taken() {
            let restoring = self.shell.desktop.input.shortcuts.iter().any(|shortcut| {
                shortcut.action == Action::RestoreShortcuts
                    && shortcut.modifiers == held
                    && modified.iter().any(|&sym| lower(sym) == shortcut.keysym)
            });
            Some(if restoring {
                Taken::GiveInputBack
            } else {
                Taken::Captured
            })
        } else if self.picking() && modified.contains(&Keysym::Escape) {
            Some(Taken::GiveUpPick)
        } else {
            // Shift turns Tab into ISO_Left_Tab and top-row digits into symbols,
            // so shortcuts also match against the unshifted level and Latin fallback.
            let candidates = shortcut_candidates(code, syms);
            let inhibited = self.shortcuts_inhibited();
            let locked = self.locked();
            let holding = self.desktop_held();
            let scratchpad = self.shell.workspaces.scratchpad().is_some();
            let holder = self
                .holding_layer()
                .map(|layer| layer.namespace().to_owned());
            candidates
                .iter()
                .filter_map(|&sym| {
                    self.shell
                        .desktop
                        .input
                        .shortcuts
                        .iter()
                        .find(|shortcut| shortcut.modifiers == held && shortcut.keysym == sym)
                })
                .map(|shortcut| shortcut.action.clone())
                .find(|action| {
                    (!locked || matches!(action, Action::Shell(shell) if shell.works_locked()))
                        && (!inhibited || *action == Action::RestoreShortcuts)
                        && (!holding || action.works_held(holder.as_deref()))
                        && (!scratchpad || action.works_over_scratchpad())
                })
                .map(|action| Taken::Shortcut(action, held))
                .or_else(|| {
                    candidates
                        .iter()
                        .filter(|_| !locked && !inhibited && !holding)
                        .find_map(|&sym| self.global_shortcuts.bound_to(held, sym))
                        .cloned()
                        .map(Taken::Global)
                })
                .or_else(|| {
                    let keysym = syms.modified_sym();
                    if locked || holding || is_modifier(keysym) {
                        None
                    } else if self.switcher_open() {
                        Some(Taken::Switcher(keysym))
                    } else {
                        let typed = (!held.ctrl && !held.alt && !held.logo)
                            .then(|| keysym.key_char())
                            .flatten();
                        self.overview_active()
                            .then_some(Taken::Overview(keysym, typed))
                    }
                })
        };
        if taken.is_some() {
            self.taken_keys.insert(code);
        }
        taken
    }

    pub(crate) fn run_action(&mut self, action: Action, held: Modifiers) {
        let focused = self.focused();
        match action {
            Action::Close => {
                if let Some(id) = focused {
                    self.close(id);
                }
            }
            Action::SwitchWindows => self.switch_windows(false, false, held),
            Action::SwitchWindowsBackward => self.switch_windows(true, false, held),
            Action::SwitchGroup => self.switch_windows(false, true, held),
            Action::SwitchGroupBackward => self.switch_windows(true, true, held),
            Action::Scratchpad => self.toggle_scratchpad(),
            Action::MoveToScratchpad => self.move_to_scratchpad(),
            Action::Minimize => {
                if let Some(id) = focused {
                    self.set_minimized(id, true);
                }
            }
            Action::Unmaximize
                if focused.is_some_and(|id| {
                    self.shell
                        .window(id)
                        .is_some_and(|window| window.tile().is_some())
                }) =>
            {
                if let Some(id) = focused {
                    self.float(id);
                }
            }
            Action::Tile(side) => {
                if let Some(id) = focused {
                    self.tile_to(id, side);
                }
            }
            Action::Maximize | Action::Unmaximize => {
                let maximize = action == Action::Maximize;
                if let Some(id) = focused
                    && self
                        .shell
                        .window(id)
                        .is_some_and(|window| window.maximized() != maximize)
                {
                    self.set_maximized(id, maximize);
                }
            }
            Action::ToggleFullscreen => {
                if let Some(id) = focused {
                    let fullscreen = self.shell.window(id).is_some_and(Window::fullscreen);
                    self.set_fullscreen(id, !fullscreen);
                }
            }
            Action::ToggleMaximized => {
                if let Some(id) = focused {
                    let maximized = self.shell.window(id).is_some_and(Window::maximized);
                    self.set_maximized(id, !maximized);
                }
            }
            Action::SwitchLayout | Action::SwitchLayoutBackward => {
                self.cycle_layout(action == Action::SwitchLayoutBackward);
            }
            Action::Terminal => self.spawn_app(
                &format!("if [ -n \"$TERMINAL\" ]; then exec $TERMINAL; else {FIND_TERMINAL}; fi"),
                "terminal",
            ),
            Action::HomeFolder => self.spawn_app("gio open \"$HOME\"", "home-folder"),
            // A lock daemon already running takes the request over.
            Action::LockScreen => self.spawn("meridian-lock"),
            Action::RestoreShortcuts => self.leave_or_enter_stream(),
            Action::PerformanceOverlay => {
                self.shell.performance.shown = !self.shell.performance.shown;
            }
            Action::ToggleStyle => {
                if let Some(settings) = &self.settings {
                    settings.ask_style(StyleAsk::Go(Switch::Toggle), false);
                }
            }
            Action::Overview => self.toggle_overview(),
            Action::ShowDesktop => self.toggle_show_desktop(),
            Action::Home => self.go_home(),
            Action::SwitchWorkspace(target) => self.workspace_shortcut(target, false),
            Action::MoveToWorkspace(target) => self.workspace_shortcut(target, true),
            Action::Command(command) => self.spawn_app(&command, program_name(&command)),
            // Over the overview, Search is the overview's own, and the
            // pickers, which type into a window, wait for it to close.
            Action::Shell(ShellAction::Search) if self.overview_active() => {
                self.begin_overview_search();
            }
            Action::Shell(ShellAction::ClipboardHistory | ShellAction::EmojiPicker)
                if self.overview_active() => {}
            Action::Shell(ShellAction::PowerButton) => self.power_button(),
            Action::Shell(action) => self.shell_actions.activate(action.name()),
        }
    }

    fn repeat_shell_action(&mut self, action: ShellAction) {
        self.repeat_action(action.name(), None);
    }

    pub(crate) fn repeat_action(
        &mut self,
        name: &'static str,
        parameter: Option<zbus::zvariant::OwnedValue>,
    ) {
        let repeat = self.shell.desktop.input.repeat;
        if repeat.rate <= 0 {
            return;
        }
        let delay = Duration::from_millis(repeat.delay_ms.max(1).unsigned_abs().into());
        let interval = Duration::from_secs(1) / repeat.rate.unsigned_abs();
        let token = self.loop_handle.insert_source(
            Timer::from_duration(delay),
            move |_, (), state: &mut State| {
                state.shell_actions.activate_with(name, parameter.clone());
                TimeoutAction::ToDuration(interval)
            },
        );
        match token {
            Ok(token) => self.shell_actions.repeat = Some(token),
            Err(error) => warn!("cannot repeat {name}: {error}"),
        }
    }

    fn tile_to(&mut self, id: WindowId, side: Side) {
        let (tile, other) = match side {
            Side::Left => (Tile::LEFT, Side::Right),
            Side::Right => (Tile::RIGHT, Side::Left),
        };
        if self
            .shell
            .window(id)
            .and_then(Window::tile)
            .is_some_and(|tile| tile.against(other))
        {
            self.float(id);
        } else if let Some(output) = self.focused_output(id) {
            let tile = self.tile_beside(id, &output, tile);
            self.tile(id, &output, tile);
        }
    }

    fn focused_output(&self, id: WindowId) -> Option<Output> {
        self.shell
            .window(id)
            .and_then(|window| self.output_at(center(window.frame())))
    }

    pub(crate) fn inject_keysym(
        &mut self,
        keysym: Keysym,
        action: KeyAction,
        origin: KeyOrigin,
    ) -> bool {
        let keyboard = &self.seat.keyboard;
        let in_active = keyboard.keycode_for_keysym(keysym);
        let active = keyboard.active_layout();
        let unshifted_in = |layout| {
            KEYCODES
                .map(Keycode::new)
                .find(|&code| keyboard.raw_syms_in_layout(code, layout).contains(&keysym))
        };
        let found = match in_active {
            Some(code) if keyboard.raw_syms_in_layout(code, active).contains(&keysym) => {
                Some((code, true))
            }
            Some(code) => Some((code, false)),
            None => keyboard
                .layouts()
                .filter(|&layout| layout != active)
                .find_map(unshifted_in)
                .map(|code| (code, true)),
        };
        let Some((code, unshifted)) = found else {
            return false;
        };
        let shift = if unshifted {
            None
        } else {
            match keyboard.keycode_for_keysym(Keysym::Shift_L) {
                Some(shift) => Some(shift),
                None => return false,
            }
        };
        let time = InputTime::now();
        if action != KeyAction::Release {
            if let Some(shift) = shift {
                self.key(shift, KeyState::Pressed, time, origin);
            }
            self.key(code, KeyState::Pressed, time, origin);
        }
        if action != KeyAction::Press {
            self.key(code, KeyState::Released, time, origin);
            if let Some(shift) = shift {
                self.key(shift, KeyState::Released, time, origin);
            }
        }
        true
    }

    /// Types `text`, by the keys of the layout in effect when they make all
    /// of it, and otherwise in keymaps of its own the seat knows nothing of.
    ///
    /// # Errors
    /// When nothing has the keyboard to take those keymaps.
    pub(crate) fn inject_text(&mut self, text: &str, origin: KeyOrigin) -> io::Result<()> {
        let keyboard = &self.seat.keyboard;
        let shift = keyboard.keycode_for_keysym(Keysym::Shift_L);
        let keys: Option<Vec<(Keycode, Option<Keycode>)>> = text
            .chars()
            .map(
                |character| match keyboard.key_typing(typed_keysym(character))? {
                    (code, false) => Some((code, None)),
                    (code, true) => Some((code, Some(shift?))),
                },
            )
            .collect();
        let Some(keys) = keys.filter(|_| !keyboard.modifier_state().caps_lock) else {
            return self.inject_text_no_key_gives(text);
        };
        for (code, shift) in keys {
            let time = InputTime::now();
            if let Some(shift) = shift {
                self.key(shift, KeyState::Pressed, time, origin);
            }
            self.key(code, KeyState::Pressed, time, origin);
            self.key(code, KeyState::Released, time, origin);
            if let Some(shift) = shift {
                self.key(shift, KeyState::Released, time, origin);
            }
        }
        Ok(())
    }

    /// Hands text the keymap cannot type to what would hear its keys, and
    /// refuses it where those keys mean something other than text.
    fn inject_text_no_key_gives(&mut self, text: &str) -> io::Result<()> {
        if self.input_capture.taken() {
            return Err(io::Error::other("an app has captured the input"));
        }
        if self.locked() || self.desktop_held() {
            return self.type_in_own_keymaps(text);
        }
        if self.switcher_open() {
            return Err(io::Error::other("the window switcher has the keyboard"));
        }
        if self.overview_active() {
            for character in text.chars() {
                self.overview_key(typed_keysym(character), Some(character));
            }
            return Ok(());
        }
        self.type_in_own_keymaps(text)
    }

    pub(crate) fn configure_keyboard(&mut self, layout: &KeyboardLayout, rate: i32, delay: i32) {
        self.set_repeat(rate, delay);
        if let Err(error) = self.set_xkb_config(xkb_config(layout)) {
            warn!(
                ?layout,
                "no keymap for the layouts set, keeping the one there is: {error}"
            );
        }
    }

    pub(crate) fn set_locks(&mut self, num_lock: bool, caps_lock: bool) {
        let state = self.seat.keyboard.modifier_state();
        if (state.num_lock, state.caps_lock) != (num_lock, caps_lock) {
            self.set_lock_modifiers(num_lock, caps_lock);
        }
    }
}

pub(crate) fn xkb_config(layout: &KeyboardLayout) -> XkbConfig<'_> {
    XkbConfig {
        layout: &layout.layouts,
        variant: &layout.variants,
        options: (!layout.options.is_empty()).then_some(layout.options.as_str()),
    }
}

fn typed_keysym(character: char) -> Keysym {
    match character {
        '\n' | '\r' => Keysym::Return,
        _ => xkb::utf32_to_keysym(u32::from(character)),
    }
}

impl State {
    fn wake_to_key(&mut self, code: Keycode) {
        let behaviour = &self.shell.desktop.behaviour;
        if code.raw() != WAKE_UP || !behaviour.handheld {
            self.seat_used();
        } else if behaviour.double_tap_to_wake {
            self.wake_unless_near();
        }
    }
}

fn sound_key(code: Keycode) -> bool {
    (MUTE..POWER).contains(&code.raw())
}

fn typing_key(code: Keycode) -> bool {
    let code = code.raw();
    code < MUTE || (POWER + 1..=COMPOSE).contains(&code)
}

fn taken_from_anyone(keysyms: &[Keysym], origin: KeyOrigin, held: Modifiers) -> Option<Taken> {
    if let Some(vt) = virtual_terminal(keysyms, origin) {
        Some(Taken::SwitchVt(vt))
    } else if origin == KeyOrigin::Local && keysyms.contains(&Keysym::XF86_PowerOff) {
        Some(Taken::Shortcut(
            Action::Shell(ShellAction::PowerButton),
            held,
        ))
    } else {
        None
    }
}

fn virtual_terminal(keysyms: &[Keysym], origin: KeyOrigin) -> Option<i32> {
    if origin != KeyOrigin::Local {
        return None;
    }
    let first = Keysym::XF86_Switch_VT_1.raw();
    let last = Keysym::XF86_Switch_VT_12.raw();
    keysyms.iter().find_map(|keysym| {
        (first..=last)
            .contains(&keysym.raw())
            .then(|| (keysym.raw() - first + 1).cast_signed())
    })
}

fn shortcut_candidates(code: Keycode, syms: &KeySyms) -> Vec<Keysym> {
    syms.modified
        .iter()
        .copied()
        .chain(syms.raw.iter().copied())
        .chain(syms.latin)
        .chain(syms.shifted_digit)
        .chain((code.raw() == ABOVE_TAB).then_some(Keysym::grave))
        .map(lower)
        .collect()
}

fn is_modifier(keysym: Keysym) -> bool {
    (Keysym::Shift_L.raw()..=Keysym::Hyper_R.raw()).contains(&keysym.raw())
        || [
            Keysym::ISO_Level3_Shift,
            Keysym::ISO_Level5_Shift,
            Keysym::Mode_switch,
        ]
        .contains(&keysym)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        seat::keyboard::Keyboard,
        settings::{Shortcut, WorkspaceTarget, default_shortcuts},
    };

    const TOP_ROW_DIGITS: [(u32, usize); 10] = [
        (10, 1),
        (11, 2),
        (12, 3),
        (13, 4),
        (14, 5),
        (15, 6),
        (16, 7),
        (17, 8),
        (18, 9),
        (19, 10),
    ];

    fn match_chord(
        keyboard: &mut Keyboard,
        shortcuts: &[Shortcut],
        shift: bool,
        digit_code: u32,
    ) -> Option<Action> {
        let super_code = keyboard
            .keycode_for_keysym(Keysym::Super_L)
            .expect("Super_L keycode");
        let shift_code = keyboard
            .keycode_for_keysym(Keysym::Shift_L)
            .expect("Shift_L keycode");
        keyboard.update_key_for_test(super_code, KeyState::Pressed);
        if shift {
            keyboard.update_key_for_test(shift_code, KeyState::Pressed);
        }
        let code = Keycode::new(digit_code);
        keyboard.update_key_for_test(code, KeyState::Pressed);
        let syms = keyboard.key_syms(code);
        let mods = keyboard.modifier_state();
        let held = Modifiers {
            shift: mods.shift,
            ctrl: mods.ctrl,
            alt: mods.alt,
            logo: mods.logo,
        };
        let action = shortcut_candidates(code, &syms)
            .into_iter()
            .find_map(|sym| {
                shortcuts
                    .iter()
                    .find(|shortcut| shortcut.modifiers == held && shortcut.keysym == sym)
                    .map(|shortcut| shortcut.action.clone())
            });
        keyboard.update_key_for_test(code, KeyState::Released);
        if shift {
            keyboard.update_key_for_test(shift_code, KeyState::Released);
        }
        keyboard.update_key_for_test(super_code, KeyState::Released);
        action
    }

    #[test]
    fn super_and_shift_super_digits_match_workspaces_across_layouts() {
        let shortcuts = default_shortcuts();
        for (layouts, active) in [("us", 0), ("us,ru", 1), ("us,ua", 1), ("fr", 0)] {
            let mut keyboard = Keyboard::new(
                XkbConfig {
                    layout: layouts,
                    variant: "",
                    options: None,
                },
                25,
                600,
            )
            .expect("keymap");
            keyboard.select_layout_for_test(active);
            for (code, workspace) in TOP_ROW_DIGITS {
                assert_eq!(
                    match_chord(&mut keyboard, &shortcuts, false, code),
                    Some(Action::SwitchWorkspace(WorkspaceTarget::Number(workspace))),
                    "Super+digit failed for workspace {workspace} on layout {layouts}[{active}]"
                );
                assert_eq!(
                    match_chord(&mut keyboard, &shortcuts, true, code),
                    Some(Action::MoveToWorkspace(WorkspaceTarget::Number(workspace))),
                    "Shift+Super+digit failed for workspace {workspace} on layout {layouts}[{active}]"
                );
            }
        }
    }
}
