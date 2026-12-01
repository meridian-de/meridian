//! Parses shortcut accelerator strings such as `<Control><Alt>m` into modifier
//! flags and the trailing key name.

/// The key above Tab, which the session names for itself whatever the
/// layout; it reads as the grave it types in a US layout.
pub const ABOVE_TAB: &str = "Above_Tab";

/// Parsed components of an accelerator string.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Parsed<'a> {
    pub shift: bool,
    pub control: bool,
    pub alt: bool,
    pub super_key: bool,
    pub key: &'a str,
}

/// Parses `text` into modifier flags and the key name (`Above_Tab` mapped to
/// `"grave"`). Returns `None` if no key name is present or a modifier tag is
/// unknown.
#[must_use]
pub fn parse(text: &str) -> Option<Parsed<'_>> {
    let mut parsed = Parsed::default();
    let mut rest = text.trim();
    while let Some(tail) = rest.strip_prefix('<') {
        let (name, after) = tail.split_once('>')?;
        match name.to_ascii_lowercase().as_str() {
            "shift" => parsed.shift = true,
            "control" | "ctrl" | "primary" => parsed.control = true,
            "alt" | "mod1" => parsed.alt = true,
            "super" | "mod4" => parsed.super_key = true,
            _ => return None,
        }
        rest = after;
    }
    if rest.is_empty() {
        return None;
    }
    parsed.key = if rest == ABOVE_TAB { "grave" } else { rest };
    Some(parsed)
}

#[cfg(test)]
mod tests {
    use super::{Parsed, parse};

    #[test]
    fn parses_modifiers_aliases_and_above_tab() {
        assert_eq!(
            parse("<Primary><Mod1><Shift><Mod4>Above_Tab"),
            Some(Parsed {
                shift: true,
                control: true,
                alt: true,
                super_key: true,
                key: "grave",
            })
        );
        assert_eq!(parse("<Unknown>a"), None);
        assert_eq!(parse("<Control>"), None);
        assert_eq!(parse(""), None);
    }
}
