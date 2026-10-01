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
        std::fs::read_link(format!("/proc/{}/exe", credentials.pid))
            .ok()
            .and_then(|exe| exe.file_name()?.to_str().map(str::to_owned))
            .is_some_and(|program| PROMPTS.contains(&program.as_str()))
    }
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
