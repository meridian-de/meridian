//! Window rules, applied as a window opens: the size it is first asked to
//! take, then, as it maps, its workspace, place, and how it is kept.

use smithay::utils::{Logical, Point, Size};

use crate::{
    layers::usable_area,
    settings::{WindowRule, WorkspaceCount},
    state::State,
    window::WindowId,
};

impl State {
    fn rule_of(&self, id: WindowId) -> Option<WindowRule> {
        let window = self.shell.window(id)?;
        crate::settings::window_rule(
            &self.shell.desktop.window_rules,
            &window.app_id(),
            &window.title(),
        )
    }

    pub(crate) fn opening_size(&self, id: WindowId) -> Option<Size<i32, Logical>> {
        self.rule_of(id)
            .and_then(|rule| rule.size)
            .map(Size::from)
            .or_else(|| self.last_size(id))
    }

    pub(crate) fn apply_window_rule(&mut self, id: WindowId) {
        let Some(rule) = self.rule_of(id) else {
            return;
        };
        let workspace = rule.workspace.and_then(|number| {
            // Dynamic ones are there to be gone to; those left empty on the
            // way go again as they tidy up.
            if self.shell.desktop.workspaces == WorkspaceCount::Dynamic {
                self.shell.workspaces.grow_to(number);
            }
            let ids = self.shell.workspaces.ids();
            ids.get(number - 1).or(ids.last()).copied()
        });
        let area = self
            .output_at(self.shell.pointer)
            .map(|output| usable_area(&output));
        let Some(window) = self.shell.window_mut(id) else {
            return;
        };
        if let Some(workspace) = workspace {
            window.workspace = workspace;
        }
        if let (Some((x, y)), Some(area)) = (rule.position, area) {
            window.location = area.loc + Point::from((x, y));
        }
        window.above |= rule.above;
        window.sticky |= rule.sticky;
        if let Some(opacity) = rule.opacity {
            window.opacity = opacity as f32;
        }
        if rule.above {
            self.keep_above_on_top();
        }
        if rule.maximized {
            self.set_maximized(id, true);
        }
    }
}
