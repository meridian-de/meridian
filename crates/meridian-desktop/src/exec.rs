//! An `Exec` key's command line: split as the Desktop Entry spec quotes
//! it, its field codes filled in with the files or addresses handed over.

use std::{
    fmt::Write,
    path::{Path, PathBuf},
};

/// A file or an address handed to an app to open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Path(PathBuf),
    Uri(String),
}

impl Target {
    /// What `uri` names: a file's path for a `file:` address on this
    /// machine, else the address.
    pub fn of_uri(uri: &str) -> Self {
        path_of_uri(uri).map_or_else(|| Self::Uri(uri.to_owned()), Self::Path)
    }

    /// What a program's argument names: an absolute path, an address with
    /// a scheme, else a path from the working folder.
    pub fn of_argument(argument: &str) -> Self {
        if argument.starts_with('/') {
            Self::Path(PathBuf::from(argument))
        } else if has_scheme(argument) {
            Self::of_uri(argument)
        } else {
            Self::Path(
                std::env::current_dir()
                    .map_or_else(|_| PathBuf::from(argument), |folder| folder.join(argument)),
            )
        }
    }

    /// What it is as a local file: a path, or a `file:` address of one.
    pub fn local_path(&self) -> Option<PathBuf> {
        match self {
            Self::Path(path) => Some(path.clone()),
            Self::Uri(uri) => path_of_uri(uri),
        }
    }

    /// What it is as an address: a path as a `file:` one.
    pub fn uri(&self) -> String {
        match self {
            Self::Uri(uri) => uri.clone(),
            Self::Path(path) => uri_of_path(path),
        }
    }
}

fn has_scheme(text: &str) -> bool {
    text.split_once(':').is_some_and(|(scheme, _)| {
        scheme.starts_with(|char: char| char.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|char| char.is_ascii_alphanumeric() || matches!(char, '+' | '-' | '.'))
    })
}

/// The path a `file:` address names, on this machine.
pub fn path_of_uri(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let path = rest.strip_prefix("localhost").unwrap_or(rest);
    if !path.starts_with('/') {
        return None;
    }
    let bytes = path.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%'
            && let Some(byte) = bytes
                .get(at + 1..at + 3)
                .and_then(|hex| std::str::from_utf8(hex).ok())
                .and_then(|hex| u8::from_str_radix(hex, 16).ok())
        {
            decoded.push(byte);
            at += 3;
        } else {
            decoded.push(bytes[at]);
            at += 1;
        }
    }
    Some(PathBuf::from(
        <std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec(decoded),
    ))
}

/// `path` as a `file:` address, made absolute from the working folder.
pub fn uri_of_path(path: &Path) -> String {
    let absolute = if path.is_absolute() {
        path.to_owned()
    } else {
        std::env::current_dir().map_or_else(|_| path.to_owned(), |folder| folder.join(path))
    };
    let mut uri = String::from("file://");
    for byte in std::os::unix::ffi::OsStrExt::as_bytes(absolute.as_os_str()) {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                uri.push(char::from(*byte));
            }
            b'!' | b'$' | b'&' | b'\'' | b'(' | b')' | b'*' | b'+' | b',' | b';' | b'=' | b':'
            | b'@' => uri.push(char::from(*byte)),
            byte => {
                let _ = write!(uri, "%{byte:02X}");
            }
        }
    }
    uri
}

/// The arguments of `exec`, as it quotes them: words apart at spaces, a
/// word in double quotes kept whole with `\"`, `` \` ``, `\$` and `\\`
/// standing for the character. None for a quote left open.
pub fn split(exec: &str) -> Option<Vec<String>> {
    Some(words(exec)?.iter().map(Word::text).collect())
}

/// A word of a command line in the parts it was written in, each with
/// whether it stood in quotes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Word(Vec<(String, bool)>);

impl Word {
    fn text(&self) -> String {
        self.0.iter().map(|(text, _)| text.as_str()).collect()
    }

    fn push(&mut self, char: char, quoted: bool) {
        match self.0.last_mut() {
            Some((text, last_quoted)) if *last_quoted == quoted => text.push(char),
            _ => self.0.push((char.to_string(), quoted)),
        }
    }
}

