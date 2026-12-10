//! Every message the sources ask for is in its catalog's English, with
//! the variables the call gives, and every message there is asked for.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use fluent_syntax::ast::{Entry, Expression, InlineExpression, Pattern, PatternElement};

const CRATES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/..");
const MERIDIAN: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../locale/en-US/meridian.ftl"
);
const TOOLKIT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../meridian-toolkit/locale/en-US/meridian-toolkit.ftl"
);

struct Asked {
    at: String,
    id: String,
    given: Option<BTreeSet<String>>,
}

#[test]
fn the_meridian_catalogue_has_every_message_asked_for_and_no_other() {
    let sources = rust_files(Path::new(CRATES))
        .into_iter()
        .filter(|path| !path.starts_with(Path::new(CRATES).join("meridian-toolkit")))
        .collect();
    check(MERIDIAN, sources);
}

#[test]
fn the_toolkit_catalogue_has_every_message_asked_for_and_no_other() {
    check(
        TOOLKIT,
        rust_files(&Path::new(CRATES).join("meridian-toolkit")),
    );
}

#[test]
fn sibling_locale_catalogues_match_english_keys_and_variables() {
    check_siblings(Path::new(MERIDIAN));
    check_siblings(Path::new(TOOLKIT));
}

// Dynamic tr!() sites backed by tr_noop! tables; counts catch new untracked calls.
const DYNAMIC_TR_SITES: &[(&str, usize)] = &[
    ("meridian-keyboard/src/emoji.rs", 1),
    ("meridian-pages/src/lib.rs", 2),
    ("meridian-settings/src/appearance.rs", 1),
    ("meridian-settings/src/default_apps.rs", 1),
    ("meridian-settings/src/displays.rs", 1),
    ("meridian-settings/src/dock.rs", 2),
    ("meridian-settings/src/power.rs", 3),
    ("meridian-settings/src/privacy.rs", 1),
    ("meridian-settings/src/shortcuts.rs", 4),
    ("meridian-settings/src/sound.rs", 3),
    ("meridian-settings/src/window.rs", 6),
    ("meridian-settings/src/window_rules.rs", 1),
    ("meridian-shell/src/bar/control_center/controls.rs", 2),
    ("meridian-shell/src/emoji_picker.rs", 1),
    ("meridian-shell/src/screenshot/bars.rs", 1),
    ("meridian-shell/src/search.rs", 1),
    ("meridian-shell/src/search_card.rs", 3),
    ("meridian-shell/src/search_card/browse.rs", 2),
];

#[test]
fn dynamic_tr_calls_match_tracked_tr_noop_sites() {
    let root = Path::new(CRATES);
    let mut found: BTreeMap<String, usize> = BTreeMap::new();
    for path in rust_files(root) {
        let text = fs::read_to_string(&path).expect("a source");
        let count = dynamic_tr_in(&text);
        if count > 0 {
            let relative = path
                .strip_prefix(root)
                .expect("under crates")
                .to_string_lossy()
                .replace('\\', "/");
            found.insert(relative, count);
        }
    }
    let expected: BTreeMap<String, usize> = DYNAMIC_TR_SITES
        .iter()
        .map(|&(path, count)| (path.to_owned(), count))
        .collect();
    assert_eq!(found, expected, "unexpected or stale dynamic tr!() sites");
}

fn dynamic_tr_in(text: &str) -> usize {
    macro_calls(text, "tr!(")
        .filter(|&(_, rest)| !rest.starts_with('"') && !rest.starts_with('$'))
        .count()
}

fn macro_calls<'a>(text: &'a str, macro_name: &'a str) -> impl Iterator<Item = (usize, &'a str)> {
    let mut from = 0;
    std::iter::from_fn(move || {
        while let Some(found) = text[from..].find(macro_name) {
            let start = from + found;
            from = start + macro_name.len();
            let before = text[..start].chars().next_back();
            if before.is_some_and(|c| c.is_alphanumeric() || c == '_') {
                continue;
            }
            let rest = text[from..].trim_start();
            let rest = rest.strip_prefix('@').map_or(rest, |rest| {
                rest.split_once(',')
                    .map_or(rest, |(_, rest)| rest.trim_start())
            });
            return Some((start, rest));
        }
        None
    })
}

