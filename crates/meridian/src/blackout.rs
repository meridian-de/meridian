//! What captures show black while the display shows it: the lock screen,
//! Meridian's own password prompts, and the windows of apps a rule keeps
//! out of captures.

use smithay::{desktop::layer_map_for_output, output::Output, reexports::wayland_server::Client};

use crate::{
    settings::window_rule,
    state::{Shell, State},
    window::WindowId,
};

const PROMPTS: &[&str] = &["meridian-polkit-agent"];

/// Marks a layer surface of one of Meridian's prompts.
pub struct Prompt;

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

    /// Whether a capture of `output` has anything to show black.
    pub fn blacks_out(&self, output: &Output) -> bool {
        self.locked.is_some()
            || !self.kept_out().is_empty()
            || layer_map_for_output(output)
                .layers()
                .any(|layer| layer.user_data().get::<Prompt>().is_some())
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
