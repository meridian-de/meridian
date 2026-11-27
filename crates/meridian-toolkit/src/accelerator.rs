//! Accelerators as Meridian keeps them, such as `<Control><Alt>m`: read,
//! written back the one way they are kept, and shown to a person.

use xkbcommon::xkb::{self, Keysym};

use crate::view::{Keystroke, Modifiers};

const ABOVE_TAB: &str = "Above_Tab";

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Held {
    shift: bool,
    control: bool,
    alt: bool,
    super_key: bool,
}

fn parse(text: &str) -> Option<(Held, Keysym)> {
    let mut held = Held::default();
    let mut rest = text.trim();
    while let Some(tail) = rest.strip_prefix('<') {
        let (name, after) = tail.split_once('>')?;
        match name.to_ascii_lowercase().as_str() {
            "shift" => held.shift = true,
            "control" | "ctrl" | "primary" => held.control = true,
            "alt" | "mod1" => held.alt = true,
            "super" | "mod4" => held.super_key = true,
            _ => return None,
        }
        rest = after;
    }
    if rest.is_empty() {
        return None;
    }
    let rest = if rest == ABOVE_TAB { "grave" } else { rest };
    let keysym = xkb::keysym_from_name(rest, xkb::KEYSYM_CASE_INSENSITIVE);
    (keysym != Keysym::NoSymbol).then(|| (held, lower(keysym)))
}

fn lower(keysym: Keysym) -> Keysym {
    match keysym.key_char() {
        Some(character) if character.is_uppercase() => character
            .to_lowercase()
            .next()
            .map_or(keysym, |lower| xkb::utf32_to_keysym(u32::from(lower))),
        _ => keysym,
    }
}

/// `text` written the one way accelerators are kept.
pub fn canonical(text: &str) -> Option<String> {
    let (held, keysym) = parse(text)?;
    let mut written = String::new();
    for (on, name) in [
        (held.shift, "<Shift>"),
        (held.control, "<Control>"),
        (held.alt, "<Alt>"),
        (held.super_key, "<Super>"),
    ] {
        if on {
            written.push_str(name);
        }
    }
    written.push_str(&xkb::keysym_get_name(keysym));
    Some(written)
}

/// How `text` is shown to a person, such as Ctrl+Alt+M; empty for one
/// that cannot be read.
pub fn label(text: &str) -> String {
    parts(text).join("+")
}

/// The keys of `text` as they are shown, modifiers first: Ctrl, Alt, M;
/// none for one that cannot be read.
pub fn parts(text: &str) -> Vec<String> {
    let Some((held, keysym)) = parse(text) else {
        return Vec::new();
    };
    let mut parts: Vec<String> = [
        (held.shift, "Shift"),
        (held.control, "Ctrl"),
        (held.alt, "Alt"),
        (held.super_key, "Super"),
    ]
    .into_iter()
    .filter(|(on, _)| *on)
    .map(|(_, name)| name.to_owned())
    .collect();
    let key = match keysym.key_char() {
        // libxkbcommon names these by their older names, Prior and Next.
        _ if keysym == Keysym::Page_Up => "Page Up".to_owned(),
        _ if keysym == Keysym::Page_Down => "Page Down".to_owned(),
        _ if keysym == Keysym::Left => "←".to_owned(),
        _ if keysym == Keysym::Up => "↑".to_owned(),
        _ if keysym == Keysym::Right => "→".to_owned(),
        _ if keysym == Keysym::Down => "↓".to_owned(),
        Some(' ') => "Space".to_owned(),
        Some(character) if keysym.is_keypad_key() && !character.is_control() => {
            format!("KP {character}")
        }
        Some(character) if !character.is_control() => character.to_uppercase().collect(),
        _ => spoken_name(&xkb::keysym_get_name(keysym)),
    };
    parts.push(key);
    parts
}

