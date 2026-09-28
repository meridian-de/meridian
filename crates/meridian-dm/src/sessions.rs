//! The desktops a session can be, as display managers find them: the
//! desktop files in `wayland-sessions` under the data directories.

use std::{
    fs,
    path::{Path, PathBuf},
};

use crate::protocol::Session;

/// A desktop to start a session as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Desktop {
    pub id: String,
    pub name: String,
    /// The command line that starts it.
    pub exec: String,
    /// What `XDG_CURRENT_DESKTOP` names it, when it says.
    pub desktop_names: Option<String>,
}

impl Desktop {
    pub fn session(&self) -> Session {
        Session {
            id: self.id.clone(),
            name: self.name.clone(),
        }
    }
}

/// The `wayland-sessions` directories under `data_dirs`, first wins.
pub fn directories(data_dirs: &str) -> Vec<PathBuf> {
    data_dirs
        .split(':')
        .filter(|dir| !dir.is_empty())
        .map(|dir| Path::new(dir).join("wayland-sessions"))
        .collect()
}

/// The desktops in `directories`, by name; a file in an earlier directory
/// hides one of the same name in a later one. `installed` says whether a
/// program named by `TryExec` is there.
pub fn find(directories: &[PathBuf], installed: impl Fn(&str) -> bool) -> Vec<Desktop> {
    let mut seen = Vec::new();
    let mut found = Vec::new();
    for directory in directories {
        let Ok(entries) = fs::read_dir(directory) else {
            continue;
        };
        let mut files: Vec<PathBuf> = entries
            .filter_map(|entry| Some(entry.ok()?.path()))
            .filter(|path| {
                path.extension()
                    .is_some_and(|extension| extension == "desktop")
            })
            .collect();
        files.sort();
        for file in files {
            let Some(id) = file.file_stem().and_then(|stem| stem.to_str()) else {
                continue;
            };
            if seen.iter().any(|seen| seen == id) {
                continue;
            }
            seen.push(id.to_owned());
            let Ok(text) = fs::read_to_string(&file) else {
                continue;
            };
            if let Some(desktop) = parse(id, &text, &installed) {
                found.push(desktop);
            }
        }
    }
    found.sort_by_key(|desktop| desktop.name.to_lowercase());
    found
}

fn parse(id: &str, text: &str, installed: &impl Fn(&str) -> bool) -> Option<Desktop> {
    let mut in_entry = false;
    let (mut name, mut exec, mut try_exec, mut desktop_names) = (None, None, None, None);
    let mut hidden = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        let Some((key, value)) = line.split_once('=').filter(|_| in_entry) else {
            continue;
        };
        let value = value.trim().to_owned();
        match key.trim() {
            "Name" => name = Some(value),
            "Exec" => exec = Some(value),
            "TryExec" => try_exec = Some(value),
            "DesktopNames" => desktop_names = Some(value.trim_end_matches(';').to_owned()),
            "Hidden" | "NoDisplay" => hidden |= value == "true",
            _ => {}
        }
    }
    if hidden || try_exec.is_some_and(|program| !installed(&program)) {
        return None;
    }
    Some(Desktop {
        id: id.to_owned(),
        name: name?,
        exec: exec.filter(|exec| !exec.is_empty())?,
        desktop_names,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(directory: &Path, name: &str, text: &str) {
        fs::create_dir_all(directory).unwrap();
        fs::write(directory.join(name), text).unwrap();
    }

    #[test]
    fn desktops_are_found_by_name_the_first_directory_winning() {
        let root = tempfile::tempdir().unwrap();
        let (local, system) = (root.path().join("local"), root.path().join("system"));
        write(
            &system,
            "meridian.desktop",
            "[Desktop Entry]\nName=Meridian\nExec=meridian --session\nDesktopNames=meridian;\n",
        );
        write(
            &local,
            "meridian.desktop",
            "[Desktop Entry]\nName=Meridian (local)\nExec=/opt/meridian --session\n",
        );
        write(
            &system,
            "another.desktop",
            "[Desktop Entry]\nName=another\nExec=another\n[Desktop Action x]\nName=Not this\n",
        );
        write(
            &system,
            "notes.txt",
            "[Desktop Entry]\nName=Not one\nExec=x\n",
        );
        let found = find(&[local, system], |_| true);
        assert_eq!(
            found,
            [
                Desktop {
                    id: "another".to_owned(),
                    name: "another".to_owned(),
                    exec: "another".to_owned(),
                    desktop_names: None,
                },
                Desktop {
                    id: "meridian".to_owned(),
                    name: "Meridian (local)".to_owned(),
                    exec: "/opt/meridian --session".to_owned(),
                    desktop_names: None,
                },
            ]
        );
    }

    #[test]
    fn hidden_desktops_and_those_not_installed_are_left_out() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("wayland-sessions");
        write(
            &directory,
            "gone.desktop",
            "[Desktop Entry]\nName=Gone\nExec=gone\nHidden=true\n",
        );
        write(
            &directory,
            "missing.desktop",
            "[Desktop Entry]\nName=Missing\nExec=missing\nTryExec=missing\n",
        );
        write(
            &directory,
            "broken.desktop",
            "[Desktop Entry]\nName=Broken\n",
        );
        write(
            &directory,
            "here.desktop",
            "[Desktop Entry]\nName=Here\nExec=here\nTryExec=here\n",
        );
        let found = find(&[directory], |program| program == "here");
        let ids: Vec<&str> = found.iter().map(|desktop| desktop.id.as_str()).collect();
        assert_eq!(ids, ["here"]);
    }

    #[test]
    fn the_data_directories_each_have_theirs() {
        assert_eq!(
            directories("/usr/local/share:/usr/share:"),
            [
                PathBuf::from("/usr/local/share/wayland-sessions"),
                PathBuf::from("/usr/share/wayland-sessions"),
            ]
        );
    }
}
