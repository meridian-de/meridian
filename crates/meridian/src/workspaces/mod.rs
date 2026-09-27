//! Workspaces: sets of windows, one shown at a time on every output, and
//! slid between from left to right.

mod list;

use std::time::Instant;

use smithay::backend::input::InputTime;

use crate::{
    animation::Slide,
    settings::{WorkspaceCount, WorkspaceTarget},
    state::State,
    window::{Window, WindowId},
};

pub use self::list::WorkspaceList;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WorkspaceId(u64);

#[derive(Debug)]
pub struct Workspaces {
    order: Vec<WorkspaceId>,
    active: WorkspaceId,
    next: u64,
    /// The workspace sliding out while the active one slides in.
    pub leaving: Option<(WorkspaceId, Slide)>,
}

impl Default for Workspaces {
    fn default() -> Self {
        let first = WorkspaceId(0);
        Self {
            order: vec![first],
            active: first,
            next: 1,
            leaving: None,
        }
    }
}

impl Workspaces {
    pub fn active(&self) -> WorkspaceId {
        self.active
    }

    pub fn active_index(&self) -> usize {
        self.index_of(self.active).unwrap_or_default()
    }

    pub fn count(&self) -> usize {
        self.order.len()
    }

    pub fn index_of(&self, id: WorkspaceId) -> Option<usize> {
        self.order.iter().position(|&other| other == id)
    }

    pub fn ids(&self) -> &[WorkspaceId] {
        &self.order
    }

    /// Where a workspace is drawn across the layout at `now`: in place
    /// when active, and on its way while one slides out; none when hidden.
    pub fn offset(&self, id: WorkspaceId, now: Instant, width: f64) -> Option<f64> {
        let slide = self
            .leaving
            .map(|(leaving, slide)| (leaving, slide.offsets(now, width)));
        match slide {
            Some((leaving, (out, _))) if id == leaving => Some(out),
            Some((_, (_, coming))) if id == self.active => Some(coming),
            None if id == self.active => Some(0.0),
            _ => None,
        }
    }

    /// Where a window is drawn across the layout at `now`: as its
    /// workspace is, or in place on every one when it is sticky.
    pub fn window_offset(&self, window: &Window, now: Instant, width: f64) -> Option<f64> {
        if window.sticky {
            Some(0.0)
        } else {
            self.offset(window.workspace, now, width)
        }
    }

    /// Lets go of a slide that has played; whether one did.
    pub fn finish_slide(&mut self, now: Instant) -> bool {
        self.leaving.take_if(|(_, slide)| slide.done(now)).is_some()
    }

    fn activate(&mut self, index: usize, slide: Option<Slide>) {
        let Some(&id) = self.order.get(index) else {
            return;
        };
        let left = std::mem::replace(&mut self.active, id);
        self.leaving = slide.map(|slide| (left, slide));
    }

    fn add(&mut self) {
        self.order.push(WorkspaceId(self.next));
        self.next += 1;
    }

    /// Adds workspaces at the end until there are `count`.
    pub fn grow_to(&mut self, count: usize) {
        while self.order.len() < count {
            self.add();
        }
    }

    fn remove(&mut self, index: usize, into: WorkspaceId) -> (WorkspaceId, WorkspaceId) {
        let gone = self.order.remove(index);
        if self.active == gone {
            self.active = into;
        }
        self.leaving.take_if(|(leaving, _)| *leaving == gone);
        (gone, into)
    }

    /// Adds and takes away workspaces as `count` has it, given which have
    /// windows; each taken away, with the workspace its windows go to.
    pub fn tidy(
        &mut self,
        count: WorkspaceCount,
        occupied: impl Fn(WorkspaceId) -> bool,
    ) -> Vec<(WorkspaceId, WorkspaceId)> {
        let mut removed = Vec::new();
        if let WorkspaceCount::Fixed(wanted) = count {
            let wanted = wanted.max(1);
            while self.order.len() < wanted {
                self.add();
            }
            while self.order.len() > wanted {
                let last = self.order.len() - 1;
                removed.push(self.remove(last, self.order[last - 1]));
            }
            return removed;
        }
        let kept = |workspaces: &Self, index: usize| {
            let id = workspaces.order[index];
            id == workspaces.active || workspaces.leaving.is_some_and(|(leaving, _)| leaving == id)
        };
        // Empty ones before the last go once they are left.
        for index in (0..self.order.len() - 1).rev() {
            if !kept(self, index) && !occupied(self.order[index]) {
                removed.push(self.remove(index, self.active));
            }
        }
        if occupied(self.order[self.order.len() - 1]) {
            self.add();
        }
        // Only one empty one after the last with windows, unless it is shown.
        while self.order.len() > 1 {
            let last = self.order.len() - 1;
            if kept(self, last) || occupied(self.order[last]) || occupied(self.order[last - 1]) {
                break;
            }
            removed.push(self.remove(last, self.active));
        }
        removed
    }
}

impl State {
    pub(crate) fn tidy_workspaces(&mut self) {
        let windows = &self.shell.windows;
        let occupied = |id: WorkspaceId| {
            windows
                .iter()
                .any(|window| window.mapped && !window.sticky && window.workspace == id)
        };
        let removed = self
            .shell
            .workspaces
            .tidy(self.shell.desktop.workspaces, occupied);
        for (gone, into) in removed {
            for window in &mut self.shell.windows {
                if window.workspace == gone {
                    window.workspace = into;
                }
            }
        }
    }