fn spoken_name(name: &str) -> String {
    let Some(function_key) = name.strip_prefix("XF86") else {
        return name.replace('_', " ");
    };
    let named = match function_key {
        "AudioRaiseVolume" => "Volume Up",
        "AudioLowerVolume" => "Volume Down",
        "AudioMute" => "Mute",
        "AudioMicMute" => "Mic Mute",
        "AudioPlay" => "Play",
        "AudioPause" => "Pause",
        "AudioNext" => "Next Track",
        "AudioPrev" => "Previous Track",
        "MonBrightnessUp" => "Brightness Up",
        "MonBrightnessDown" => "Brightness Down",
        _ => "",
    };
    if !named.is_empty() {
        return named.to_owned();
    }
    let mut words = String::new();
    let mut after_lower = false;
    for character in function_key.chars() {
        if character == '_' {
            words.push(' ');
        } else {
            if after_lower && character.is_uppercase() {
                words.push(' ');
            }
            words.push(character);
        }
        after_lower = character.is_lowercase();
    }
    words
}

/// Whether `a` and `b` are the same shortcut, however each is written:
/// `<Super>H` and `<Super>h`, `<Primary>q` and `<Control>q`.
pub fn same(a: &str, b: &str) -> bool {
    parse(a).is_some_and(|a| parse(b) == Some(a))
}

/// The modifiers `text` holds; none for one that cannot be read.
pub fn modifiers(text: &str) -> Option<Modifiers> {
    parse(text).map(|(held, _)| Modifiers {
        shift: held.shift,
        control: held.control,
        alt: held.alt,
        logo: held.super_key,
        ..Modifiers::default()
    })
}

fn on_keypad(text: &str) -> bool {
    parse(text).is_some_and(|(_, keysym)| keysym.is_keypad_key())
}

/// The keys of the first two of `accelerators`, as `parts` shows them, for
/// a place with room for little. Keypad shortcuts are left out beside others,
/// being mostly copies of them, but shown when they are all there is.
pub fn listed(accelerators: &[String]) -> Vec<Vec<String>> {
    let elsewhere = accelerators.iter().any(|text| !on_keypad(text));
    accelerators
        .iter()
        .filter(|text| !(elsewhere && on_keypad(text)))
        .map(|text| parts(text))
        .filter(|parts| !parts.is_empty())
        .take(2)
        .collect()
}

/// The accelerator `keystroke` makes, written the one way they are kept:
/// its modifiers and its key as it is with none held, so Shift+Super+Q is
/// `<Shift><Super>q`; none for a modifier pressed alone.
pub fn of(keystroke: &Keystroke) -> Option<String> {
    if keystroke.keysym.is_modifier_key() || keystroke.plain.is_modifier_key() {
        return None;
    }
    let held = &keystroke.modifiers;
    let mut written = String::new();
    for (on, name) in [
        (held.shift, "<Shift>"),
        (held.control, "<Control>"),
        (held.alt, "<Alt>"),
        (held.logo, "<Super>"),
    ] {
        if on {
            written.push_str(name);
        }
    }
    written.push_str(&xkb::keysym_get_name(lower(keystroke.plain)));
    Some(written)
}

/// Whether `keystroke` strikes `accelerator`: by its key as it is with no
/// modifier held, Shift written out, or by the symbol Shift made of it, so
/// that `<Control>question` is struck where Shift and the key give `?`.
pub(crate) fn struck(keystroke: &Keystroke, accelerator: &str) -> bool {
    [of(keystroke), shifted(keystroke)]
        .into_iter()
        .flatten()
        .any(|struck| same(&struck, accelerator))
}