fn check_siblings(english_path: &Path) {
    let english = messages(english_path.to_str().expect("UTF-8 path"));
    let file_name = english_path.file_name().expect("catalog file name");
    let locale_root = english_path
        .parent()
        .and_then(Path::parent)
        .expect("locale folder");
    let mut problems = Vec::new();
    for entry in fs::read_dir(locale_root).expect("locale root").flatten() {
        let lang_dir = entry.path();
        if !lang_dir.is_dir() || entry.file_name() == "en-US" {
            continue;
        }
        let sibling_path = lang_dir.join(file_name);
        if !sibling_path.is_file() {
            continue;
        }
        let sibling = messages(sibling_path.to_str().expect("UTF-8 path"));
        let label = sibling_path.display();
        for (id, expected) in &english {
            match sibling.get(id) {
                None => problems.push(format!("{label}: missing message {id}")),
                Some(found) if found != expected => problems.push(format!(
                    "{label}: {id} takes {expected:?} in en-US, found {found:?}"
                )),
                Some(_) => {}
            }
        }
        for id in sibling.keys() {
            if !english.contains_key(id) {
                problems.push(format!("{label}: unknown message {id}"));
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

fn check(catalogue: &str, sources: Vec<PathBuf>) {
    let messages = messages(catalogue);
    let mut asked = Vec::new();
    for path in sources {
        let text = fs::read_to_string(&path).expect("a source");
        asked.extend(asked_in(&path, &text));
    }
    let mut problems = Vec::new();
    let mut used = BTreeSet::new();
    for asked in &asked {
        used.insert(asked.id.clone());
        let Some(variables) = messages.get(&asked.id) else {
            problems.push(format!("{}: no message {}", asked.at, asked.id));
            continue;
        };
        if let Some(given) = &asked.given
            && given != variables
        {
            problems.push(format!(
                "{}: {} takes {variables:?}, given {given:?}",
                asked.at, asked.id
            ));
        }
    }
    for id in messages.keys() {
        if !used.contains(id) {
            problems.push(format!("{id} is asked for nowhere"));
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

fn rust_files(folder: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut folders = vec![folder.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(&folder).expect("a folder").flatten() {
            let path = entry.path();
            let name = entry.file_name();
            if path.is_dir()
                && name != "target"
                && name != "meridian-i18n"
                && name != "meridian-locale"
            {
                folders.push(path);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                found.push(path);
            }
        }
    }
    found
}

fn messages(path: &str) -> BTreeMap<String, BTreeSet<String>> {
    let text = fs::read_to_string(path).expect("the catalogue");
    let resource = fluent_syntax::parser::parse(text.as_str()).expect("a catalogue that parses");
    let mut messages = BTreeMap::new();
    for entry in resource.body {
        if let Entry::Message(message) = entry {
            let mut variables = BTreeSet::new();
            if let Some(pattern) = &message.value {
                variables_in(pattern, &mut variables);
            }
            assert!(
                messages
                    .insert(message.id.name.to_owned(), variables)
                    .is_none(),
                "{} is there twice",
                message.id.name
            );
        }
    }
    messages
}

fn variables_in(pattern: &Pattern<&str>, variables: &mut BTreeSet<String>) {
    for element in &pattern.elements {
        if let PatternElement::Placeable { expression } = element {
            expression_variables(expression, variables);
        }
    }
}

fn expression_variables(expression: &Expression<&str>, variables: &mut BTreeSet<String>) {
    match expression {
        Expression::Inline(inline) => inline_variables(inline, variables),
        Expression::Select { selector, variants } => {
            inline_variables(selector, variables);
            for variant in variants {
                variables_in(&variant.value, variables);
            }
        }
    }
}

fn inline_variables(inline: &InlineExpression<&str>, variables: &mut BTreeSet<String>) {
    match inline {
        InlineExpression::VariableReference { id } => {
            variables.insert(id.name.to_owned());
        }
        InlineExpression::Placeable { expression } => expression_variables(expression, variables),
        _ => {}
    }
}

fn asked_in(path: &Path, text: &str) -> Vec<Asked> {
    let mut asked = Vec::new();
    for (macro_name, takes_variables) in [("tr!(", true), ("tr_noop!(", false)] {
        for (start, rest) in macro_calls(text, macro_name) {
            let Some(rest) = rest.strip_prefix('"') else {
                continue;
            };
            let Some((id, after)) = rest.split_once('"') else {
                continue;
            };
            if macro_name == "tr!(" && id.starts_with('$') {
                continue;
            }
            let line = text[..start].matches('\n').count() + 1;
            asked.push(Asked {
                at: format!("{}:{line}", path.display()),
                id: id.to_owned(),
                given: takes_variables.then(|| variables_given(after)).flatten(),
            });
        }
    }
    asked
}

fn variables_given(after: &str) -> Option<BTreeSet<String>> {
    let after = after.trim_start();
    if after.starts_with(';') {
        return None;
    }
    let mut names = BTreeSet::new();
    let mut depth = 0;
    let mut item = String::new();
    let mut in_string = false;
    let mut escaped = false;
    for c in after.chars() {
        if in_string {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        match c {
            '"' => in_string = true,
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' if depth == 0 => {
                names.extend(name_of(&item));
                return Some(names);
            }
            ')' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => {
                names.extend(name_of(&item));
                item.clear();
                continue;
            }
            _ => {}
        }
        if depth == 0 {
            item.push(c);
        }
    }
    Some(names)
}

fn name_of(item: &str) -> Option<String> {
    let (name, _) = item.split_once('=')?;
    let name = name.trim();
    (!name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_'))
        .then(|| name.to_owned())
}
