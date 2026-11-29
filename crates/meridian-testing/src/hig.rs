//! The numbers the human interface guidelines give, written from the
//! values the code uses into a file of `docs/hig/src` that the chapters
//! include by name, and into the page listing them. [`check`] fails while
//! either file differs from what the code holds, and with
//! `MERIDIAN_HIG_WRITE=1` writes them again.

use std::{fmt::Write as _, fs, path::Path};

const PAGES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/hig/src");

/// The values, each between mdBook's anchor lines, and those that are one
/// number listed for the values page.
#[derive(Default)]
pub struct Cited {
    anchored: String,
    listed: Vec<(&'static str, &'static str, String)>,
}

impl Cited {
    /// A value `name`d for the chapters, which is `what`, shown so.
    pub fn value(&mut self, name: &'static str, what: &'static str, shown: String) {
        self.anchor(name, &shown);
        self.listed.push((name, what, shown));
    }

    /// A table `name`d for the chapters, which the values page leaves out.
    pub fn table(&mut self, name: &'static str, head: &[&str], rows: &[Vec<String>]) {
        let mut table = format!("| {} |\n", head.join(" | "));
        let _ = writeln!(table, "|{}", " --- |".repeat(head.len()));
        for row in rows {
            let _ = writeln!(table, "| {} |", row.join(" | "));
        }
        self.anchor(name, table.trim_end());
    }

    fn anchor(&mut self, name: &str, shown: &str) {
        let _ = writeln!(self.anchored, "ANCHOR: {name}\n{shown}\nANCHOR_END: {name}");
    }

    fn page(&self, intro: &str) -> String {
        let mut page = format!("{intro}\n\n| Name | Value | What it is |\n| --- | --- | --- |\n");
        for (name, what, shown) in &self.listed {
            let _ = writeln!(page, "| `{name}` | {shown} | {what} |");
        }
        page
    }
}

/// `value` to two decimals at most, as the pages give numbers.
pub fn number(value: f32) -> String {
    let rounded = (value * 100.0).round() / 100.0;
    format!("{rounded}")
}

/// Checks `cited` against `stem.txt`, which the chapters include, and the
/// values page `stem.md` starting with `intro`; with `MERIDIAN_HIG_WRITE=1`
/// it writes both first. `what` names whose values they are, as in "what
/// the widgets use", and `rerun` is the command that writes them.
#[track_caller]
pub fn check(cited: &Cited, stem: &str, intro: &str, what: &str, rerun: &str) {
    let pages = Path::new(PAGES);
    let values = format!("{stem}.txt");
    let written = [
        (pages.join(&values), cited.anchored.clone()),
        (pages.join(format!("{stem}.md")), cited.page(intro)),
    ];
    if std::env::var_os("MERIDIAN_HIG_WRITE").is_some() {
        for (path, text) in &written {
            if fs::read_to_string(path).ok().as_ref() != Some(text) {
                fs::write(path, text).expect("the guidelines' folder is writable");
            }
        }
    }
    for (path, text) in &written {
        let kept = fs::read_to_string(path).unwrap_or_default();
        assert!(
            kept == *text,
            "{} is not {what}: run `{rerun}` and commit it",
            path.display()
        );
    }
    let anchored: Vec<&str> = cited
        .anchored
        .lines()
        .filter_map(|line| line.strip_prefix("ANCHOR: "))
        .collect();
    for name in included(pages, &values) {
        assert!(
            anchored.contains(&name.as_str()),
            "a chapter includes `{name}`, which {values} does not hold"
        );
    }
}

fn included(pages: &Path, file: &str) -> Vec<String> {
    let marker = format!("{{{{#include {file}:");
    let mut names = Vec::new();
    let mut folders = vec![pages.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(&folder).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                folders.push(path);
            } else if path.extension().is_some_and(|extension| extension == "md") {
                let text = fs::read_to_string(&path).unwrap_or_default();
                for rest in text.split(&marker).skip(1) {
                    let name: String = rest
                        .chars()
                        .take_while(|character| {
                            character.is_ascii_alphanumeric() || *character == '-'
                        })
                        .collect();
                    names.push(name);
                }
            }
        }
    }
    names
}
