//! A window opened by a program run from a terminal takes the terminal's
//! place while the setting is on: its tile, or where it lies, the terminal
//! hidden until the window closes and gives the place back.

use std::{ffi::OsString, path::PathBuf};

use smithay::reexports::wayland_server::Resource;

use crate::{
    state::State,
    window::{Window, WindowId},
};

const ANCESTORS: usize = 32;

impl State {
    pub(crate) fn terminal_to_swallow(&self, id: WindowId) -> Option<WindowId> {
        let window = self.shell.window(id)?;
        if !self.shell.desktop.behaviour.swallow_terminals || window.parent().is_some() {
            return None;
        }
        let mut pid = parent_pid(self.client_pid(window)?)?;
        for _ in 0..ANCESTORS {
            if pid <= 1 {
                return None;
            }
            let theirs: Vec<&Window> = self
                .shell
                .windows
                .iter()
                .filter(|other| {
                    other.id != id
                        && other.parent().is_none()
                        && self.client_pid(other) == Some(pid)
                })
                .collect();
            if !theirs.is_empty() {
                let terminals: Vec<WindowId> = theirs
                    .into_iter()
                    .filter(|other| {
                        self.shell.shows(other)
                            && !other.fullscreen()
                            && self.is_terminal(&other.app_id())
                    })
                    .map(|other| other.id)
                    .collect();
                return match terminals[..] {
                    [only] => Some(only),
                    _ => self.focused().filter(|focused| terminals.contains(focused)),
                };
            }
            pid = parent_pid(pid)?;
        }
        None
    }

    pub(crate) fn swallow_terminal(&mut self, id: WindowId) {
        let Some(terminal) = self
            .shell
            .window_mut(id)
            .and_then(|window| window.in_place_of)
        else {
            return;
        };
        let place = self
            .shell
            .window(terminal)
            .filter(|terminal| terminal.mapped && !terminal.swallowed && self.shell.shows(terminal))
            .map(|terminal| {
                (
                    terminal.workspace,
                    terminal.location,
                    terminal.tile,
                    terminal.maximized(),
                    terminal.filling.clone(),
                )
            });
        let Some((workspace, location, tile, maximized, filling)) = place else {
            if let Some(window) = self.shell.window_mut(id) {
                window.in_place_of = None;
            }
            return;
        };
        if let Some(window) = self.shell.window_mut(terminal) {
            window.swallowed = true;
        }
        let Some(window) = self.shell.window_mut(id) else {
            return;
        };
        window.workspace = workspace;
        window.location = location;
        window.centred = None;
        match (tile, filling) {
            (Some(tile), Some(output)) => self.tile(id, &output, tile),
            (None, Some(output)) if maximized => self.maximize_on(id, &output),
            _ => {}
        }
    }

    pub(crate) fn give_terminal_back(&mut self, id: WindowId) -> Option<WindowId> {
        let window = self.shell.window_mut(id)?;
        let terminal = window.in_place_of.take()?;
        let (workspace, frame, fitted) = (window.workspace, window.frame(), window.fitted());
        let back = self
            .shell
            .window_mut(terminal)
            .filter(|terminal| terminal.swallowed)?;
        back.swallowed = false;
        back.workspace = workspace;
        if !fitted && !back.fitted() {
            back.location = frame.loc;
            if back.frame().size != frame.size {
                self.resize(terminal, frame.size);
            }
        }
        // In the window's place among the others too.
        let windows = &mut self.shell.windows;
        if let Some(from) = windows.iter().position(|window| window.id == terminal) {
            let back = windows.remove(from);
            let to = windows
                .iter()
                .position(|window| window.id == id)
                .unwrap_or(windows.len());
            windows.insert(to, back);
        }
        self.queue_frame();
        Some(terminal)
    }

    pub(crate) fn in_terminal_place(&self, id: WindowId) -> WindowId {
        let mut id = id;
        for _ in 0..self.shell.windows.len() {
            let standing_in = self
                .shell
                .window(id)
                .filter(|window| window.swallowed)
                .and_then(|_| {
                    self.shell
                        .windows
                        .iter()
                        .find(|window| window.in_place_of == Some(id))
                });
            match standing_in {
                Some(window) => id = window.id,
                None => break,
            }
        }
        id
    }

    fn client_pid(&self, window: &Window) -> Option<i32> {
        let client = window.wl_surface().client()?;
        Some(client.get_credentials(&self.display).ok()?.pid)
    }

    fn is_terminal(&self, app_id: &str) -> bool {
        if app_id.is_empty() || app_id.contains('/') {
            return false;
        }
        let name = format!("applications/{app_id}.desktop");
        let Some(path) = self
            .data_directories()
            .into_iter()
            .map(|directory| directory.join(&name))
            .find(|path| path.is_file())
        else {
            return false;
        };
        let entry = glib::KeyFile::new();
        entry
            .load_from_file(&path, glib::KeyFileFlags::NONE)
            .is_ok()
            && entry
                .string_list("Desktop Entry", "Categories")
                .is_ok_and(|categories| {
                    categories
                        .iter()
                        .any(|category| category == "TerminalEmulator")
                })
    }

    fn data_directories(&self) -> Vec<PathBuf> {
        let variable = |name: &str| {
            self.environment
                .iter()
                .rev()
                .find(|(set, _)| set == name)
                .map(|(_, value)| value.clone())
                .or_else(|| std::env::var_os(name))
                .filter(|value| !value.is_empty())
        };
        let home = variable("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| variable("HOME").map(|home| PathBuf::from(home).join(".local/share")));
        let system = variable("XDG_DATA_DIRS")
            .unwrap_or_else(|| OsString::from("/usr/local/share:/usr/share"));
        home.into_iter()
            .chain(std::env::split_paths(&system))
            .filter(|path| path.is_absolute())
            .collect()
    }
}

fn parent_pid(pid: i32) -> Option<i32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The program's name, in brackets, can hold anything but ends at the
    // last one.
    let (_, rest) = stat.rsplit_once(')')?;
    rest.split_whitespace().nth(1)?.parse().ok()
}
