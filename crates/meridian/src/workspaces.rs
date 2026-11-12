//! Workspaces: sets of windows, each display with a row of its own, one of
//! them shown at a time, slid between from left to right. A window is on
//! the display its workspace is on, and the rows change apart: showing a
//! workspace on one display leaves the others as they are. Another
//! machine's display streamed here has a workspace of its own at the end of
//! a row, after the last of the others, which come and go before it.

mod list;

use std::time::Instant;

use crate::{
    animation::{Animated, Spring},
    outputs::{Output, carried},
    seat::{events::InputTime, pointer::PointerGrab},
    settings::{WorkspaceCount, WorkspaceTarget},
    shell::output_area,
    state::State,
    window::{Window, WindowId, center},
};

pub use self::list::WorkspaceList;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WorkspaceId(u64);

/// The workspace in no row whose windows show, floating, over the one a
/// display shows while it is called up.
pub const SCRATCHPAD: WorkspaceId = WorkspaceId(u64::MAX);

/// The workspaces of one display.
#[derive(Debug)]
pub struct Row {
    /// The name of the output, or of the one it was on last while no
    /// display is on.
    pub output: String,
    order: Vec<WorkspaceId>,
    streams: Vec<WorkspaceId>,
    active: WorkspaceId,
    before: Option<WorkspaceId>,
    travel: Option<Travel>,
    leaving: Option<(WorkspaceId, Animated)>,
}

#[derive(Debug, Clone, Copy)]
struct Travel {
    away: f64,
    settle: Option<Animated>,
    reduced: bool,
}

/// How a row goes over to the workspace made active.
#[derive(Debug, Clone, Copy)]
pub struct Going {
    pub spring: Spring,
    /// Cross-fades workspaces in place instead of sliding.
    pub reduced: bool,
    pub now: Instant,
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

    /// How many of the row are the session's own, ahead of the streams.
    pub fn ordinary(&self) -> usize {
        self.order.len() - self.streams.len()
    }

    pub fn is_stream(&self, id: WorkspaceId) -> bool {
        self.streams.contains(&id)
    }

    /// Picks a local session workspace for a window, skipping stream
    /// workspaces: the one shown, or else the one shown before the stream, or
    /// else the last.
    pub fn ordinary_active(&self) -> WorkspaceId {
        [Some(self.active), self.before]
            .into_iter()
            .flatten()
            .find(|&id| self.order.contains(&id) && !self.is_stream(id))
            .unwrap_or(self.order[self.ordinary() - 1])
    }

    /// Where the workspace active before is, while it is still there.
    pub fn before_index(&self) -> Option<usize> {
        self.index_of(self.before?)
    }

    fn apart(&self, id: WorkspaceId, now: Instant) -> Option<(f64, bool)> {
        let travel = self.travel?;
        let away = travel
            .settle
            .map_or(travel.away, |settle| settle.value(now));
        let index = self.index_of(id)? as f64;
        Some((index - self.active_index() as f64 - away, travel.reduced))
    }

    fn offset(&self, id: WorkspaceId, now: Instant, width: f64) -> Option<f64> {
        if self.travel.is_some() {
            let (apart, reduced) = self.apart(id, now)?;
            return (apart.abs() < 1.0).then_some(if reduced { 0.0 } else { apart * width });
        }
        let leaving = self.leaving.is_some_and(|(leaving, _)| id == leaving);
        (leaving || id == self.active).then_some(0.0)
    }

    fn opacity(&self, id: WorkspaceId, now: Instant) -> f32 {
        if self.travel.is_some_and(|travel| travel.reduced) {
            let apart = self.apart(id, now).map_or(1.0, |(apart, _)| apart);
            return (1.0 - apart.abs()).clamp(0.0, 1.0) as f32;
        }
        match self.leaving {
            Some((leaving, fade)) if id == leaving => 1.0 - fade.value(now) as f32,
            Some((_, fade)) if id == self.active => fade.value(now) as f32,
            _ => 1.0,
        }
    }

