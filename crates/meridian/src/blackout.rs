//! What captures show black while the display shows it: the lock screen,
//! Meridian's own password prompts, and the windows of apps a rule keeps
//! out of captures.

use wayland_server::Client;

use crate::{
    layers::{LayerSurface, map_of},
    outputs::Output,
    settings::window_rule,
    state::{Shell, State},
    window::WindowId,
};

const PROMPTS: &[&str] = &["meridian-polkit-agent"];

impl State {
    pub(crate) fn is_prompt(&self, client: &Client) -> bool {
        let Ok(credentials) = client.get_credentials(&self.display) else {
            return false;
        };
        program(credentials.pid).is_some_and(|program| is_prompt_program(&program))
    }
}

pub(crate) fn program(pid: i32) -> Option<String> {
    std::fs::read_link(format!("/proc/{pid}/exe"))
        .ok()
        .and_then(|exe| exe.file_name()?.to_str().map(str::to_owned))
        .or_else(|| {
            std::fs::read_to_string(format!("/proc/{pid}/comm"))
                .ok()
                .map(|name| name.trim_end().to_owned())
        })
}

fn is_prompt_program(program: &str) -> bool {
    PROMPTS
        .iter()
        .any(|prompt| program == *prompt || prompt.get(..15) == Some(program))
}

impl Shell {
    /// The windows captures show black.
    pub fn kept_out(&self) -> Vec<WindowId> {
        self.windows
            .iter()
            .filter(|window| {
                window.prompt
                    || window_rule(
                        &self.desktop.window_rules,
                        &window.app_id(),
                        &window.title(),
                        &window.tag(),
                    )
                    .is_some_and(|rule| rule.hidden_from_captures)
            })
            .map(|window| window.id)
            .collect()
    }

    /// Whether what takes the frames of `output` is held back from them for what
    /// they would show. A stream goes on: it is the user at their own PC, who
    /// gave the password. Other captures of its display are like any other.
    pub fn holds_frames_back(&self, output: &Output) -> bool {
        self.stream_display.as_ref() != Some(output) && self.blacks_out(output)
    }

    /// Whether a capture of `output` has anything to show black.
    pub fn blacks_out(&self, output: &Output) -> bool {
        self.locked.is_some()
            || !self.kept_out().is_empty()
            || map_of(output).layers().any(LayerSurface::prompt)
    }
}

#[cfg(test)]
mod tests {
    use super::is_prompt_program;

    #[test]
    fn a_prompt_is_known_by_its_whole_name_or_the_kernel_s_cut() {
        assert!(is_prompt_program("meridian-polkit-agent"));
        assert!(is_prompt_program("meridian-polkit"));
        assert!(!is_prompt_program("meridian-polki"));
        assert!(!is_prompt_program("meridian-shell"));
    }
}
