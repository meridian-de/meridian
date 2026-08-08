//! Keyboard shortcuts: what they do, and the accelerators the session names
//! them by, `<Shift><Super>Tab` and the like.

use smithay::input::keyboard::{
    Keysym,
    xkb::{self, KEYSYM_CASE_INSENSITIVE},
};

/// The modifiers a shortcut is held with, all of them and no others.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Modifiers {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub logo: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Close,
    /// To the window used longest ago, which brings a minimized one back.
    SwitchWindows,
    /// Undoes a switch forwards.
    SwitchWindowsBackward,
    Minimize,
    Maximize,
    Unmaximize,
    ToggleMaximized,
    SwitchLayout,
    SwitchLayoutBackward,
    Terminal,
    HomeFolder,
    /// Takes the shortcuts back from a window that has every key to itself.
    RestoreShortcuts,
    /// Runs a command through the shell.
    Command(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shortcut {
    pub modifiers: Modifiers,
    /// Lower case.
    pub keysym: Keysym,
    pub action: Action,
}

/// Reads an accelerator such as `<Shift><Super>Tab`. `disabled`, an empty
/// one and one that names no key are none.
pub fn parse_accelerator(text: &str) -> Option<(Modifiers, Keysym)> {
    let mut modifiers = Modifiers::default();
    let mut rest = text.trim();
    while let Some(tail) = rest.strip_prefix('<') {
        let (name, after) = tail.split_once('>')?;
        match name.to_ascii_lowercase().as_str() {
            "shift" => modifiers.shift = true,
            "control" | "ctrl" | "primary" => modifiers.ctrl = true,
            "alt" | "mod1" => modifiers.alt = true,
            "super" | "mod4" => modifiers.logo = true,
            _ => return None,
        }
        rest = after;
    }
    if rest.is_empty() {
        return None;
    }
    let keysym = xkb::keysym_from_name(rest, KEYSYM_CASE_INSENSITIVE);
    (keysym != Keysym::NoSymbol).then(|| (modifiers, lower(keysym)))
}

/// The lower case keysym of a letter, and any other as it is.
pub fn lower(keysym: Keysym) -> Keysym {
    match keysym.key_char() {
        Some(character) if character.is_uppercase() => character
            .to_lowercase()
            .next()
            .map_or(keysym, |lower| xkb::utf32_to_keysym(u32::from(lower))),
        _ => keysym,
    }
}

/// A setting naming the accelerators for an action, and those it has by
/// default.
pub struct Binding {
    pub key: &'static str,
    pub action: Action,
    pub defaults: &'static [&'static str],
}

/// The window manager's shortcuts, as `org.gnome.desktop.wm.keybindings`
/// names them. Windows are not grouped by application, so switching
/// applications switches windows.
pub fn window_bindings() -> Vec<Binding> {
    vec![
        binding("close", Action::Close, &["<Alt>F4"]),
        binding(
            "switch-applications",
            Action::SwitchWindows,
            &["<Super>Tab", "<Alt>Tab"],
        ),
        binding(
            "switch-applications-backward",
            Action::SwitchWindowsBackward,
            &["<Shift><Super>Tab", "<Shift><Alt>Tab"],
        ),
        binding("switch-windows", Action::SwitchWindows, &[]),
        binding(
            "switch-windows-backward",
            Action::SwitchWindowsBackward,
            &[],
        ),
        binding("minimize", Action::Minimize, &["<Super>h"]),
        binding("maximize", Action::Maximize, &["<Super>Up"]),
        binding(
            "unmaximize",
            Action::Unmaximize,
            &["<Super>Down", "<Alt>F5"],
        ),
        binding("toggle-maximized", Action::ToggleMaximized, &["<Alt>F10"]),
        binding(
            "switch-input-source",
            Action::SwitchLayout,
            &["<Super>space", "XF86Keyboard"],
        ),
        binding(
            "switch-input-source-backward",
            Action::SwitchLayoutBackward,
            &["<Shift><Super>space", "<Shift>XF86Keyboard"],
        ),
    ]
}

/// Meridian's own, as `org.meridian.keybindings` names them.
pub fn meridian_bindings() -> Vec<Binding> {
    vec![
        binding("terminal", Action::Terminal, &["<Super>Return"]),
        binding("home-folder", Action::HomeFolder, &["<Super>e"]),
        binding(
            "restore-shortcuts",
            Action::RestoreShortcuts,
            &["<Super>Escape"],
        ),
    ]
}

fn binding(key: &'static str, action: Action, defaults: &'static [&'static str]) -> Binding {
    Binding {
        key,
        action,
        defaults,
    }
}

/// The shortcuts of each binding's accelerators.
pub fn shortcuts_of(bindings: impl IntoIterator<Item = (Binding, Vec<String>)>) -> Vec<Shortcut> {
    bindings
        .into_iter()
        .flat_map(|(binding, accelerators)| {
            accelerators
                .iter()
                .filter_map(|accelerator| parse_accelerator(accelerator))
                .map(|(modifiers, keysym)| Shortcut {
                    modifiers,
                    keysym,
                    action: binding.action.clone(),
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Shortcuts that run a command, from `(command, accelerator)`; one
/// without a command or an accelerator is off.
pub fn command_shortcuts(entries: impl IntoIterator<Item = (String, String)>) -> Vec<Shortcut> {
    entries
        .into_iter()
        .filter(|(command, _)| !command.is_empty())
        .filter_map(|(command, accelerator)| {
            parse_accelerator(&accelerator).map(|(modifiers, keysym)| Shortcut {
                modifiers,
                keysym,
                action: Action::Command(command),
            })
        })
        .collect()
}

/// The shortcuts every binding has by default.
pub fn default_shortcuts() -> Vec<Shortcut> {
    shortcuts_of(
        window_bindings()
            .into_iter()
            .chain(meridian_bindings())
            .map(|binding| {
                let defaults = binding
                    .defaults
                    .iter()
                    .map(|&text| text.to_owned())
                    .collect();
                (binding, defaults)
            }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modifiers_and_the_key_are_read() {
        let (modifiers, keysym) = parse_accelerator("<Shift><Super>Tab").unwrap();
        assert_eq!(
            modifiers,
            Modifiers {
                shift: true,
                logo: true,
                ..Modifiers::default()
            }
        );
        assert_eq!(keysym, Keysym::Tab);
    }

    #[test]
    fn letters_are_kept_lower_case() {
        assert_eq!(parse_accelerator("<Super>Q").unwrap().1, Keysym::q);
        assert!(parse_accelerator("<Primary>h").unwrap().0.ctrl);
    }

    #[test]
    fn nothing_is_read_from_what_names_no_key() {
        assert_eq!(parse_accelerator("disabled"), None);
        assert_eq!(parse_accelerator(""), None);
        assert_eq!(parse_accelerator("<Super>"), None);
        assert_eq!(parse_accelerator("<Hyper>a"), None);
    }

    #[test]
    fn a_command_needs_both_its_command_and_its_shortcut() {
        let shortcuts = command_shortcuts([
            ("true".to_owned(), "<Super>b".to_owned()),
            (String::new(), "<Super>c".to_owned()),
            ("false".to_owned(), String::new()),
        ]);
        assert_eq!(shortcuts.len(), 1);
        assert_eq!(shortcuts[0].action, Action::Command("true".to_owned()));
    }

    #[test]
    fn alt_f4_closes_by_default() {
        let close = default_shortcuts()
            .into_iter()
            .find(|shortcut| shortcut.action == Action::Close)
            .unwrap();
        assert!(close.modifiers.alt);
        assert_eq!(close.keysym, Keysym::F4);
    }
}