fn shifted(keystroke: &Keystroke) -> Option<String> {
    if !keystroke.modifiers.shift || lower(keystroke.keysym) == lower(keystroke.plain) {
        return None;
    }
    of(&Keystroke {
        plain: keystroke.keysym,
        modifiers: Modifiers {
            shift: false,
            ..keystroke.modifiers
        },
        ..keystroke.clone()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_accelerator_is_kept_one_way_and_shown_as_it_is_pressed() {
        assert_eq!(
            canonical("<Alt><ctrl>M").as_deref(),
            Some("<Control><Alt>m")
        );
        // Page_Up or Prior, as libxkbcommon names the key.
        let paged = canonical("<Super><Shift>Page_Up").unwrap();
        assert!(paged.starts_with("<Shift><Super>"));
        assert!(same(&paged, "<Shift><Super>Page_Up"));
        assert_eq!(canonical("<Hyper>a"), None);
        assert_eq!(canonical("<Control>"), None);
        assert_eq!(label("<Control><Alt>m"), "Ctrl+Alt+M");
        assert_eq!(label("<Shift>Page_Up"), "Shift+Page Up");
        assert_eq!(label("<Super>Left"), "Super+←");
        assert_eq!(label("<Super>space"), "Super+Space");
        assert_eq!(label("nonsense key"), "");
        assert_eq!(label("<Super>Above_Tab"), "Super+`");
        assert_eq!(label("<Super>KP_Add"), "Super+KP +");
        assert_eq!(label("<Super>plus"), "Super++");
        assert_eq!(label("KP_Enter"), "KP Enter");
    }

    #[test]
    fn a_function_key_is_shown_by_what_it_does() {
        assert_eq!(label("XF86AudioRaiseVolume"), "Volume Up");
        assert_eq!(label("XF86AudioLowerVolume"), "Volume Down");
        assert_eq!(label("XF86AudioMute"), "Mute");
        assert_eq!(label("XF86AudioMicMute"), "Mic Mute");
        assert_eq!(label("XF86AudioPlay"), "Play");
        assert_eq!(label("XF86AudioPause"), "Pause");
        assert_eq!(label("XF86AudioNext"), "Next Track");
        assert_eq!(label("XF86AudioPrev"), "Previous Track");
        assert_eq!(label("XF86MonBrightnessUp"), "Brightness Up");
        assert_eq!(label("XF86MonBrightnessDown"), "Brightness Down");
        assert_eq!(label("<Super>XF86PowerOff"), "Super+Power Off");
        assert_eq!(label("XF86WLAN"), "WLAN");
        assert_eq!(label("XF86Switch_VT_1"), "Switch VT 1");
        assert!(same("XF86AudioMute", "xf86audiomute"));
    }

    #[test]
    fn keypad_shortcuts_are_listed_only_when_they_are_all_there_is() {
        let listed_of = |accelerators: &[&str]| {
            listed(
                &accelerators
                    .iter()
                    .map(|&text| text.to_owned())
                    .collect::<Vec<_>>(),
            )
        };
        assert_eq!(listed_of(&["<Super>KP_Add"]), [["Super", "KP +"]]);
        assert_eq!(
            listed_of(&["<Super>KP_Add", "<Super>plus"]),
            [["Super", "+"]]
        );
        assert_eq!(listed_of(&["<Super>a", "<Super>b", "<Super>c"]).len(), 2);
        assert!(listed_of(&[]).is_empty());
    }

    #[test]
    fn a_shortcut_is_struck_by_its_key_or_by_what_shift_makes_of_it() {
        let pressed = |keysym: u32, plain: u32, shift: bool| Keystroke {
            keysym: Keysym::new(keysym),
            plain: Keysym::new(plain),
            text: String::new(),
            modifiers: Modifiers {
                shift,
                control: true,
                ..Modifiers::default()
            },
            pressed: true,
            repeat: false,
            keycode: 0,
            latin_keysym: None,
        };
        let question = pressed(xkb::keysyms::KEY_question, xkb::keysyms::KEY_slash, true);
        assert!(struck(&question, "<Control>question"));
        assert!(struck(&question, "<Shift><Control>slash"));
        let slash = pressed(xkb::keysyms::KEY_slash, xkb::keysyms::KEY_slash, false);
        assert!(!struck(&slash, "<Control>question"));
        let big_q = pressed(xkb::keysyms::KEY_Q, xkb::keysyms::KEY_q, true);
        assert!(!struck(&big_q, "<Control>q"));
        assert!(struck(&big_q, "<Shift><Control>q"));
    }

    #[test]
    fn a_shortcut_is_the_same_however_it_is_written() {
        assert!(same("<Super>H", "<Super>h"));
        assert!(same("<Primary>q", "<Control>q"));
        assert!(!same("<Super>h", "<Shift><Super>h"));
        assert!(!same("nonsense key", "nonsense key"));
        assert!(on_keypad("<Control>KP_Add"));
        assert!(!on_keypad("<Control>plus"));
    }
}
