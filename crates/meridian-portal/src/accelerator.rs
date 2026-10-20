//! Accelerators as Meridian keeps them, such as `<Control><Alt>m`: read,
//! written back the one way they are kept, and shown to a person.

use xkbcommon::xkb::{self, Keysym};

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
    let Some((held, keysym)) = parse(text) else {
        return String::new();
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
        Some(' ') => "Space".to_owned(),
        Some(character) if !character.is_control() => character.to_uppercase().collect(),
        _ => xkb::keysym_get_name(keysym).replace('_', " "),
    };
    parts.push(key);
    parts.join("+")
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
        assert_eq!(
            canonical("<Super><Shift>Page_Up").as_deref(),
            Some("<Shift><Super>Page_Up")
        );
        assert_eq!(canonical("<Hyper>a"), None);
        assert_eq!(canonical("<Control>"), None);
        assert_eq!(label("<Control><Alt>m"), "Ctrl+Alt+M");
        assert_eq!(label("<Shift>Page_Up"), "Shift+Page Up");
        assert_eq!(label("<Super>space"), "Super+Space");
        assert_eq!(label("nonsense key"), "");
    }
}