/// The words of `exec`, as [`split`] reads them, telling which parts stood
/// in quotes.
pub fn words(exec: &str) -> Option<Vec<Word>> {
    let mut words = Vec::new();
    let mut current = Word(Vec::new());
    let mut started = false;
    let mut chars = exec.chars();
    while let Some(char) = chars.next() {
        match char {
            '"' => {
                started = true;
                current.0.push((String::new(), true));
                loop {
                    match chars.next()? {
                        '"' => break,
                        '\\' => match chars.next()? {
                            escaped @ ('"' | '`' | '$' | '\\') => current.push(escaped, true),
                            other => {
                                current.push('\\', true);
                                current.push(other, true);
                            }
                        },
                        char => current.push(char, true),
                    }
                }
            }
            // A shell's quotes, not the specification's: entries written
            // for a shell use them.
            '\'' => {
                started = true;
                current.0.push((String::new(), true));
                loop {
                    match chars.next()? {
                        '\'' => break,
                        char => current.push(char, true),
                    }
                }
            }
            ' ' | '\t' | '\n' => {
                if started {
                    words.push(std::mem::replace(&mut current, Word(Vec::new())));
                    started = false;
                }
            }
            char => {
                started = true;
                current.push(char, false);
            }
        }
    }
    if started {
        words.push(current);
    }
    Some(words)
}

/// What an entry's field codes stand for beside the targets.
#[derive(Debug, Clone, Copy)]
pub struct Fields<'a> {
    pub icon: Option<&'a str>,
    /// The entry's name, in the session's language.
    pub name: &'a str,
    /// Where the entry was read from.
    pub location: &'a Path,
}

/// The command lines `words`, read from an `Exec` key, run to open
/// `targets`: one, or one for each target when it takes a single one.
pub fn commands(words: &[Word], targets: &[Target], fields: Fields<'_>) -> Vec<Vec<String>> {
    let arguments: Vec<String> = words.iter().map(Word::text).collect();
    let takes_many = arguments
        .iter()
        .any(|argument| argument == "%F" || argument == "%U");
    let takes_one = arguments
        .iter()
        .any(|argument| argument.contains("%f") || argument.contains("%u"));
    if takes_one && !takes_many && targets.len() > 1 {
        return targets
            .iter()
            .map(|target| expand(words, std::slice::from_ref(target), fields))
            .collect();
    }
    vec![expand(words, targets, fields)]
}

fn expand(words: &[Word], targets: &[Target], fields: Fields<'_>) -> Vec<String> {
    let mut expanded = Vec::new();
    for word in words {
        let argument = word.text();
        match argument.as_str() {
            "%F" => expanded.extend(
                targets
                    .iter()
                    .filter_map(Target::local_path)
                    .map(|path| path.to_string_lossy().into_owned()),
            ),
            "%U" => expanded.extend(targets.iter().map(Target::uri)),
            "%i" => {
                if let Some(icon) = fields.icon.filter(|icon| !icon.is_empty()) {
                    expanded.push("--icon".to_owned());
                    expanded.push(icon.to_owned());
                }
            }
            _ => {
                let filled: String = word
                    .0
                    .iter()
                    .map(|(part, quoted)| fill(part, *quoted, targets.first(), fields))
                    .collect();
                // An argument that was only codes standing for nothing goes;
                // one written empty stays.
                if !filled.is_empty() || argument.is_empty() {
                    expanded.push(filled);
                }
            }
        }
    }
    expanded
}