    /// Fingers take the row to `position`, a place in it.
    pub fn hold(&mut self, position: f64, reduced: bool) {
        self.leaving = None;
        self.travel = Some(Travel {
            away: position - self.active_index() as f64,
            settle: None,
            reduced,
        });
    }

    /// Which workspace is in the middle while the row travels, as a place
    /// in the row.
    pub fn position(&self, now: Instant) -> Option<f64> {
        self.apart(self.active, now)
            .map(|(apart, _)| self.active_index() as f64 - apart)
    }

    /// Fingers let go of the row going `velocity` workspaces a second: the
    /// workspace at `index` becomes the one shown, the row settling on it
    /// from that speed, without going past it.
    pub fn let_go(&mut self, index: usize, velocity: f64, spring: Spring, now: Instant) {
        let (Some(travel), Some(position)) = (self.travel, self.position(now)) else {
            return;
        };
        self.activate(index, None);
        self.travel = Some(Travel {
            settle: Some(Animated::landing(
                position - self.active_index() as f64,
                velocity,
                0.0,
                spring,
                now,
            )),
            ..travel
        });
    }

    fn activate(&mut self, index: usize, going: Option<Going>) {
        let Some(&id) = self.order.get(index) else {
            return;
        };
        let was = going.map(|going| {
            let position = self
                .position(going.now)
                .unwrap_or(self.active_index() as f64);
            let velocity = self
                .travel
                .and_then(|travel| travel.settle)
                .map_or(0.0, |settle| settle.velocity(going.now));
            (going, position, velocity)
        });
        let left = std::mem::replace(&mut self.active, id);
        if left != id {
            self.before = Some(left);
        }
        (self.travel, self.leaving) = (None, None);
        match was {
            Some((going, ..)) if going.reduced => {
                self.leaving = (left != id).then(|| {
                    let fade = Animated::at(0.0).toward(1.0, going.spring, going.now);
                    (left, fade)
                });
            }
            Some((going, position, velocity)) => {
                self.travel = Some(Travel {
                    away: 0.0,
                    settle: Some(Animated::let_go(
                        position - index as f64,
                        velocity,
                        0.0,
                        going.spring,
                        going.now,
                    )),
                    reduced: false,
                });
            }
            None => {}
        }
    }

    fn add(&mut self, next: &mut u64) {
        let at = self.ordinary();
        self.order.insert(at, WorkspaceId(*next));
        *next += 1;
    }

    fn add_stream(&mut self, next: &mut u64) -> WorkspaceId {
        let id = WorkspaceId(*next);
        *next += 1;
        self.order.push(id);
        self.streams.push(id);
        id
    }

    fn remove_stream(&mut self, id: WorkspaceId) -> WorkspaceId {
        let into = [self.before]
            .into_iter()
            .flatten()
            .find(|&before| before != id && self.order.contains(&before))
            .unwrap_or_else(|| self.ordinary_active());
        self.order.retain(|&other| other != id);
        self.streams.retain(|&other| other != id);
        if self.active == id {
            self.active = into;
            self.travel = None;
        }
        self.before.take_if(|before| *before == id);
        self.leaving.take_if(|(leaving, _)| *leaving == id);
        into
    }

    fn remove(&mut self, index: usize, into: WorkspaceId) -> (WorkspaceId, WorkspaceId) {
        let gone = self.order.remove(index);
        if self.active == gone {
            self.active = into;
        }
        self.leaving.take_if(|(leaving, _)| *leaving == gone);
        (gone, into)
    }

    /// Puts the session's own workspaces in order of `last_used`, from the
    /// one used longest ago to the one used last, those never used first;
    /// only while the row rests, where nothing but the one shown is drawn,
    /// so nothing is seen to move.
    pub fn order_by_use(&mut self, last_used: impl Fn(WorkspaceId) -> Option<usize>) {
        if self.travel.is_some() || self.leaving.is_some() {
            return;
        }
        let ordinary = self.ordinary();
        self.order[..ordinary].sort_by_key(|&id| last_used(id).map(std::cmp::Reverse));
    }

    fn add_after(&mut self, id: WorkspaceId, next: &mut u64) -> Option<WorkspaceId> {
        let at = self.index_of(id).filter(|&index| index < self.ordinary())? + 1;
        let added = WorkspaceId(*next);
        *next += 1;
        self.order.insert(at, added);
        Some(added)
    }