    /// Shows the workspace at `index`, and gives the keyboard to the window
    /// used last there.
    pub fn switch_workspace(&mut self, index: usize) {
        self.show_workspace(index);
        self.focus(self.front());
    }

    fn show_workspace(&mut self, index: usize) {
        let workspaces = &self.shell.workspaces;
        let from = workspaces.active_index();
        if index == from || index >= workspaces.count() {
            return;
        }
        self.close_overview(None);
        let animations = self.shell.desktop.animations;
        let slide = animations
            .enabled
            .then(|| Slide::new(Instant::now(), animations.speed, index > from));
        self.activate_workspace(index, slide);
    }

    pub(crate) fn activate_workspace(&mut self, index: usize, slide: Option<Slide>) {
        self.shell.workspaces.activate(index, slide);
        self.tidy_workspaces();
        self.repoint(InputTime::now());
    }

    pub(crate) fn show_workspace_of(&mut self, id: WindowId) {
        let index = self
            .shell
            .window(id)
            .filter(|window| !window.sticky)
            .and_then(|window| self.shell.workspaces.index_of(window.workspace));
        if let Some(index) = index {
            self.show_workspace(index);
        }
    }

    /// Takes a window, and the dialogs it is the parent of, to the workspace
    /// at `index`, which is shown with the window focused.
    pub fn move_to_workspace(&mut self, id: WindowId, index: usize) {
        let Some(&target) = self.shell.workspaces.ids().get(index) else {
            return;
        };
        self.send_to_workspace(id, target);
        self.show_workspace(index);
        self.focus(Some(id));
        self.tidy_workspaces();
    }

    pub(crate) fn send_to_workspace(&mut self, id: WindowId, target: WorkspaceId) {
        let moving = self.family(id);
        for window in &mut self.shell.windows {
            if moving.contains(&window.id) {
                window.workspace = target;
            }
        }
    }

    pub(crate) fn workspace_shortcut(&mut self, target: WorkspaceTarget, moving: bool) {
        let workspaces = &self.shell.workspaces;
        let Some(index) = target.index(workspaces.active_index(), workspaces.count()) else {
            return;
        };
        match (moving, self.focused()) {
            (true, Some(id)) => self.move_to_workspace(id, index),
            (true, None) => {}
            (false, _) => self.switch_workspace(index),
        }
    }

    /// The number of a window's workspace, counted from 1.
    pub fn workspace_number(&self, window: &Window) -> usize {
        self.shell
            .workspaces
            .index_of(window.workspace)
            .map_or(0, |index| index + 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tidy(workspaces: &mut Workspaces, occupied: &[usize]) {
        let ids: Vec<WorkspaceId> = occupied
            .iter()
            .map(|&index| workspaces.order[index])
            .collect();
        workspaces.tidy(WorkspaceCount::Dynamic, |id| ids.contains(&id));
    }

    #[test]
    fn an_empty_one_waits_after_those_with_windows() {
        let mut workspaces = Workspaces::default();
        tidy(&mut workspaces, &[]);
        assert_eq!(workspaces.count(), 1);
        tidy(&mut workspaces, &[0]);
        assert_eq!(workspaces.count(), 2);
    }

    #[test]
    fn an_empty_one_goes_once_it_is_left_not_before() {
        let mut workspaces = Workspaces::default();
        tidy(&mut workspaces, &[0]);
        tidy(&mut workspaces, &[0]);
        workspaces.activate(1, None);
        tidy(&mut workspaces, &[0, 1]);
        assert_eq!(workspaces.count(), 3);
        // Its window gone, the shown one stays.
        tidy(&mut workspaces, &[0]);
        assert_eq!((workspaces.count(), workspaces.active_index()), (2, 1));
        workspaces.activate(0, None);
        tidy(&mut workspaces, &[0]);
        assert_eq!((workspaces.count(), workspaces.active_index()), (2, 0));
    }

    #[test]
    fn fixed_ones_take_the_windows_of_those_taken_away() {
        let mut workspaces = Workspaces::default();
        workspaces.tidy(WorkspaceCount::Fixed(3), |_| false);
        assert_eq!(workspaces.count(), 3);
        workspaces.activate(2, None);
        let removed = workspaces.tidy(WorkspaceCount::Fixed(2), |_| true);
        assert_eq!(removed.len(), 1);
        assert_eq!(removed[0].1, workspaces.order[1]);
        assert_eq!(workspaces.active_index(), 1);
    }

    #[test]
    fn only_the_shown_one_and_the_one_leaving_are_drawn() {
        let mut workspaces = Workspaces::default();
        workspaces.tidy(WorkspaceCount::Fixed(3), |_| false);
        let now = Instant::now();
        workspaces.activate(1, Some(Slide::new(now, 1.0, true)));
        let [first, second, third] = workspaces.order[..] else {
            unreachable!()
        };
        assert_eq!(workspaces.offset(first, now, 100.0), Some(0.0));
        assert_eq!(workspaces.offset(second, now, 100.0), Some(100.0));
        assert_eq!(workspaces.offset(third, now, 100.0), None);
    }
}
