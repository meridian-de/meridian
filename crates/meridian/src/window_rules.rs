//! Window rules, applied as a window opens: the size it is first asked to
//! take and whether maximized, then, as it maps, its workspace, place, and
//! how it is kept; and to the windows open when the rules change.

use smithay::{
    reexports::wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode as DecorationMode,
    utils::{Logical, Point, Size},
};

use crate::{
    layers::usable_area,
    settings::{WindowRule, WorkspaceCount},
    state::State,
    window::{WindowId, center},
    workspaces::WorkspaceId,
};

impl State {
    fn rule_of(&self, id: WindowId) -> Option<WindowRule> {
        let window = self.shell.window(id)?;
        crate::settings::window_rule(
            &self.shell.desktop.window_rules,
            &window.app_id(),
            &window.title(),
            &window.tag(),
        )
    }

    pub(crate) fn opening_size(&self, id: WindowId) -> Option<Size<i32, Logical>> {
        let size = self
            .rule_of(id)
            .and_then(|rule| rule.size)
            .map(Size::from)
            .or_else(|| self.last_size(id))?;
        Some(self.shell.window(id)?.within_limits(size))
    }

    /// Frames a window as its client asked, unless a rule says whether it
    /// has a titlebar: then Meridian frames it either way, and the client is
    /// told to draw no frame of its own. Also before the first configure,
    /// the app and title known by then, so a client that never asks about
    /// its decorations is framed as the rule says too.
    pub(crate) fn apply_titlebar_rule(&mut self, id: WindowId) {
        let rule = self.rule_of(id);
        let titlebar = rule.as_ref().and_then(|rule| rule.titlebar);
        let Some(window) = self.shell.window_mut(id) else {
            return;
        };
        window.shadow = rule.and_then(|rule| rule.shadow);
        window.decorated = titlebar.is_some() || window.wants_frame;
        window.titlebar_off = titlebar == Some(false);
        let mode = if window.decorated {
            DecorationMode::ServerSide
        } else {
            DecorationMode::ClientSide
        };
        let toplevel = window.toplevel().clone();
        let fitted = window.fitted();
        toplevel.with_pending_state(|state| state.decoration_mode = Some(mode));
        match fitted {
            // What the client is asked to fill gains or loses the titlebar.
            true => self.refit(id),
            false if toplevel.is_initial_configure_sent() => {
                toplevel.send_pending_configure();
            }
            false => {}
        }
    }

    fn rule_workspace(&mut self, id: WindowId, number: usize) -> Option<WorkspaceId> {
        let output = self.row_of_window(id)?.output.clone();
        // Dynamic ones are there to be gone to; those left empty on the way
        // go again as they tidy up.
        if self.shell.desktop.workspaces == WorkspaceCount::Dynamic {
            self.shell.workspaces.grow_to(&output, number);
        }
        let ids = self.shell.workspaces.row(&output)?.ids();
        ids.get(number - 1).or(ids.last()).copied()
    }

    pub(crate) fn apply_window_rule(&mut self, id: WindowId) {
        let Some(rule) = self.rule_of(id) else {
            return;
        };
        let workspace = rule
            .workspace
            .and_then(|number| self.rule_workspace(id, number));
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
            let at = area.loc + Point::from((x, y));
            // Filled, it goes there once put back.
            match (window.fitted(), &mut window.floating) {
                (false, _) => window.location = at,
                (true, Some(floating)) => floating.loc = at,
                (true, None) => {}
            }
        }
        window.above |= rule.above;
        window.sticky |= rule.sticky;
        if let Some(opacity) = rule.opacity {
            window.opacity = opacity as f32;
        }
        if rule.above {
            self.keep_above_on_top();
        }
    }

    pub(crate) fn ruled_position(&self, id: WindowId) -> Option<Point<i32, Logical>> {
        self.rule_of(id)?.position.map(Point::from)
    }

    pub(crate) fn ruled_maximized(&self, id: WindowId) -> bool {
        self.rule_of(id).is_some_and(|rule| rule.maximized)
    }

    /// Brings the windows open in line with rules that changed, in what the
    /// rules say of each differently than before; what the user changed of
    /// a window since it opened stays otherwise.
    pub(crate) fn follow_window_rules(&mut self, before: &[WindowRule]) {
        let placed: Vec<WindowId> = self
            .shell
            .windows
            .iter()
            .filter(|window| window.placed)
            .map(|window| window.id)
            .collect();
        for id in placed {
            let Some(window) = self.shell.window(id) else {
                continue;
            };
            let dialog = window.parent().is_some();
            let was = crate::settings::window_rule(
                before,
                &window.app_id(),
                &window.title(),
                &window.tag(),
            )
            .unwrap_or_default();
            let rule = self.rule_of(id).unwrap_or_default();
            if rule.titlebar != was.titlebar {
                self.apply_titlebar_rule(id);
            }
            if rule.shadow != was.shadow
                && let Some(window) = self.shell.window_mut(id)
            {
                window.shadow = rule.shadow;
            }
            // Dialogs go with their parents, as they open.
            if !dialog {
                self.follow_rule(id, &was, &rule);
            }
        }
    }

    fn follow_rule(&mut self, id: WindowId, was: &WindowRule, rule: &WindowRule) {
        if rule.workspace != was.workspace
            && let Some(workspace) = rule
                .workspace
                .and_then(|number| self.rule_workspace(id, number))
        {
            self.send_to_workspace(id, workspace);
            if self.focused() == Some(id) {
                self.focus_front();
            }
            self.tidy_workspaces();
        }
        if rule.maximized != was.maximized {
            self.set_maximized(id, rule.maximized);
        }
        let Some(window) = self.shell.window(id) else {
            return;
        };
        let fitted = window.fitted();
        let titlebar = window.titlebar_height();
        let area = self
            .output_at(center(window.frame()))
            .map(|output| usable_area(&output));
        if !fitted
            && rule.size != was.size
            && let Some((width, height)) = rule.size
        {
            self.resize(id, Size::from((width, height + titlebar)));
        }
        let Some(window) = self.shell.window_mut(id) else {
            return;
        };
        if !fitted
            && rule.position != was.position
            && let (Some((x, y)), Some(area)) = (rule.position, area)
        {
            window.location = area.loc + Point::from((x, y));
        }
        if rule.sticky != was.sticky {
            window.sticky = rule.sticky;
        }
        if rule.opacity != was.opacity {
            window.opacity = rule.opacity.unwrap_or(1.0) as f32;
        }
        if rule.above != was.above {
            window.above = rule.above;
            self.keep_above_on_top();
        }
    }
}
