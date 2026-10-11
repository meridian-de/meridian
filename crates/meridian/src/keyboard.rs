//! Keys: the shortcuts Meridian keeps, and the rest to the focused window.

use std::time::Duration;

use smithay::{
    backend::input::{InputTime, KeyState},
    input::keyboard::{FilterResult, Keycode, Keysym, KeysymHandle, ModifiersState, xkb},
    output::Output,
    reexports::calloop::timer::{TimeoutAction, Timer},
    utils::SERIAL_COUNTER,
    wayland::keyboard_shortcuts_inhibit::KeyboardShortcutsInhibitorSeat,
};
use tracing::warn;

use crate::{
    control::KeyAction,
    protocols::shortcuts::meridian_shortcut_v1::MeridianShortcutV1,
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
    /// Meridian's own for a gesture, as Escape for going back, which leaves
    /// the on-screen keyboard up.
    Gesture,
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
        self.seat_used();
        if let Some(repeat) = self.shell_actions.repeat.take() {
            self.loop_handle.remove(repeat);
        }
        let keyboard = self.seat.get_keyboard().expect("the seat has a keyboard");
        let serial = SERIAL_COUNTER.next_serial();
        let pressed = state == KeyState::Pressed;
        if pressed && origin == KeyOrigin::Local && typing_key(code) {
            self.hardware_key_pressed();
        }
        let keyless_menus = self
            .popup_grab
            .as_ref()
            .is_some_and(|grab| !grab.has_ended())
            && !keyboard.is_grabbed();
        let taken = keyboard.input(
            self,
            code,
            state,
            serial,
            time,
            |meridian, modifiers, keysym| {
                meridian.follow_super(pressed, &keysym);
                if pressed && keyless_menus && keysym.modified_syms().contains(&Keysym::Escape) {
                    meridian.taken_keys.insert(code);
                    return FilterResult::Intercept(Taken::CloseMenus);
                }
                match meridian.take_key(code, pressed, modifiers, &keysym, time, origin) {
                    Some(taken) => FilterResult::Intercept(taken),
                    None => FilterResult::Forward,
                }
            },
        );
        match taken {
            Some(Taken::Quit) => self.stop(),
            Some(Taken::SwitchVt(vt)) => self.backend.change_vt(vt),
            Some(Taken::Shortcut(action, held)) => {
                if let Action::Shell(action) = action
                    && action.repeats()
                {
                    self.repeat_shell_action(action);
                }
                self.run_action(action, held);
            }
            Some(Taken::Global(shortcut)) => {
                self.global_shortcuts.press(code, shortcut, time.millis());
            }
            Some(Taken::GiveUpPick) => self.give_up_pick(time),
            Some(Taken::CloseMenus) => self.release_menus(time),
            Some(Taken::Overview(keysym, typed)) => self.overview_key(keysym, typed),
            Some(Taken::Switcher(keysym)) => self.switcher_key(keysym),
            Some(Taken::Captured) => self.capture_key(code.raw() - 8, true, time),
            Some(Taken::GiveInputBack) => self.give_input_back(None),
            Some(Taken::Release) => self.capture_key(code.raw() - 8, false, time),
            None => {}
        }
        self.switcher_modifiers(&keyboard.modifier_state());
        // A key can switch layouts by the keymap's own options too.
        self.tell_keyboard_layout();
        if self.super_tap == SuperTap::Tapped {
            self.super_tap = SuperTap::Up;
            if !self.desktop_out_of_reach() {
                self.toggle_overview();
            }
        }
    }

    fn follow_super(&mut self, pressed: bool, keysym: &KeysymHandle<'_>) {
        let is_super = keysym
            .raw_syms()
            .iter()
            .any(|&sym| sym == Keysym::Super_L || sym == Keysym::Super_R);
        self.super_tap = match (pressed, is_super, self.super_tap) {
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
        keysym: &KeysymHandle<'_>,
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
        let modified = keysym.modified_syms();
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
            // Shift turns Tab into ISO_Left_Tab, so a shortcut naming Shift
            // and Tab is found on the unshifted level. Shortcuts name Latin
            // keys, looked for in the other layouts on a key that has none in
            // the active one.
            let candidates: Vec<Keysym> = modified
                .into_iter()
                .chain(keysym.raw_syms())
                .chain(keysym.raw_latin_sym_or_raw_current_sym())
                .chain((code.raw() == ABOVE_TAB).then_some(Keysym::grave))
                .map(lower)
                .collect();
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
                    let keysym = keysym.modified_sym();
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

    fn shortcuts_inhibited(&self) -> bool {
        self.seat
            .get_keyboard()
            .and_then(|keyboard| keyboard.current_focus())
            .and_then(|surface| self.seat.keyboard_shortcuts_inhibitor_for_surface(&surface))
            .is_some_and(|inhibitor| inhibitor.is_active())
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
                let keyboard = self.seat.get_keyboard().expect("the seat has a keyboard");
                keyboard.with_xkb_state(self, |mut context| {
                    if action == Action::SwitchLayout {
                        context.cycle_next_layout();
                    } else {
                        context.cycle_prev_layout();
                    }
                });
            }
            Action::Terminal => self.spawn_app(
                &format!("if [ -n \"$TERMINAL\" ]; then exec $TERMINAL; else {FIND_TERMINAL}; fi"),
                "terminal",
            ),
            Action::HomeFolder => self.spawn_app("gio open \"$HOME\"", "home-folder"),
            // A lock daemon already running takes the request over.
            Action::LockScreen => self.spawn("meridian-lock"),
            Action::RestoreShortcuts => self.restore_shortcuts(),
            Action::PerformanceOverlay => {
                self.shell.performance.shown = !self.shell.performance.shown;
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
            Action::Shell(action) => self.shell_actions.activate(action.name()),
        }
    }

    fn repeat_shell_action(&mut self, action: ShellAction) {
        self.repeat_action(action.name(), None);
    }

    pub(crate) fn repeat_action(&mut self, name: &'static str, parameter: Option<glib::Variant>) {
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

    fn restore_shortcuts(&self) {
        let focus = self
            .seat
            .get_keyboard()
            .and_then(|keyboard| keyboard.current_focus());
        if let Some(inhibitor) =
            focus.and_then(|surface| self.seat.keyboard_shortcuts_inhibitor_for_surface(&surface))
        {
            inhibitor.inactivate();
        }
    }

    pub(crate) fn inject_keysym(
        &mut self,
        keysym: Keysym,
        action: KeyAction,
        origin: KeyOrigin,
    ) -> bool {
        let keyboard = self.seat.get_keyboard().expect("the seat has a keyboard");
        let in_active = keyboard.keycode_for_keysym(keysym);
        let found = keyboard.with_xkb_state(self, |context| {
            let xkb = context.xkb().lock().expect("the keymap");
            let active = xkb.active_layout();
            let unshifted_in = |layout| {
                KEYCODES.map(Keycode::new).find(|&code| {
                    xkb.raw_syms_for_key_in_layout(code, layout)
                        .contains(&keysym)
                })
            };
            match in_active {
                Some(code)
                    if xkb
                        .raw_syms_for_key_in_layout(code, active)
                        .contains(&keysym) =>
                {
                    Some((code, true))
                }
                Some(code) => Some((code, false)),
                None => xkb
                    .layouts()
                    .filter(|&layout| layout != active)
                    .find_map(unshifted_in)
                    .map(|code| (code, true)),
            }
        });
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

    pub(crate) fn inject_text(&mut self, text: &str, origin: KeyOrigin) -> bool {
        text.chars().fold(true, |complete, character| {
            let keysym = xkb::utf32_to_keysym(u32::from(character));
            self.inject_keysym(keysym, KeyAction::Tap, origin) && complete
        })
    }

    pub(crate) fn configure_keyboard(&mut self, layout: &KeyboardLayout, rate: i32, delay: i32) {
        let keyboard = self.seat.get_keyboard().expect("the seat has a keyboard");
        keyboard.change_repeat_info(rate, delay);
        let config = xkb_config(layout);
        // A new keymap starts with nothing locked.
        let locks = keyboard.modifier_state();
        if let Err(error) = keyboard.set_xkb_config(self, config) {
            warn!(
                ?layout,
                "no keymap for the layouts set, keeping the one there is: {error}"
            );
        } else {
            self.set_locks(locks.num_lock, locks.caps_lock);
        }
    }

    pub(crate) fn set_locks(&mut self, num_lock: bool, caps_lock: bool) {
        let keyboard = self.seat.get_keyboard().expect("the seat has a keyboard");
        let mut state = keyboard.modifier_state();
        if (state.num_lock, state.caps_lock) == (num_lock, caps_lock) {
            return;
        }
        state.num_lock = num_lock;
        state.caps_lock = caps_lock;
        let layout = keyboard.with_xkb_state(self, |context| {
            context.xkb().lock().expect("the keymap").active_layout()
        });
        keyboard.set_modifier_state(state);
        // Setting the modifiers drops the layout in use back to the first.
        keyboard.with_xkb_state(self, |mut context| context.set_layout(layout));
        keyboard.advertise_modifier_state(self);
        self.backend.update_leds(keyboard.led_state());
    }
}

pub(crate) fn xkb_config(layout: &KeyboardLayout) -> smithay::input::keyboard::XkbConfig<'_> {
    smithay::input::keyboard::XkbConfig {
        layout: &layout.layouts,
        variant: &layout.variants,
        options: (!layout.options.is_empty()).then(|| layout.options.clone()),
        ..smithay::input::keyboard::XkbConfig::default()
    }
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

fn is_modifier(keysym: Keysym) -> bool {
    (Keysym::Shift_L.raw()..=Keysym::Hyper_R.raw()).contains(&keysym.raw())
        || [
            Keysym::ISO_Level3_Shift,
            Keysym::ISO_Level5_Shift,
            Keysym::Mode_switch,
        ]
        .contains(&keysym)
}