fn fill(part: &str, quoted: bool, target: Option<&Target>, fields: Fields<'_>) -> String {
    let mut filled = String::with_capacity(part.len());
    let mut chars = part.chars();
    while let Some(char) = chars.next() {
        if char != '%' {
            filled.push(char);
            continue;
        }
        let value = match chars.next() {
            Some('%') => {
                filled.push('%');
                continue;
            }
            Some('f') => target
                .and_then(Target::local_path)
                .map(|path| path.to_string_lossy().into_owned()),
            Some('u') => target.map(Target::uri),
            Some('c') => Some(fields.name.to_owned()),
            Some('k') => Some(fields.location.to_string_lossy().into_owned()),
            // %F, %U and %i only stand alone; the deprecated codes are
            // taken out.
            Some(_) | None => None,
        };
        match value {
            Some(value) if quoted => {
                filled.push('\'');
                filled.push_str(&value.replace('\'', r"'\''"));
                filled.push('\'');
            }
            Some(value) => filled.push_str(&value),
            None => {}
        }
    }
    filled
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(exec: &str) -> Vec<String> {
        split(exec).unwrap()
    }

    fn read(exec: &str) -> Vec<Word> {
        super::words(exec).unwrap()
    }

    fn fields() -> Fields<'static> {
        Fields {
            icon: Some("editor"),
            name: "Editor",
            location: Path::new("/usr/share/applications/editor.desktop"),
        }
    }

    #[test]
    fn a_command_line_is_split_as_quoted() {
        assert_eq!(
            words("editor --new-window %U"),
            ["editor", "--new-window", "%U"]
        );
        assert_eq!(
            words(r#""/opt/My App/run" "say \"hi\" \$HOME \\ \`x\`" a"#),
            ["/opt/My App/run", r#"say "hi" $HOME \ `x`"#, "a"]
        );
        assert_eq!(words("  spaced   out  "), ["spaced", "out"]);
        assert_eq!(words(r#"empty "" quoted"#), ["empty", "", "quoted"]);
        assert_eq!(
            words(r#"sh -c 'echo "$1" >> a\b' x"#),
            ["sh", "-c", r#"echo "$1" >> a\b"#, "x"]
        );
        assert_eq!(split(r#"open "quote"#), None);
        assert_eq!(split("open 'quote"), None);
    }

    #[test]
    fn field_codes_are_filled_in() {
        let file = Target::Path(PathBuf::from("/home/someone/a b.txt"));
        let web = Target::Uri("https://example.org/x".to_owned());
        assert_eq!(
            commands(
                &read("editor %i --title=%c %U"),
                &[file.clone(), web.clone()],
                fields()
            ),
            [vec![
                "editor",
                "--icon",
                "editor",
                "--title=Editor",
                "file:///home/someone/a%20b.txt",
                "https://example.org/x"
            ]]
        );
        // Files only: an address that is no local file is left out.
        assert_eq!(
            commands(&read("editor %F"), &[file.clone(), web], fields()),
            [vec!["editor", "/home/someone/a b.txt"]]
        );
        // One target a command, when it takes one.
        let other = Target::Uri("file:///tmp/c%23.txt".to_owned());
        assert_eq!(
            commands(&read("editor --open=%f"), &[file, other], fields()),
            [
                vec!["editor", "--open=/home/someone/a b.txt"],
                vec!["editor", "--open=/tmp/c#.txt"]
            ]
        );
        assert_eq!(
            commands(&read("editor %f %k 100%% %d"), &[], fields()),
            [vec![
                "editor",
                "/usr/share/applications/editor.desktop",
                "100%"
            ]]
        );
    }

    #[test]
    fn paths_and_addresses_turn_into_each_other() {
        let path = Path::new("/tmp/ä #1?.txt");
        let uri = uri_of_path(path);
        assert_eq!(uri, "file:///tmp/%C3%A4%20%231%3F.txt");
        assert_eq!(path_of_uri(&uri).as_deref(), Some(path));
        assert_eq!(
            path_of_uri("file://localhost/etc/hosts").as_deref(),
            Some(Path::new("/etc/hosts"))
        );
        assert_eq!(path_of_uri("https://example.org/"), None);
        assert_eq!(
            Target::of_argument("file:///tmp/a%20b"),
            Target::Path(PathBuf::from("/tmp/a b"))
        );
        assert_eq!(
            Target::of_argument("/tmp/a:b"),
            Target::Path(PathBuf::from("/tmp/a:b"))
        );
        assert_eq!(
            Target::of_argument("trash:///"),
            Target::Uri("trash:///".to_owned())
        );
        assert_eq!(
            Target::of_argument("a b/c:d"),
            Target::Path(std::env::current_dir().unwrap().join("a b/c:d"))
        );
        assert_eq!(path_of_uri("file://server/share"), None);
    }
}
