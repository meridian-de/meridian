//! The terminal apps with `Terminal=true` run in, as the xdg-terminal-exec
//! specification has it: `xdg-terminals.list` files name the ones wanted,
//! first to last.

use std::path::PathBuf;

use crate::{DesktopEntry, defaults::config_folders, entry::current_desktops};

const LIST: &str = "xdg-terminals.list";

/// The lists that may name terminals, the one that decides first: the
/// config folders, then the data folders' `xdg-terminal-exec`, each with
/// the lists of the desktops the session is first.
pub fn lists() -> Vec<PathBuf> {
    let names: Vec<String> = current_desktops()
        .iter()
        .map(|desktop| format!("{}-{LIST}", desktop.to_lowercase()))
        .chain([LIST.to_owned()])
        .collect();
    config_folders()
        .into_iter()
        .chain(
            meridian_dirs::data_folders()
                .into_iter()
                .map(|folder| folder.join("xdg-terminal-exec")),
        )
        .flat_map(|folder| {
            names
                .iter()
                .map(move |name| folder.join(name))
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Whether `app` is a terminal.
pub fn is_terminal(app: &DesktopEntry) -> bool {
    app.categories()
        .iter()
        .any(|category| category == "TerminalEmulator")
}

/// The terminal to run in: the first installed one a list names, each
/// list in turn, those it marks `-` passed over; else the first of
/// `fallbacks` installed; else any terminal shown.
pub fn preferred<'a>(apps: &'a [DesktopEntry], fallbacks: &[&str]) -> Option<&'a DesktopEntry> {
    preferred_in(&lists(), apps, fallbacks)
}

/// [`preferred`] by the lists at `lists`.
pub fn preferred_in<'a>(
    lists: &[PathBuf],
    apps: &'a [DesktopEntry],
    fallbacks: &[&str],
) -> Option<&'a DesktopEntry> {
    let installed = |id: &str| apps.iter().find(|app| app.id() == id && is_terminal(app));
    let mut excluded: Vec<String> = Vec::new();
    for list in lists {
        let Ok(text) = std::fs::read_to_string(list) else {
            continue;
        };
        for line in text.lines().map(str::trim) {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(id) = line.strip_prefix('-') {
                excluded.push(id.to_owned());
                continue;
            }
            // An entry may name one of its actions after a colon.
            let named = line.trim_start_matches('+');
            let id = named.split_once(':').map_or(named, |(id, _)| id);
            if !excluded.iter().any(|excluded| excluded == id)
                && let Some(terminal) = installed(id)
            {
                return Some(terminal);
            }
        }
    }
    fallbacks
        .iter()
        .find_map(|id| installed(id))
        .or_else(|| apps.iter().find(|app| is_terminal(app) && app.shows()))
}

/// The argument a terminal takes before the command it is to run:
/// its `X-TerminalArgExec`, else `-e`.
pub fn exec_argument(terminal: &DesktopEntry) -> String {
    terminal
        .string("X-TerminalArgExec")
        .unwrap_or_else(|| "-e".to_owned())
}

/// The command line that runs `command` in `terminal`.
pub fn wrap(terminal: &DesktopEntry, command: &[String]) -> Option<Vec<String>> {
    let mut wrapped = terminal.commands(&[])?.into_iter().next()?;
    let argument = exec_argument(terminal);
    if !argument.is_empty() {
        wrapped.push(argument);
    }
    wrapped.extend(command.iter().cloned());
    Some(wrapped)
}

/// Puts `id` first in the person's own list.
///
/// # Errors
/// When the list cannot be written.
pub fn set_preferred(id: &str) -> std::io::Result<()> {
    let path = config_folders()
        .into_iter()
        .next()
        .ok_or_else(|| std::io::Error::other("no config folder"))?
        .join(LIST);
    set_preferred_in(&path, id)
}

/// [`set_preferred`] in the list at `path`.
///
/// # Errors
/// When the list cannot be written.
pub fn set_preferred_in(path: &std::path::Path, id: &str) -> std::io::Result<()> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let mut lines: Vec<&str> = text
        .lines()
        .filter(|line| {
            let named = line.trim().trim_start_matches(['+', '-']);
            named.split_once(':').map_or(named, |(named, _)| named) != id
        })
        .collect();
    lines.insert(0, id);
    meridian_files::write_whole(
        path,
        (lines.join("\n") + "\n").as_bytes(),
        meridian_files::WriteOptions::DEFAULT_SYNCED,
    )
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path};

    use super::*;
    use crate::KeyFile;

    fn app(id: &str, text: &str) -> DesktopEntry {
        DesktopEntry::of(
            id,
            Path::new("/usr/share/applications").join(id).as_path(),
            KeyFile::parse(&format!(
                "[Desktop Entry]\nType=Application\nName={id}\n{text}"
            )),
        )
        .unwrap()
    }

    #[test]
    fn the_lists_then_the_fallbacks_choose_the_terminal() {
        let root = tempfile::tempdir().unwrap();
        let apps = [
            app("editor.desktop", "Exec=editor\nCategories=Utility;\n"),
            app(
                "one.desktop",
                "Exec=one\nCategories=System;TerminalEmulator;\n",
            ),
            app(
                "two.desktop",
                "Exec=two --x\nCategories=TerminalEmulator;\nX-TerminalArgExec=--\n",
            ),
        ];
        let (desktop, generic) = (root.path().join("a.list"), root.path().join("b.list"));
        fs::write(
            &desktop,
            "# mine\n-one.desktop\neditor.desktop\nmissing.desktop\n",
        )
        .unwrap();
        fs::write(&generic, "+one.desktop:new-window\ntwo.desktop\n").unwrap();
        let lists = [desktop.clone(), generic.clone()];
        assert_eq!(
            preferred_in(&lists, &apps, &[]).map(DesktopEntry::id),
            Some("two.desktop")
        );
        assert_eq!(
            preferred_in(&[generic], &apps, &[]).map(DesktopEntry::id),
            Some("one.desktop")
        );
        assert_eq!(
            preferred_in(&[], &apps, &["missing.desktop", "two.desktop"]).map(DesktopEntry::id),
            Some("two.desktop")
        );
        let command = ["top".to_owned()];
        assert_eq!(
            wrap(&apps[2], &command),
            Some(vec![
                "two".to_owned(),
                "--x".to_owned(),
                "--".to_owned(),
                "top".to_owned()
            ])
        );
        assert_eq!(
            wrap(&apps[1], &command),
            Some(vec!["one".to_owned(), "-e".to_owned(), "top".to_owned()])
        );

        set_preferred_in(&desktop, "one.desktop").unwrap();
        assert_eq!(
            fs::read_to_string(&desktop).unwrap(),
            "one.desktop\n# mine\neditor.desktop\nmissing.desktop\n"
        );
        assert_eq!(
            preferred_in(&[desktop], &apps, &[]).map(DesktopEntry::id),
            Some("one.desktop")
        );
    }
}