    fn tidy_one_each(
        &mut self,
        occupied: &impl Fn(WorkspaceId) -> bool,
    ) -> Vec<(WorkspaceId, WorkspaceId)> {
        let mut removed = Vec::new();
        if self.travel.is_some() {
            return removed;
        }
        for index in (0..self.ordinary()).rev() {
            if self.ordinary() == 1 || occupied(self.order[index]) {
                continue;
            }
            let into = if index > 0 {
                self.order[index - 1]
            } else {
                self.order[1]
            };
            let into = if self.order[index] == self.active {
                into
            } else {
                self.active
            };
            removed.push(self.remove(index, into));
        }
        removed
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
            while self.ordinary() < wanted {
                self.add(next);
            }
            while self.ordinary() > wanted {
                let last = self.ordinary() - 1;
                removed.push(self.remove(last, self.order[last - 1]));
            }
            return removed;
        }
        let kept = |row: &Self, index: usize| {
            let id = row.order[index];
            id == row.active
                || row.travel.is_some()
                || row.leaving.is_some_and(|(leaving, _)| leaving == id)
        };
        // Empty ones before the last go once they are left.
        for index in (0..self.ordinary() - 1).rev() {
            if !kept(self, index) && !occupied(self.order[index]) {
                removed.push(self.remove(index, self.active));
            }
        }
        if occupied(self.order[self.ordinary() - 1]) {
            self.add(next);
        }
        // Only one empty one after the last with windows, unless it is shown.
        while self.ordinary() > 1 {
            let last = self.ordinary() - 1;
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
    scratchpad: Option<String>,
    scratchpad_leaving: Option<(String, Animated)>,
    /// The window a pointer or a finger moves, taken along to the workspace
    /// switched to: drawn in place while the row slides under it.
    pub carried: Option<WindowId>,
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
                streams: Vec::new(),
                active: first,
                before: None,
                travel: None,
                leaving: None,
            }],
            next: 1,
            scratchpad: None,
            scratchpad_leaving: None,
            carried: None,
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

    /// The name of the display a workspace is on; the scratchpad's while
    /// it shows.
    pub fn output_of(&self, id: WorkspaceId) -> Option<&str> {
        if id == SCRATCHPAD {
            return self.scratchpad.as_deref();
        }
        self.row_of(id).map(|row| row.output.as_str())
    }

    /// Whether a workspace is the one its display shows, or the scratchpad
    /// called up.
    pub fn is_active(&self, id: WorkspaceId) -> bool {
        if id == SCRATCHPAD {
            return self.scratchpad.is_some();
        }
        self.row_of(id).is_some_and(|row| row.active == id)
    }

    /// The display the scratchpad shows over, while it is called up.
    pub fn scratchpad(&self) -> Option<&str> {
        self.scratchpad.as_deref()
    }

    pub(crate) fn call_scratchpad_up(&mut self, output: String) {
        self.scratchpad = Some(output);
        self.scratchpad_leaving = None;
    }

    pub(crate) fn send_scratchpad_away(&mut self, spring: Spring, now: Instant) {
        self.scratchpad_leaving = self
            .scratchpad
            .take()
            .map(|output| (output, Animated::at(1.0).toward(0.0, spring, now)));
    }

    /// How much of the scratchpad's glass shows over `output` at `now`:
    /// all of it called up there, less as it fades away.
    pub fn scratchpad_shown(&self, output: &str, now: Instant) -> Option<f32> {
        if self.scratchpad.as_deref() == Some(output) {
            return Some(1.0);
        }
        self.scratchpad_leaving
            .as_ref()
            .filter(|(leaving, _)| leaving == output)
            .map(|(_, fade)| fade.value(now).clamp(0.0, 1.0) as f32)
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
        if window.sticky || self.carried == Some(window.id) {
            return Some(0.0);
        }
        if window.workspace == SCRATCHPAD {
            return (self.scratchpad.is_some() || self.scratchpad_leaving.is_some()).then_some(0.0);
        }
        let row = self.row_of(window.workspace)?;
        let width = f64::from(output_area(output).size.w);
        row.offset(window.workspace, now, width)
            .filter(|&offset| offset == 0.0 || row.output == output.name())
    }

    /// How opaque a window is drawn at `now`, as its workspace fades in or
    /// out.
    pub fn window_opacity(&self, window: &Window, now: Instant) -> f32 {
        if window.sticky || self.carried == Some(window.id) {
            return 1.0;
        }
        if window.workspace == SCRATCHPAD {
            return match &self.scratchpad_leaving {
                Some((_, fade)) if self.scratchpad.is_none() => {
                    fade.value(now).clamp(0.0, 1.0) as f32
                }
                _ => 1.0,
            };
        }
        self.row_of(window.workspace)
            .map_or(1.0, |row| row.opacity(window.workspace, now))
    }

    pub fn sliding(&self) -> bool {
        self.scratchpad_leaving.is_some()
            || self
                .rows
                .iter()
                .any(|row| row.leaving.is_some() || row.travel.is_some())
    }

    /// Lets go of the slides that have played; whether one did.
    pub fn finish_slides(&mut self, now: Instant) -> bool {
        let mut finished = self
            .scratchpad_leaving
            .take_if(|(_, fade)| fade.done(now))
            .is_some();
        for row in &mut self.rows {
            finished |= row.leaving.take_if(|(_, fade)| fade.done(now)).is_some();
            finished |= row
                .travel
                .take_if(|travel| travel.settle.is_some_and(|settle| settle.done(now)))
                .is_some();
        }
        if !self.sliding() {
            self.carried = None;
        }
        finished
    }

    fn activate(&mut self, id: WorkspaceId, going: Option<Going>) {
        if let Some(row) = self.row_of_mut(id)
            && let Some(index) = row.index_of(id)
        {
            row.activate(index, going);
        }
    }

    /// Adds workspaces at the end of a display's row until there are
    /// `count`.
    pub fn grow_to(&mut self, output: &str, count: usize) {
        let Self { rows, next, .. } = self;
        if let Some(row) = rows.iter_mut().find(|row| row.output == output) {
            while row.ordinary() < count {
                row.add(next);
            }
        }
    }

    /// Adds a workspace for a stream at the end of a display's row.
    pub fn add_stream(&mut self, output: &str) -> Option<WorkspaceId> {
        let Self { rows, next, .. } = self;
        let row = rows.iter_mut().find(|row| row.output == output)?;
        Some(row.add_stream(next))
    }

    /// Takes a stream's workspace away: the workspace its windows go to,
    /// shown instead if it was.
    pub fn remove_stream(&mut self, id: WorkspaceId) -> Option<WorkspaceId> {
        Some(self.row_of_mut(id)?.remove_stream(id))
    }

    pub fn is_stream(&self, id: WorkspaceId) -> bool {
        self.row_of(id).is_some_and(|row| row.is_stream(id))
    }

    /// Keeps every row as `count` has it, given which workspaces have
    /// windows; each taken away, with the workspace its windows go to. The
    /// row of the display named `one_each` keeps a workspace for each
    /// window and no empty one, whatever `count` says.
    pub fn tidy(
        &mut self,
        count: WorkspaceCount,
        one_each: Option<&str>,
        occupied: impl Fn(WorkspaceId) -> bool,
    ) -> Vec<(WorkspaceId, WorkspaceId)> {
        let Self { rows, next, .. } = self;
        rows.iter_mut()
            .flat_map(|row| {
                if one_each == Some(row.output.as_str()) {
                    row.tidy_one_each(&occupied)
                } else {
                    row.tidy(next, count, &occupied)
                }
            })
            .collect()
    }

    pub(crate) fn add_after(&mut self, id: WorkspaceId) -> Option<WorkspaceId> {
        let Self { rows, next, .. } = self;
        rows.iter_mut()
            .find(|row| row.order.contains(&id))?
            .add_after(id, next)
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
            streams: Vec::new(),
            active: id,
            before: None,
            travel: None,
            leaving: None,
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
        self.grow_to(into, gone.ordinary());
        let Some(row) = self.row_mut(into) else {
            return Vec::new();
        };
        // Streams go along, each its own workspace still.
        for &stream in &gone.streams {
            row.order.push(stream);
            row.streams.push(stream);
        }
        gone.order[..gone.ordinary()]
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

    pub(crate) fn ordinary_workspace(&self) -> WorkspaceId {
        self.current_row()
            .or_else(|| self.shell.workspaces.rows().first())
            .map_or(WorkspaceId(0), Row::ordinary_active)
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
        self.spread_on_mobile();
        let windows = &self.shell.windows;
        let occupied = |id: WorkspaceId| {
            windows
                .iter()
                .any(|window| window.mapped && !window.sticky && window.workspace == id)
        };
        let mobile = self.mobile_output().map(|output| output.name());
        let shown_before = mobile
            .as_deref()
            .and_then(|mobile| self.shell.workspaces.row(mobile))
            .map(Row::active);
        let removed =
            self.shell
                .workspaces
                .tidy(self.shell.desktop.workspaces, mobile.as_deref(), occupied);
        for (gone, into) in removed {
            for window in &mut self.shell.windows {
                if window.workspace == gone {
                    window.workspace = into;
                }
            }
        }
        // The app shown on a Mobile display gone, home shows: no other app
        // comes up in its place. In the app switcher the card beside it
        // takes its place instead.
        if let Some(mobile) = mobile
            && let Some(row) = self.shell.workspaces.row(&mobile)
            && shown_before.is_some_and(|before| before != row.active())
            && !self.overview_active()
        {
            self.put_aside_at_once(&mobile);
        }
        self.overview_sync();
        self.tell_streams_shown();
    }

    /// Shows the workspace at `index` of the display the pointer is on,
    /// and gives the keyboard to the window used last there.
    pub fn switch_workspace(&mut self, index: usize) {
        if let Some(&id) = self.current_row().and_then(|row| row.ids().get(index)) {
            self.switch_workspace_to(id);
        }
    }

    pub(crate) fn switch_workspace_to(&mut self, id: WorkspaceId) {
        if self.overview_active() && !self.shell.workspaces.is_active(id) {
            self.overview_workspace(id);
        } else {
            self.switch_to_workspace(id);
        }
    }

    pub(crate) fn switch_to_workspace(&mut self, id: WorkspaceId) {
        self.show_workspace(id);
        let output = self.shell.workspaces.output_of(id).map(str::to_owned);
        let carried = self.shell.workspaces.carried.filter(|&carried| {
            self.shell
                .window(carried)
                .is_some_and(|window| window.workspace == id)
        });
        self.focus(carried.or_else(|| output.and_then(|output| self.front_on(&output))));
    }

    fn show_workspace(&mut self, id: WorkspaceId) {
        let Some(row) = self.shell.workspaces.row_of(id) else {
            return;
        };
        if id == row.active() {
            return;
        }
        // An overview still closing would be laid out again around the
        // workspace coming, its cards sliding over the desktop's own slide.
        self.shell.overview.take_if(|overview| !overview.active);
        self.close_overview(None);
        let animations = self.shell.desktop.animations;
        let going = animations.enabled.then(|| Going {
            spring: animations.spring(Spring::SMOOTH),
            reduced: animations.reduced,
            now: Instant::now(),
        });
        self.activate_workspace(id, going);
    }

    pub(crate) fn activate_workspace(&mut self, id: WorkspaceId, going: Option<Going>) {
        self.shell.workspaces.carried = self.carry_held_window(id);
        self.shell.workspaces.activate(id, going);
        self.tidy_workspaces();
        self.repoint(InputTime::now());
    }

    fn carry_held_window(&mut self, to: WorkspaceId) -> Option<WindowId> {
        let held = self
            .seat
            .pointer
            .grab()
            .and_then(|grab| match grab {
                PointerGrab::Move(grab) => Some(grab.window),
                _ => None,
            })
            .or_else(|| self.seat.touch.moved_window())?;
        let window = self.shell.window(held)?;
        if window.sticky
            || window.workspace == SCRATCHPAD
            || window.workspace == to
            || self.shell.workspaces.is_stream(to)
            || self.shell.workspaces.is_stream(window.workspace)
        {
            return None;
        }
        self.row_of_window(held)?.index_of(to)?;
        self.send_to_workspace(held, to);
        Some(held)
    }

    pub(crate) fn show_workspace_of(&mut self, id: WindowId) {
        let workspace = self
            .shell
            .window(id)
            .filter(|window| !window.sticky)
            .map(|window| window.workspace);
        match workspace {
            Some(SCRATCHPAD) if self.shell.workspaces.scratchpad.is_none() => {
                if let Some(output) = self.current_output() {
                    self.show_scratchpad(&output);
                }
            }
            Some(workspace) => self.show_workspace(workspace),
            None => {}
        }
    }

    pub(crate) fn fetch_minimized(&mut self, id: WindowId) {
        let here = self.ordinary_workspace();
        let away = self.shell.window(id).is_some_and(|window| {
            window.minimized
                && !window.sticky
                && window.workspace != SCRATCHPAD
                && window.workspace != here
        });
        if away {
            self.send_to_workspace(id, here);
            self.tidy_workspaces();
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
        let on_stream = self
            .shell
            .window(id)
            .is_some_and(|window| self.shell.workspaces.is_stream(window.workspace));
        if on_stream || self.shell.workspaces.is_stream(target) {
            return;
        }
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
        let Some(window) = self.shell.window_mut(id) else {
            return;
        };
        let frame = window.frame();
        window.location = carried(frame.loc, frame.size, from, area);
        if let Some(floating) = &mut window.floating {
            floating.loc = carried(floating.loc, floating.size, from, area);
        }
        window.move_fit_to(to);
        self.refit(id);
    }

    pub(crate) fn follow_display(&mut self, id: WindowId) {
        let Some(window) = self.shell.window(id) else {
            return;
        };
        let Some(output) = window
            .filling()
            .cloned()
            .or_else(|| self.output_at(center(window.frame())))
        else {
            return;
        };
        let workspaces = &self.shell.workspaces;
        if window.workspace == SCRATCHPAD
            || workspaces.output_of(window.workspace) == Some(output.name().as_str())
        {
            return;
        }
        if workspaces.is_stream(window.workspace) {
            return;
        }
        let Some(target) = workspaces.row(&output.name()).map(Row::ordinary_active) else {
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
        let mobile = self.mobile_output().map(|output| output.name());
        let one_each = row.is_some_and(|row| Some(&row.output) == mobile.as_ref());
        let of_use = matches!(
            target,
            WorkspaceTarget::Left | WorkspaceTarget::Right | WorkspaceTarget::Back
        );
        if one_each && (moving || !of_use) {
            return;
        }
        let Some(index) = row.and_then(|row| self.workspace_index(row, target)) else {
            return;
        };
        match (moving, focused) {
            (true, Some(id)) => self.move_to_workspace(id, index),
            _ => self.switch_workspace(index),
        }
    }

    pub(crate) fn workspace_index(&self, row: &Row, target: WorkspaceTarget) -> Option<usize> {
        match target {
            WorkspaceTarget::Back => row.before_index(),
            WorkspaceTarget::Empty => row.ids().iter().position(|&id| {
                !self
                    .shell
                    .windows
                    .iter()
                    .any(|window| window.mapped && window.workspace == id)
            }),
            target => target.index(row.active_index(), row.count()),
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
        workspaces.tidy(WorkspaceCount::Dynamic, None, |id| ids.contains(&id));
    }

    fn activate(workspaces: &mut Workspaces, index: usize, going: Option<Going>) {
        let id = row(workspaces).order[index];
        workspaces.activate(id, going);
    }

    fn going(now: Instant, reduced: bool) -> Going {
        Going {
            spring: Spring::SMOOTH,
            reduced,
            now,
        }
    }

    fn after(start: Instant, msec: u64) -> Instant {
        start + std::time::Duration::from_millis(msec)
    }

    fn three(workspaces: &mut Workspaces) -> (WorkspaceId, WorkspaceId, WorkspaceId) {
        workspaces.grow_to("", 3);
        let ids = &workspaces.rows[0].order;
        (ids[0], ids[1], ids[2])
    }

    #[test]
    fn a_row_goes_in_order_of_use_only_while_it_rests() {
        let mut workspaces = Workspaces::default();
        let (first, second, third) = three(&mut workspaces);
        // The second used last, the first before it, the third never.
        let used = move |id| [second, first].iter().position(|&used| used == id);
        workspaces.rows[0].hold(0.5, false);
        workspaces.rows[0].order_by_use(used);
        assert_eq!(row(&workspaces).ids(), [first, second, third], "moved");
        workspaces.rows[0].travel = None;
        workspaces.rows[0].order_by_use(used);
        assert_eq!(row(&workspaces).ids(), [third, first, second]);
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
        workspaces.rows[0].let_go(1, 0.0, Spring::SMOOTH.at_speed(f64::INFINITY), now);
        assert_eq!(workspaces.rows[0].active, second);
        assert_eq!(workspaces.rows[0].position(now), Some(1.0));
        assert!(workspaces.sliding());
        assert!(workspaces.finish_slides(now));
        assert!(!workspaces.sliding());
    }

    #[test]
    fn a_row_let_go_carries_on_from_where_the_fingers_left_it_at_their_speed() {
        let mut workspaces = Workspaces::default();
        let (first, second, _) = three(&mut workspaces);
        let now = Instant::now();
        workspaces.rows[0].hold(0.4, false);
        workspaces.rows[0].let_go(1, 3.0, Spring::SMOOTH, now);
        let row = &workspaces.rows[0];
        assert!((row.position(now).unwrap() - 0.4).abs() < 1e-9);
        let soon = row.position(after(now, 10)).unwrap();
        assert!((soon - 0.43).abs() < 0.01, "{soon}");
        assert_eq!(row.offset(first, after(now, 3000), 1000.0), None);
        assert_eq!(row.offset(second, after(now, 3000), 1000.0), Some(0.0));
    }

    #[test]
    fn a_row_let_go_never_goes_past_the_workspace_it_settles_on() {
        let mut workspaces = Workspaces::default();
        three(&mut workspaces);
        let now = Instant::now();
        workspaces.rows[0].hold(0.8, false);
        workspaces.rows[0].let_go(1, 12.0, Spring::SMOOTH, now);
        let row = &workspaces.rows[0];
        let furthest = (0..400)
            .map(|step| row.position(after(now, step * 5)).unwrap_or(1.0))
            .fold(0.0, f64::max);
        assert!(furthest <= 1.0, "{furthest}");
    }

    #[test]
    fn a_row_sent_on_again_goes_past_the_workspaces_between_without_a_jump() {
        let mut workspaces = Workspaces::default();
        let (first, second, third) = three(&mut workspaces);
        let now = Instant::now();
        activate(&mut workspaces, 1, Some(going(now, false)));
        let turned = after(now, 80);
        let before = row(&workspaces).position(turned).unwrap();
        assert!(before > 0.1 && before < 0.9, "{before}");
        activate(&mut workspaces, 2, Some(going(turned, false)));
        let row = row(&workspaces);
        assert!((row.position(turned).unwrap() - before).abs() < 1e-9);
        assert!(row.offset(first, turned, 1000.0).is_some_and(|at| at < 0.0));
        assert!(
            row.offset(second, turned, 1000.0)
                .is_some_and(|at| at > 0.0)
        );
        assert_eq!(row.offset(third, turned, 1000.0), None);
        let later = after(turned, 3000);
        assert_eq!(row.offset(third, later, 1000.0), Some(0.0));
        assert_eq!(row.offset(second, later, 1000.0), None);
    }

    #[test]
    fn a_row_asked_for_less_motion_fades_from_the_one_left_to_the_one_shown() {
        let mut workspaces = Workspaces::default();
        let (first, second, third) = three(&mut workspaces);
        let now = Instant::now();
        activate(&mut workspaces, 2, Some(going(now, true)));
        let row = row(&workspaces);
        let halfway = after(now, 100);
        assert_eq!(row.offset(first, halfway, 1000.0), Some(0.0));
        assert_eq!(row.offset(third, halfway, 1000.0), Some(0.0));
        assert_eq!(row.offset(second, halfway, 1000.0), None);
        let (leaving, coming) = (row.opacity(first, halfway), row.opacity(third, halfway));
        assert!((leaving + coming - 1.0).abs() < 1e-6);
        assert!(leaving > 0.1 && coming > 0.1, "{leaving} {coming}");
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
    fn a_stream_stays_after_the_last_as_the_others_come_and_go() {
        let mut workspaces = Workspaces::default();
        let stream = workspaces.add_stream("").unwrap();
        // The stream's window keeps its workspace occupied.
        let occupied = |stream: WorkspaceId, others: &[usize], row: &Row| {
            let mut ids: Vec<WorkspaceId> = others.iter().map(|&at| row.order[at]).collect();
            ids.push(stream);
            ids
        };
        let ids = occupied(stream, &[0], row(&workspaces));
        workspaces.tidy(WorkspaceCount::Dynamic, None, |id| ids.contains(&id));
        let row_now = row(&workspaces);
        assert_eq!((row_now.count(), row_now.ordinary()), (3, 2));
        assert_eq!(row_now.ids().last(), Some(&stream));
        let ids = occupied(stream, &[], row(&workspaces));
        workspaces.tidy(WorkspaceCount::Dynamic, None, |id| ids.contains(&id));
        assert_eq!(row(&workspaces).ids(), [row(&workspaces).order[0], stream]);
        workspaces.tidy(WorkspaceCount::Fixed(3), None, |id| id == stream);
        let row_now = row(&workspaces);
        assert_eq!((row_now.count(), row_now.ids()[3]), (4, stream));
    }

    #[test]
    fn a_stream_taken_away_shows_the_workspace_shown_before() {
        let mut workspaces = Workspaces::default();
        let (_, second, _) = three(&mut workspaces);
        activate(&mut workspaces, 1, None);
        let stream = workspaces.add_stream("").unwrap();
        workspaces.activate(stream, None);
        assert_eq!(row(&workspaces).ordinary_active(), second);
        assert_eq!(workspaces.remove_stream(stream), Some(second));
        assert_eq!(row(&workspaces).active(), second);
        assert!(!row(&workspaces).ids().contains(&stream));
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
        workspaces.tidy(WorkspaceCount::Fixed(3), None, |_| false);
        assert_eq!(row(&workspaces).count(), 3);
        activate(&mut workspaces, 2, None);
        let removed = workspaces.tidy(WorkspaceCount::Fixed(2), None, |_| true);
        assert_eq!(removed.len(), 1);
        assert_eq!(removed[0].1, row(&workspaces).order[1]);
        assert_eq!(row(&workspaces).active_index(), 1);
    }

    #[test]
    fn only_the_shown_one_and_the_one_leaving_are_drawn() {
        let mut workspaces = Workspaces::default();
        workspaces.tidy(WorkspaceCount::Fixed(3), None, |_| false);
        let now = Instant::now();
        activate(&mut workspaces, 1, Some(going(now, false)));
        let now = after(now, 50);
        let [first, second, third] = row(&workspaces).order[..] else {
            unreachable!()
        };
        let row = row(&workspaces);
        let (leaving, coming) = (
            row.offset(first, now, 100.0).expect("the one leaving"),
            row.offset(second, now, 100.0).expect("the one coming"),
        );
        assert!(leaving < 0.0 && leaving > -100.0, "{leaving}");
        assert!((coming - leaving - 100.0).abs() < 1e-9, "{coming}");
        assert_eq!(row.offset(third, now, 100.0), None);
    }

    #[test]
    fn each_display_shows_its_own() {
        let mut workspaces = Workspaces::default();
        let outputs = ["left".to_owned(), "right".to_owned()];
        workspaces.attach("left", &[]);
        workspaces.attach("right", &outputs[..1]);
        workspaces.tidy(WorkspaceCount::Fixed(2), None, |_| false);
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
        workspaces.tidy(WorkspaceCount::Fixed(2), None, |_| false);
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
