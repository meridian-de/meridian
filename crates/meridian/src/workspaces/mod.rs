//! Workspaces: sets of windows, each display with a row of its own, one of
//! them shown at a time, slid between from left to right. A window is on
//! the display its workspace is on, and the rows change apart: showing a
//! workspace on one display leaves the others as they are.

mod list;

use std::time::Instant;

use smithay::{backend::input::InputTime, output::Output};

use crate::{
    animation::{Animated, Slide, Spring},
    outputs::carried,
    settings::{WorkspaceCount, WorkspaceTarget},
    shell::output_area,
    state::State,
    window::{Window, WindowId, center},
};

pub use self::list::WorkspaceList;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WorkspaceId(u64);

/// The workspaces of one display.
#[derive(Debug)]
pub struct Row {
    /// The name of the output, or of the one it was on last while no
    /// display is on.
    pub output: String,
    order: Vec<WorkspaceId>,
    active: WorkspaceId,
    leaving: Option<(WorkspaceId, Slide)>,
    drag: Option<Drag>,
}

#[derive(Debug, Clone, Copy)]
struct Drag {
    position: f64,
    settle: Option<Animated>,
    reduced: bool,
}

impl Row {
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

    fn offset(&self, id: WorkspaceId, now: Instant, width: f64) -> Option<f64> {
        if let Some((position, reduced)) = self.dragged(now) {
            let away = self.index_of(id)? as f64 - position;
            return (away.abs() < 1.0).then_some(if reduced { 0.0 } else { away * width });
        }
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

    fn opacity(&self, id: WorkspaceId, now: Instant) -> f32 {
        if let Some((position, true)) = self.dragged(now) {
            let away = self
                .index_of(id)
                .map_or(1.0, |index| index as f64 - position);
            return (1.0 - away.abs()).clamp(0.0, 1.0) as f32;
        }
        match self.leaving {
            Some((leaving, slide)) if id == leaving => slide.opacities(now).0,
            Some((_, slide)) if id == self.active => slide.opacities(now).1,
            _ => 1.0,
        }
    }

    fn dragged(&self, now: Instant) -> Option<(f64, bool)> {
        let drag = self.drag?;
        Some((
            drag.settle.map_or(drag.position, |ramp| ramp.value(now)),
            drag.reduced,
        ))
    }

    /// Fingers take the row to `position`, a place in it.
    pub fn hold(&mut self, position: f64, reduced: bool) {
        self.drag = Some(Drag {
            position,
            settle: None,
            reduced,
        });
    }

    /// Where the row is while fingers hold it or it settles.
    pub fn position(&self, now: Instant) -> Option<f64> {
        self.dragged(now).map(|(position, _)| position)
    }

    /// Fingers let go of the row: the workspace at `index` becomes the one
    /// shown, the row settling on it over `speed` times the usual time.
    pub fn let_go(&mut self, index: usize, now: Instant, speed: f64) {
        let Some(drag) = self.drag else {
            return;
        };
        let from = drag.settle.map_or(drag.position, |ramp| ramp.value(now));
        self.activate(index, None);
        self.drag = Some(Drag {
            settle: Some(Animated::at(from).toward(
                index as f64,
                Spring::SMOOTH.at_speed(speed),
                now,
            )),
            ..drag
        });
    }

    fn activate(&mut self, index: usize, slide: Option<Slide>) {
        let Some(&id) = self.order.get(index) else {
            return;
        };
        let left = std::mem::replace(&mut self.active, id);
        self.leaving = slide.map(|slide| (left, slide));
        self.drag = None;
    }

    fn add(&mut self, next: &mut u64) {
        self.order.push(WorkspaceId(*next));
        *next += 1;
    }

    fn remove(&mut self, index: usize, into: WorkspaceId) -> (WorkspaceId, WorkspaceId) {
        let gone = self.order.remove(index);
        if self.active == gone {
            self.active = into;
        }
        self.leaving.take_if(|(leaving, _)| *leaving == gone);
        (gone, into)
    }

    fn tidy(
        &mut self,
        next: &mut u64,
        count: WorkspaceCount,
        occupied: &impl Fn(WorkspaceId) -> bool,
    ) -> Vec<(WorkspaceId, WorkspaceId)> {
        let mut removed = Vec::new();
        if let WorkspaceCount::Fixed(wanted) = count {
            let wanted = wanted.max(1);
            while self.order.len() < wanted {
                self.add(next);
            }
            while self.order.len() > wanted {
                let last = self.order.len() - 1;
                removed.push(self.remove(last, self.order[last - 1]));
            }
            return removed;
        }
        let kept = |row: &Self, index: usize| {
            let id = row.order[index];
            id == row.active || row.leaving.is_some_and(|(leaving, _)| leaving == id)
        };
        // Empty ones before the last go once they are left.
        for index in (0..self.order.len() - 1).rev() {
            if !kept(self, index) && !occupied(self.order[index]) {
                removed.push(self.remove(index, self.active));
            }
        }
        if occupied(self.order[self.order.len() - 1]) {
            self.add(next);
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

#[derive(Debug)]
pub struct Workspaces {
    rows: Vec<Row>,
    next: u64,
}

impl Default for Workspaces {
    /// One row, for the first display to come, so that windows have a
    /// workspace before there is one.
    fn default() -> Self {
        let first = WorkspaceId(0);
        Self {
            rows: vec![Row {
                output: String::new(),
                order: vec![first],
                active: first,
                leaving: None,
                drag: None,
            }],
            next: 1,
        }
    }
}

impl Workspaces {
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// The row of the display named `output`.
    pub fn row(&self, output: &str) -> Option<&Row> {
        self.rows.iter().find(|row| row.output == output)
    }

    pub fn row_mut(&mut self, output: &str) -> Option<&mut Row> {
        self.rows.iter_mut().find(|row| row.output == output)
    }

    /// The row a workspace is in.
    pub fn row_of(&self, id: WorkspaceId) -> Option<&Row> {
        self.rows.iter().find(|row| row.order.contains(&id))
    }

    fn row_of_mut(&mut self, id: WorkspaceId) -> Option<&mut Row> {
        self.rows.iter_mut().find(|row| row.order.contains(&id))
    }

    /// The name of the display a workspace is on.
    pub fn output_of(&self, id: WorkspaceId) -> Option<&str> {
        self.row_of(id).map(|row| row.output.as_str())
    }

    /// Whether a workspace is the one its display shows.
    pub fn is_active(&self, id: WorkspaceId) -> bool {
        self.row_of(id).is_some_and(|row| row.active == id)
    }

    /// Whether a window is on a workspace: its own, or any on its display
    /// when it is sticky.
    pub fn holds(&self, window: &Window, id: WorkspaceId) -> bool {
        window.workspace == id
            || (window.sticky
                && self
                    .row_of(id)
                    .is_some_and(|row| row.order.contains(&window.workspace)))
    }

    /// Whether a window's workspace is shown, or it is sticky.
    pub fn shows(&self, window: &Window) -> bool {
        window.sticky || self.is_active(window.workspace)
    }

    /// Where a window is drawn across `output` at `now`: as its workspace
    /// is, or in place on every one when it is sticky. A workspace slides
    /// across its own display only.
    pub fn window_offset(&self, window: &Window, output: &Output, now: Instant) -> Option<f64> {
        if window.sticky {
            return Some(0.0);
        }
        let row = self.row_of(window.workspace)?;
        let width = f64::from(output_area(output).size.w);
        row.offset(window.workspace, now, width)
            .filter(|&offset| offset == 0.0 || row.output == output.name())
    }

    /// How opaque a window is drawn at `now`, as its workspace fades in or
    /// out.
    pub fn window_opacity(&self, window: &Window, now: Instant) -> f32 {
        if window.sticky {
            return 1.0;
        }
        self.row_of(window.workspace)
            .map_or(1.0, |row| row.opacity(window.workspace, now))
    }

    pub fn sliding(&self) -> bool {
        self.rows
            .iter()
            .any(|row| row.leaving.is_some() || row.drag.is_some())
    }

    /// Lets go of the slides that have played; whether one did.
    pub fn finish_slides(&mut self, now: Instant) -> bool {
        let mut finished = false;
        for row in &mut self.rows {
            finished |= row.leaving.take_if(|(_, slide)| slide.done(now)).is_some();
            finished |= row
                .drag
                .take_if(|drag| drag.settle.is_some_and(|ramp| ramp.done(now)))
                .is_some();
        }
        finished
    }

    fn activate(&mut self, id: WorkspaceId, slide: Option<Slide>) {
        if let Some(row) = self.row_of_mut(id)
            && let Some(index) = row.index_of(id)
        {
            row.activate(index, slide);
        }
    }

    /// Adds workspaces at the end of a display's row until there are
    /// `count`.
    pub fn grow_to(&mut self, output: &str, count: usize) {
        let Self { rows, next } = self;
        if let Some(row) = rows.iter_mut().find(|row| row.output == output) {
            while row.order.len() < count {
                row.add(next);
            }
        }
    }

    /// Keeps every row as `count` has it, given which workspaces have
    /// windows; each taken away, with the workspace its windows go to.
    pub fn tidy(
        &mut self,
        count: WorkspaceCount,
        occupied: impl Fn(WorkspaceId) -> bool,
    ) -> Vec<(WorkspaceId, WorkspaceId)> {
        let Self { rows, next } = self;
        rows.iter_mut()
            .flat_map(|row| row.tidy(next, count, &occupied))
            .collect()
    }

    fn attach(&mut self, output: &str, outputs: &[String]) {
        if self.row(output).is_some() {
            return;
        }
        if let Some(row) = self
            .rows
            .iter_mut()
            .find(|row| !outputs.contains(&row.output))
        {
            output.clone_into(&mut row.output);
            return;
        }
        let id = WorkspaceId(self.next);
        self.next += 1;
        self.rows.push(Row {
            output: output.to_owned(),
            order: vec![id],
            active: id,
            leaving: None,
            drag: None,
        });
    }

    fn detach(&mut self, output: &str, into: Option<&str>) -> Vec<(WorkspaceId, WorkspaceId)> {
        let Some(into) = into.filter(|&into| into != output && self.row(into).is_some()) else {
            return Vec::new();
        };
        let Some(index) = self.rows.iter().position(|row| row.output == output) else {
            return Vec::new();
        };
        let gone = self.rows.remove(index);
        self.grow_to(into, gone.order.len());
        let Some(row) = self.row(into) else {
            return Vec::new();
        };
        gone.order
            .iter()
            .copied()
            .zip(row.order.iter().copied())
            .collect()
    }
}

impl State {
    pub(crate) fn current_output(&self) -> Option<Output> {
        self.output_at(self.shell.pointer)
            .or_else(|| self.panel_output())
    }

    pub(crate) fn current_row(&self) -> Option<&Row> {
        let output = self.current_output()?;
        self.shell.workspaces.row(&output.name())
    }

    pub(crate) fn current_workspace(&self) -> WorkspaceId {
        self.current_row()
            .or_else(|| self.shell.workspaces.rows().first())
            .map_or(WorkspaceId(0), Row::active)
    }

    pub(crate) fn row_of_window(&self, id: WindowId) -> Option<&Row> {
        let window = self.shell.window(id)?;
        self.shell.workspaces.row_of(window.workspace)
    }

    pub(crate) fn workspaces_attach(&mut self, output: &Output) {
        let outputs: Vec<String> = self.shell.outputs.iter().map(Output::name).collect();
        self.shell.workspaces.attach(&output.name(), &outputs);
        self.tidy_workspaces();
    }

    pub(crate) fn workspaces_detach(&mut self, output: &Output) {
        let into = self.shell.outputs.first().map(Output::name);
        let merged = self
            .shell
            .workspaces
            .detach(&output.name(), into.as_deref());
        for window in &mut self.shell.windows {
            if let Some(&(_, into)) = merged.iter().find(|(gone, _)| *gone == window.workspace) {
                window.workspace = into;
            }
        }
        self.tidy_workspaces();
    }

    pub(crate) fn tidy_workspaces(&mut self) {
        self.end_show_desktop_elsewhere();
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
        self.overview_sync();
    }

    /// Shows the workspace at `index` of the display the pointer is on,
    /// and gives the keyboard to the window used last there.
    pub fn switch_workspace(&mut self, index: usize) {
        let Some(&id) = self.current_row().and_then(|row| row.ids().get(index)) else {
            return;
        };
        if self.overview_active() && !self.shell.workspaces.is_active(id) {
            self.overview_workspace(id);
        } else {
            self.switch_to_workspace(id);
        }
    }

    pub(crate) fn switch_to_workspace(&mut self, id: WorkspaceId) {
        self.show_workspace(id);
        let output = self.shell.workspaces.output_of(id).map(str::to_owned);
        self.focus(output.and_then(|output| self.front_on(&output)));
    }

    fn show_workspace(&mut self, id: WorkspaceId) {
        let Some(row) = self.shell.workspaces.row_of(id) else {
            return;
        };
        let (from, index) = (row.active_index(), row.index_of(id).unwrap_or_default());
        if id == row.active() {
            return;
        }
        self.close_overview(None);
        let animations = self.shell.desktop.animations;
        let slide = animations.enabled.then(|| {
            Slide::new(Instant::now(), animations.speed, index > from).calmed(animations.reduced)
        });
        self.activate_workspace(id, slide);
    }

    pub(crate) fn activate_workspace(&mut self, id: WorkspaceId, slide: Option<Slide>) {
        self.shell.workspaces.activate(id, slide);
        self.tidy_workspaces();
        self.repoint(InputTime::now());
    }

    pub(crate) fn show_workspace_of(&mut self, id: WindowId) {
        let workspace = self
            .shell
            .window(id)
            .filter(|window| !window.sticky)
            .map(|window| window.workspace);
        if let Some(workspace) = workspace {
            self.show_workspace(workspace);
        }
    }

    /// Takes a window, and the dialogs it is the parent of, to the workspace
    /// at `index` of its display, which is shown with the window focused.
    pub fn move_to_workspace(&mut self, id: WindowId, index: usize) {
        let Some(&target) = self.row_of_window(id).and_then(|row| row.ids().get(index)) else {
            return;
        };
        self.send_to_workspace(id, target);
        self.show_workspace(target);
        self.focus(Some(id));
        self.tidy_workspaces();
    }

    pub(crate) fn send_to_workspace(&mut self, id: WindowId, target: WorkspaceId) {
        let from = self
            .row_of_window(id)
            .map(|row| row.output.clone())
            .and_then(|name| self.output_named(&name));
        let to = self
            .shell
            .workspaces
            .output_of(target)
            .and_then(|name| self.output_named(name));
        let moving = self.family(id);
        for window in &mut self.shell.windows {
            if moving.contains(&window.id) {
                window.workspace = target;
            }
        }
        if let (Some(from), Some(to)) = (from, to)
            && from != to
        {
            for id in moving {
                self.move_between_outputs(id, &from, &to);
            }
        }
    }

    fn move_between_outputs(&mut self, id: WindowId, from: &Output, to: &Output) {
        let (from, area) = (output_area(from), output_area(to));
        let filling = {
            let Some(window) = self.shell.window_mut(id) else {
                return;
            };
            let frame = window.frame();
            window.location = carried(frame.loc, frame.size, from, area);
            if let Some(restore) = &mut window.restore {
                restore.loc = carried(restore.loc, restore.size, from, area);
            }
            if window.filling.is_some() {
                window.filling = Some(to.clone());
            }
            window.filling.is_some()
        };
        if filling {
            self.refit(id, to);
        }
    }

    pub(crate) fn follow_display(&mut self, id: WindowId) {
        let Some(window) = self.shell.window(id) else {
            return;
        };
        let Some(output) = window
            .filling
            .clone()
            .or_else(|| self.output_at(center(window.frame())))
        else {
            return;
        };
        let workspaces = &self.shell.workspaces;
        if workspaces.output_of(window.workspace) == Some(output.name().as_str()) {
            return;
        }
        let Some(target) = workspaces.row(&output.name()).map(Row::active) else {
            return;
        };
        for id in self.family(id) {
            if let Some(window) = self.shell.window_mut(id) {
                window.workspace = target;
            }
        }
        self.tidy_workspaces();
    }

    pub(crate) fn workspace_shortcut(&mut self, target: WorkspaceTarget, moving: bool) {
        let focused = self.focused();
        let row = match (moving, focused) {
            (true, Some(id)) => self.row_of_window(id),
            (true, None) => return,
            (false, _) => self.current_row(),
        };
        let Some(index) = row.and_then(|row| target.index(row.active_index(), row.count())) else {
            return;
        };
        match (moving, focused) {
            (true, Some(id)) => self.move_to_workspace(id, index),
            _ => self.switch_workspace(index),
        }
    }

    /// The number of a window's workspace on its display, counted from 1.
    pub fn workspace_number(&self, window: &Window) -> usize {
        self.shell
            .workspaces
            .row_of(window.workspace)
            .and_then(|row| row.index_of(window.workspace))
            .map_or(0, |index| index + 1)
    }

    pub(crate) fn output_named(&self, name: &str) -> Option<Output> {
        self.shell
            .outputs
            .iter()
            .find(|output| output.name() == name)
            .cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(workspaces: &Workspaces) -> &Row {
        &workspaces.rows[0]
    }

    fn tidy(workspaces: &mut Workspaces, occupied: &[usize]) {
        let ids: Vec<WorkspaceId> = occupied
            .iter()
            .map(|&index| row(workspaces).order[index])
            .collect();
        workspaces.tidy(WorkspaceCount::Dynamic, |id| ids.contains(&id));
    }

    fn activate(workspaces: &mut Workspaces, index: usize, slide: Option<Slide>) {
        let id = row(workspaces).order[index];
        workspaces.activate(id, slide);
    }

    fn three(workspaces: &mut Workspaces) -> (WorkspaceId, WorkspaceId, WorkspaceId) {
        workspaces.grow_to("", 3);
        let ids = &workspaces.rows[0].order;
        (ids[0], ids[1], ids[2])
    }

    #[test]
    fn a_row_held_by_fingers_shows_the_two_workspaces_it_is_between() {
        let mut workspaces = Workspaces::default();
        let (first, second, third) = three(&mut workspaces);
        let now = Instant::now();
        workspaces.rows[0].hold(0.25, false);
        let row = row(&workspaces);
        assert_eq!(row.offset(first, now, 1000.0), Some(-250.0));
        assert_eq!(row.offset(second, now, 1000.0), Some(750.0));
        assert_eq!(row.offset(third, now, 1000.0), None);
        assert!((row.opacity(first, now) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn a_row_held_under_reduced_motion_fades_over_where_it_is() {
        let mut workspaces = Workspaces::default();
        let (first, second, third) = three(&mut workspaces);
        let now = Instant::now();
        workspaces.rows[0].hold(0.25, true);
        let row = row(&workspaces);
        assert_eq!(row.offset(first, now, 1000.0), Some(0.0));
        assert_eq!(row.offset(second, now, 1000.0), Some(0.0));
        assert!((row.opacity(first, now) - 0.75).abs() < 1e-6);
        assert!((row.opacity(second, now) - 0.25).abs() < 1e-6);
        assert!(row.opacity(third, now).abs() < 1e-6);
    }

    #[test]
    fn a_row_let_go_makes_the_workspace_it_settles_on_the_one_shown() {
        let mut workspaces = Workspaces::default();
        let (_, second, _) = three(&mut workspaces);
        let now = Instant::now();
        workspaces.rows[0].hold(0.6, false);
        workspaces.rows[0].let_go(1, now, f64::INFINITY);
        assert_eq!(workspaces.rows[0].active, second);
        assert_eq!(workspaces.rows[0].position(now), Some(1.0));
        assert!(workspaces.sliding());
        assert!(workspaces.finish_slides(now));
        assert!(!workspaces.sliding());
    }

    #[test]
    fn an_empty_one_waits_after_those_with_windows() {
        let mut workspaces = Workspaces::default();
        tidy(&mut workspaces, &[]);
        assert_eq!(row(&workspaces).count(), 1);
        tidy(&mut workspaces, &[0]);
        assert_eq!(row(&workspaces).count(), 2);
    }

    #[test]
    fn an_empty_one_goes_once_it_is_left_not_before() {
        let mut workspaces = Workspaces::default();
        tidy(&mut workspaces, &[0]);
        tidy(&mut workspaces, &[0]);
        activate(&mut workspaces, 1, None);
        tidy(&mut workspaces, &[0, 1]);
        assert_eq!(row(&workspaces).count(), 3);
        // Its window gone, the shown one stays.
        tidy(&mut workspaces, &[0]);
        assert_eq!(
            (row(&workspaces).count(), row(&workspaces).active_index()),
            (2, 1)
        );
        activate(&mut workspaces, 0, None);
        tidy(&mut workspaces, &[0]);
        assert_eq!(
            (row(&workspaces).count(), row(&workspaces).active_index()),
            (2, 0)
        );
    }

    #[test]
    fn fixed_ones_take_the_windows_of_those_taken_away() {
        let mut workspaces = Workspaces::default();
        workspaces.tidy(WorkspaceCount::Fixed(3), |_| false);
        assert_eq!(row(&workspaces).count(), 3);
        activate(&mut workspaces, 2, None);
        let removed = workspaces.tidy(WorkspaceCount::Fixed(2), |_| true);
        assert_eq!(removed.len(), 1);
        assert_eq!(removed[0].1, row(&workspaces).order[1]);
        assert_eq!(row(&workspaces).active_index(), 1);
    }

    #[test]
    fn only_the_shown_one_and_the_one_leaving_are_drawn() {
        let mut workspaces = Workspaces::default();
        workspaces.tidy(WorkspaceCount::Fixed(3), |_| false);
        let now = Instant::now();
        activate(&mut workspaces, 1, Some(Slide::new(now, 1.0, true)));
        let [first, second, third] = row(&workspaces).order[..] else {
            unreachable!()
        };
        let row = row(&workspaces);
        assert_eq!(row.offset(first, now, 100.0), Some(0.0));
        assert_eq!(row.offset(second, now, 100.0), Some(100.0));
        assert_eq!(row.offset(third, now, 100.0), None);
    }

    #[test]
    fn each_display_shows_its_own() {
        let mut workspaces = Workspaces::default();
        let outputs = ["left".to_owned(), "right".to_owned()];
        workspaces.attach("left", &[]);
        workspaces.attach("right", &outputs[..1]);
        workspaces.tidy(WorkspaceCount::Fixed(2), |_| false);
        let right = workspaces.row("right").unwrap().order[1];
        workspaces.activate(right, None);
        assert_eq!(workspaces.row("left").unwrap().active_index(), 0);
        assert_eq!(workspaces.row("right").unwrap().active_index(), 1);
    }

    #[test]
    fn a_display_leaving_takes_its_workspaces_into_another_in_order() {
        let mut workspaces = Workspaces::default();
        workspaces.attach("left", &[]);
        workspaces.attach("right", &["left".to_owned()]);
        workspaces.tidy(WorkspaceCount::Fixed(2), |_| false);
        workspaces.grow_to("right", 3);
        let gone = workspaces.row("right").unwrap().order.clone();
        let merged = workspaces.detach("right", Some("left"));
        let left = workspaces.row("left").unwrap().order.clone();
        assert_eq!(left.len(), 3);
        assert_eq!(merged, gone.into_iter().zip(left).collect::<Vec<_>>());
        assert!(workspaces.row("right").is_none());
    }

    #[test]
    fn the_last_display_leaving_keeps_its_row_for_the_next() {
        let mut workspaces = Workspaces::default();
        workspaces.attach("only", &[]);
        let kept = workspaces.row("only").unwrap().order.clone();
        assert!(workspaces.detach("only", None).is_empty());
        workspaces.attach("next", &[]);
        assert_eq!(workspaces.row("next").unwrap().order, kept);
        assert_eq!(workspaces.rows().len(), 1);
    }
}
