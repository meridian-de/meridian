//! The overview: the windows of the workspace shown, spread out side by side
//! over their outputs and scaled down alike, to pick one from, under a strip
//! of every workspace to go to or drag a window onto. Windows stay where
//! they are for their clients and keep drawing; only where they are drawn
//! changes.

use std::{
    hash::{DefaultHasher, Hash, Hasher},
    time::Instant,
};

use smithay::{
    backend::{
        allocator::Fourcc,
        input::InputTime,
        renderer::{
            element::{Id, memory::MemoryRenderBuffer},
            gles::GlesTexture,
        },
    },
    input::keyboard::Keysym,
    output::Output,
    utils::{Logical, Point, Rectangle, Size, Transform},
};

use crate::{
    animation::{Kind, Motion, Pose, Ramp},
    layers::usable_area,
    shell::output_area,
    state::{Shell, State},
    window::{Window, WindowId, center},
    workspaces::WorkspaceId,
};

const MARGIN: i32 = 48;
const GAP: f64 = 32.0;
const ROW_GAP: f64 = 56.0;
const LIFT: f64 = 1.04;
/// How far the highlight reaches out around the selected window.
pub const HIGHLIGHT: f64 = 5.0;
/// Premultiplied: white, faint.
pub const HIGHLIGHT_COLOR: [f32; 4] = [0.3, 0.3, 0.3, 0.3];
/// Premultiplied black over the outputs.
pub const DIM_COLOR: [f32; 4] = [0.0, 0.0, 0.0, 0.4];
/// The title's pill: text inset, how far below the window, how wide at most.
pub const TITLE_PAD_X: f64 = 12.0;
pub const TITLE_PAD_Y: f64 = 6.0;
pub const TITLE_BELOW: f64 = 10.0;
/// Premultiplied.
pub const TITLE_PILL: [f32; 4] = [0.0, 0.0, 0.0, 0.6];
const TITLE_MAX_WIDTH: f64 = 360.0;
/// The strip of workspaces along the top of each output: how far down, how
/// tall each workspace is at most and how far apart, and how far above the
/// windows.
const STRIP_TOP: i32 = 24;
const WORKSPACE_HEIGHT: i32 = 72;
const WORKSPACE_GAP: i32 = 16;
const STRIP_BELOW: i32 = 32;
/// How far the ring reaches out around the workspace shown, and the one a
/// window would be dropped on.
pub const WORKSPACE_RING: f64 = 3.0;
/// Pointer distance threshold that starts a window drag instead of a click.
const LEAST_DRAG: f64 = 8.0;

#[derive(Debug)]
pub struct Overview {
    /// True while open; false while animating closed as windows return.
    pub active: bool,
    places: Vec<Place>,
    selected: Option<WindowId>,
    pressed: Option<Press>,
    /// How far the dim, the highlight, the title and the strip are shown.
    pub shown: Ramp,
    pub title: Option<Title>,
    pub dim: Id,
    pub highlight: Id,
    /// Every workspace on every output.
    pub strip: Vec<WorkspaceThumbnail>,
}

#[derive(Debug, Clone, Copy)]
struct Press {
    at: Point<f64, Logical>,
    window: Option<WindowId>,
    dragged: Option<Point<f64, Logical>>,
}

/// A workspace in the strip, as an output shows it.
#[derive(Debug)]
pub struct WorkspaceThumbnail {
    pub output: Output,
    pub workspace: WorkspaceId,
    pub frame: Rectangle<f64, Logical>,
    pub texture: Option<GlesTexture>,
    /// New with each picture, for the output to see it changed.
    pub element: Id,
    pub ring: Id,
    drawn: Option<u64>,
}

#[derive(Debug)]
struct Place {
    id: WindowId,
    frame: Rectangle<i32, Logical>,
    output: std::ops::Range<usize>,
    row: usize,
    motion: Motion,
}

/// The selected window's title, drawn in a pill.
#[derive(Debug)]
pub struct Title {
    /// The text alone, white; the GPU paints the pill under it.
    pub text: MemoryRenderBuffer,
    pub size: Size<i32, Logical>,
    pub pill: Id,
}

impl Overview {
    /// Where a window is drawn at `now`, if it is laid out; `here` is how it
    /// is at rest.
    pub fn pose(&self, id: WindowId, now: Instant, here: Pose) -> Option<Pose> {
        self.places
            .iter()
            .find(|place| place.id == id)
            .map(|place| place.motion.pose(now, here))
    }

    pub fn selected(&self) -> Option<WindowId> {
        self.selected.filter(|_| self.active)
    }

    /// The windows laid out and where, without the selected one's lift.
    pub fn places(&self) -> Vec<(WindowId, Rectangle<i32, Logical>)> {
        self.places
            .iter()
            .map(|place| (place.id, place.frame))
            .collect()
    }

    pub fn animating(&self, now: Instant) -> bool {
        !self.shown.done(now) || self.places.iter().any(|place| !place.motion.done(now))
    }

    /// Whether it has closed and every window is back.
    pub fn over(&self, now: Instant) -> bool {
        !self.active && !self.animating(now)
    }

    fn place_at(&self, point: Point<f64, Logical>) -> Option<WindowId> {
        self.places
            .iter()
            .find(|place| place.frame.to_f64().contains(point))
            .map(|place| place.id)
    }

    /// The window a button is dragging.
    pub fn dragged(&self) -> Option<WindowId> {
        self.pressed
            .filter(|press| press.dragged.is_some())
            .and_then(|press| press.window)
    }

    /// The workspace a window dragged would be dropped on.
    pub fn drop_target(&self, pointer: Point<f64, Logical>) -> Option<WorkspaceId> {
        self.dragged()?;
        self.workspace_at(pointer)
    }

    fn workspace_at(&self, point: Point<f64, Logical>) -> Option<WorkspaceId> {
        self.strip
            .iter()
            .find(|thumbnail| thumbnail.frame.contains(point))
            .map(|thumbnail| thumbnail.workspace)
    }

    fn index_of(&self, id: Option<WindowId>) -> Option<usize> {
        let id = id?;
        self.places.iter().position(|place| place.id == id)
    }

    fn step(&self, by: isize) -> Option<WindowId> {
        let Some(current) = self.index_of(self.selected) else {
            return self.places.first().map(|place| place.id);
        };
        let range = &self.places[current].output;
        let next = current.checked_add_signed(by)?;
        range.contains(&next).then(|| self.places[next].id)
    }

    fn step_row(&self, by: isize) -> Option<WindowId> {
        let Some(current) = self.index_of(self.selected) else {
            return self.places.first().map(|place| place.id);
        };
        let place = &self.places[current];
        let row = place.row.checked_add_signed(by)?;
        let across = center(place.frame).x;
        self.places[place.output.clone()]
            .iter()
            .filter(|other| other.row == row)
            .min_by(|a, b| {
                let distance = |other: &&Place| (center(other.frame).x - across).abs();
                distance(a).total_cmp(&distance(b))
            })
            .map(|other| other.id)
    }
}

impl State {
    pub fn toggle_overview(&mut self) {
        if self
            .shell
            .overview
            .as_ref()
            .is_some_and(|overview| overview.active)
        {
            self.close_overview(None);
        } else {
            self.open_overview();
        }
    }

    pub fn open_overview(&mut self) {
        if self.locked()
            || self
                .shell
                .overview
                .as_ref()
                .is_some_and(|overview| overview.active)
        {
            return;
        }
        let now = Instant::now();
        let shown = self
            .shell
            .overview
            .take()
            .map_or_else(Ramp::default, |overview| overview.shown);
        let speed = self.overview_speed();
        self.shell.overview = Some(Overview {
            active: true,
            places: Vec::new(),
            selected: None,
            pressed: None,
            shown: shown.toward(1.0, now, speed),
            title: None,
            dim: Id::new(),
            highlight: Id::new(),
            strip: Vec::new(),
        });
        self.lay_out_overview();
        self.select(self.focused());
        self.repoint(InputTime::now());
    }

    /// Closes it, giving the keyboard to the window chosen, if any; the
    /// windows go back to where they are.
    pub fn close_overview(&mut self, chosen: Option<WindowId>) {
        let now = Instant::now();
        let speed = self.overview_speed();
        let rests: Vec<(WindowId, Pose)> = self
            .shell
            .windows
            .iter()
            .map(|window| (window.id, window.pose(now)))
            .collect();
        let Some(overview) = self
            .shell
            .overview
            .as_mut()
            .filter(|overview| overview.active)
        else {
            return;
        };
        overview.active = false;
        overview.selected = None;
        overview.pressed = None;
        overview.title = None;
        overview.shown = overview.shown.toward(0.0, now, speed);
        for place in &mut overview.places {
            if let Some((_, rest)) = rests.iter().find(|(id, _)| *id == place.id) {
                let from = place.motion.pose(now, *rest);
                place.motion = Motion::new(Kind::Spread, from, None, now, speed);
            }
        }
        if let Some(chosen) = chosen {
            self.focus(Some(chosen));
        }
        self.repoint(InputTime::now());
    }

    pub(crate) fn overview_forget(&mut self, id: WindowId) {
        let Some(overview) = self
            .shell
            .overview
            .as_mut()
            .filter(|overview| overview.active)
        else {
            return;
        };
        if overview.index_of(Some(id)).is_none() {
            return;
        }
        overview.places.retain(|place| place.id != id);
        let selected = overview.selected.take().filter(|&selected| selected != id);
        self.lay_out_overview();
        self.select(selected);
    }

    pub(crate) fn overview_active(&self) -> bool {
        self.shell
            .overview
            .as_ref()
            .is_some_and(|overview| overview.active)
    }

    pub(crate) fn overview_hover(&mut self, point: Point<f64, Logical>) {
        let Some(overview) = self.shell.overview.as_mut() else {
            return;
        };
        if let Some(press) = overview.pressed.as_mut()
            && let Some(id) = press.window
        {
            let far = point - press.at;
            let last = press
                .dragged
                .or_else(|| (far.x.hypot(far.y) >= LEAST_DRAG).then_some(press.at));
            if let Some(last) = last {
                press.dragged = Some(point);
                if let Some(index) = overview.index_of(Some(id)) {
                    overview.places[index].motion.shift(point - last);
                }
                return;
            }
        }
        if let Some(hovered) = overview.place_at(point) {
            self.select(Some(hovered));
        }
    }

    /// A window clicked is chosen, a workspace clicked is shown, and a
    /// click beside all of them goes back; on release, so the release does
    /// not reach the window chosen. A window dragged onto a workspace goes
    /// there, and back to its place anywhere else.
    pub(crate) fn overview_button(&mut self, pressed: bool) {
        let point = self.shell.pointer;
        let Some(overview) = self.shell.overview.as_mut() else {
            return;
        };
        if pressed {
            overview.pressed = Some(Press {
                at: point,
                window: overview.place_at(point),
                dragged: None,
            });
            return;
        }
        let Some(press) = overview.pressed.take() else {
            return;
        };
        let workspace = overview.workspace_at(point);
        match (press.window, press.dragged, workspace) {
            (Some(id), Some(_), _) => self.drop_on_workspace(id, workspace),
            (_, _, Some(workspace)) => self.overview_workspace(workspace),
            _ => {
                let chosen = overview.place_at(point);
                self.close_overview(chosen);
            }
        }
    }

    fn overview_workspace(&mut self, workspace: WorkspaceId) {
        let workspaces = &self.shell.workspaces;
        let Some(index) = workspaces.index_of(workspace) else {
            return;
        };
        if index == workspaces.active_index() {
            self.close_overview(None);
            return;
        }
        self.activate_workspace(index, None);
        self.focus(self.front());
        self.spread_again(self.focused());
    }

    fn drop_on_workspace(&mut self, id: WindowId, workspace: Option<WorkspaceId>) {
        let Some(overview) = self.shell.overview.as_ref() else {
            return;
        };
        let selected = overview.selected;
        match workspace.filter(|&workspace| workspace != self.shell.workspaces.active()) {
            Some(workspace) => {
                self.send_to_workspace(id, workspace);
                self.tidy_workspaces();
                if self.focused() == Some(id) {
                    self.focus(self.front());
                }
                let selected = selected.filter(|&selected| selected != id);
                self.spread_again(selected.or_else(|| self.focused()));
            }
            None => self.spread_again(selected),
        }
    }

    fn spread_again(&mut self, selected: Option<WindowId>) {
        if let Some(overview) = self.shell.overview.as_mut() {
            overview.selected = None;
        }
        self.lay_out_overview();
        self.select(selected);
    }

    pub(crate) fn draw_overview(&mut self) {
        let Some(mut overview) = self.shell.overview.take_if(|overview| overview.active) else {
            return;
        };
        self.lay_out_strip(&mut overview);
        for thumbnail in &mut overview.strip {
            let stamp = workspace_stamp(&self.shell, thumbnail);
            if thumbnail.drawn == Some(stamp) {
                continue;
            }
            let scale = thumbnail.output.current_scale().fractional_scale();
            let size = thumbnail.frame.size.to_physical(scale).to_i32_round();
            let output = thumbnail.output.clone();
            if self.backend.gpu_mut().draw_workspace_texture(
                &mut self.shell,
                &output,
                thumbnail.workspace,
                size,
                &mut thumbnail.texture,
            ) {
                thumbnail.drawn = Some(stamp);
                thumbnail.element = Id::new();
            }
        }
        self.shell.overview = Some(overview);
    }

    fn lay_out_strip(&self, overview: &mut Overview) {
        let mut old = std::mem::take(&mut overview.strip);
        let ids = self.shell.workspaces.ids();
        for output in &self.shell.outputs {
            let frames = strip(usable_area(output), output_area(output).size, ids.len());
            for (&workspace, frame) in ids.iter().zip(frames) {
                let kept = old.iter().position(|thumbnail| {
                    thumbnail.output == *output && thumbnail.workspace == workspace
                });
                overview.strip.push(match kept {
                    Some(index) => WorkspaceThumbnail {
                        frame,
                        ..old.swap_remove(index)
                    },
                    None => WorkspaceThumbnail {
                        output: output.clone(),
                        workspace,
                        frame,
                        texture: None,
                        element: Id::new(),
                        ring: Id::new(),
                        drawn: None,
                    },
                });
            }
        }
    }

    pub(crate) fn overview_key(&mut self, keysym: Keysym) {
        let Some(overview) = self.shell.overview.as_ref() else {
            return;
        };
        let selected = overview.selected;
        match keysym {
            Keysym::Escape => self.close_overview(None),
            Keysym::Return | Keysym::KP_Enter | Keysym::space => self.close_overview(selected),
            Keysym::Right | Keysym::Tab => self.select_some(overview.step(1)),
            Keysym::Left | Keysym::ISO_Left_Tab => self.select_some(overview.step(-1)),
            Keysym::Down => self.select_some(overview.step_row(1)),
            Keysym::Up => self.select_some(overview.step_row(-1)),
            _ => {}
        }
    }

    fn select_some(&mut self, id: Option<WindowId>) {
        if id.is_some() {
            self.select(id);
        }
    }

    fn overview_speed(&self) -> f64 {
        let animations = self.shell.desktop.animations;
        if animations.enabled {
            animations.speed
        } else {
            f64::INFINITY
        }
    }

    fn lay_out_overview(&mut self) {
        let now = Instant::now();
        let speed = self.overview_speed();
        let mut laid = Vec::new();
        for output in &self.shell.outputs {
            let area = output_area(output);
            let windows: Vec<(WindowId, Rectangle<i32, Logical>)> = self
                .shell
                .windows
                .iter()
                .filter(|window| {
                    self.shell.shows(window) && area.to_f64().contains(center(window.frame()))
                })
                .map(|window| (window.id, window.frame()))
                .collect();
            let usable = usable_area(output);
            let top = STRIP_TOP + WORKSPACE_HEIGHT + STRIP_BELOW;
            let inset = Rectangle::new(
                usable.loc + Point::from((MARGIN, top)),
                (
                    (usable.size.w - 2 * MARGIN).max(1),
                    (usable.size.h - top - MARGIN).max(1),
                )
                    .into(),
            );
            let first = laid.len();
            let placed = lay_out(&windows, inset);
            let range = first..first + placed.len();
            laid.extend(
                placed
                    .into_iter()
                    .map(|(id, frame, row)| (id, frame, range.clone(), row)),
            );
        }
        let Some(mut overview) = self.shell.overview.take() else {
            return;
        };
        self.lay_out_strip(&mut overview);
        let old = std::mem::take(&mut overview.places);
        for (id, frame, output, row) in laid {
            let Some(window) = self.shell.windows.iter().find(|window| window.id == id) else {
                continue;
            };
            let rest = window.pose(now);
            let from = old
                .iter()
                .find(|place| place.id == id)
                .map_or(rest, |place| place.motion.pose(now, rest));
            let to = placed_pose(frame.to_f64());
            overview.places.push(Place {
                id,
                frame,
                output,
                row,
                motion: Motion::new(Kind::Spread, from, Some(to), now, speed),
            });
        }
        self.shell.overview = Some(overview);
    }

    fn select(&mut self, id: Option<WindowId>) {
        let now = Instant::now();
        let speed = self.overview_speed();
        let look = self.shell.desktop.look.clone();
        let Some(overview) = self.shell.overview.as_mut() else {
            return;
        };
        let id = id.filter(|&id| overview.index_of(Some(id)).is_some());
        if id == overview.selected {
            return;
        }
        let previous = std::mem::replace(&mut overview.selected, id);
        for (changed, lifted) in [(previous, false), (id, true)] {
            let Some(index) = overview.index_of(changed) else {
                continue;
            };
            let Some(window) = self
                .shell
                .windows
                .iter()
                .find(|window| Some(window.id) == changed)
            else {
                continue;
            };
            let place = &mut overview.places[index];
            let from = place.motion.pose(now, window.pose(now));
            let frame = if lifted {
                lift(place.frame.to_f64())
            } else {
                place.frame.to_f64()
            };
            place.motion = Motion::new(Kind::Spread, from, Some(placed_pose(frame)), now, speed);
        }
        overview.title = id
            .and_then(|id| self.shell.windows.iter().find(|window| window.id == id))
            .map(Window::title)
            .filter(|title| !title.is_empty())
            .map(|title| draw_title(&title, &look.title_font));
    }
}

impl Shell {
    /// Whether the overview hides a layer surface of `namespace` while it
    /// is open: the shell's top bar or dock, when the settings have it so.
    pub fn overview_hides(&self, namespace: &str) -> bool {
        let behaviour = self.desktop.behaviour;
        match namespace {
            "panel" => behaviour.overview_hides_top_bar,
            "dock" => behaviour.overview_hides_dock,
            _ => false,
        }
    }

    /// How far a layer surface of `namespace` shows at `now`, faded out as
    /// far as the overview is shown when it hides it.
    pub fn layer_shown(&self, namespace: &str, now: Instant) -> f32 {
        match &self.overview {
            Some(overview) if self.overview_hides(namespace) => {
                1.0 - overview.shown.value(now) as f32
            }
            _ => 1.0,
        }
    }
}

fn workspace_stamp(shell: &Shell, thumbnail: &WorkspaceThumbnail) -> u64 {
    let mut hasher = DefaultHasher::new();
    let size = thumbnail.frame.size;
    let scale = thumbnail.output.current_scale().fractional_scale();
    (size.w.to_bits(), size.h.to_bits(), scale.to_bits()).hash(&mut hasher);
    for window in shell
        .windows
        .iter()
        .filter(|window| window.on_workspace(thumbnail.workspace) && window.shown())
    {
        let at = window.frame();
        (window.id, window.commits, window.activated).hash(&mut hasher);
        (at.loc.x, at.loc.y, at.size.w, at.size.h).hash(&mut hasher);
    }
    hasher.finish()
}

fn strip(
    usable: Rectangle<i32, Logical>,
    size: Size<i32, Logical>,
    count: usize,
) -> Vec<Rectangle<f64, Logical>> {
    let usable = usable.to_f64();
    let shape = f64::from(size.w) / f64::from(size.h.max(1));
    let number = count as f64;
    let (height, gap) = (f64::from(WORKSPACE_HEIGHT), f64::from(WORKSPACE_GAP));
    let wanted = number * height * shape + (number - 1.0).max(0.0) * gap;
    let room = usable.size.w - 2.0 * f64::from(MARGIN);
    let fit = (room / wanted.max(1.0)).min(1.0);
    let (width, height, gap) = (
        (height * shape * fit).round(),
        (height * fit).round(),
        (gap * fit).round(),
    );
    let row = number * width + (number - 1.0).max(0.0) * gap;
    let left = (usable.loc.x + (usable.size.w - row) / 2.0).round();
    (0..count)
        .map(|index| {
            Rectangle::new(
                Point::from((
                    left + index as f64 * (width + gap),
                    usable.loc.y + f64::from(STRIP_TOP),
                )),
                (width, height).into(),
            )
        })
        .collect()
}

fn placed_pose(frame: Rectangle<f64, Logical>) -> Pose {
    Pose {
        frame,
        alpha: 1.0,
        round: 1.0,
        whole: true,
    }
}

fn lift(frame: Rectangle<f64, Logical>) -> Rectangle<f64, Logical> {
    let reach = GAP / 2.0 - HIGHLIGHT - 1.0;
    let longest = frame.size.w.max(frame.size.h).max(1.0);
    grown(frame, LIFT.min(1.0 + 2.0 * reach / longest))
}

fn grown(frame: Rectangle<f64, Logical>, scale: f64) -> Rectangle<f64, Logical> {
    let size = frame.size.to_point().upscale(scale).to_size();
    Rectangle::new(
        frame.loc + (frame.size.to_point() - size.to_point()).downscale(2.0),
        size,
    )
}

fn lay_out(
    windows: &[(WindowId, Rectangle<i32, Logical>)],
    area: Rectangle<i32, Logical>,
) -> Vec<(WindowId, Rectangle<i32, Logical>, usize)> {
    type Row = Vec<(WindowId, Rectangle<i32, Logical>)>;
    if windows.is_empty() {
        return Vec::new();
    }
    let mut sorted = windows.to_vec();
    sorted.sort_by(|a, b| center(a.1).y.total_cmp(&center(b.1).y));
    let total: f64 = sorted
        .iter()
        .map(|(_, frame)| f64::from(frame.size.w))
        .sum();
    let split = |wanted: usize| -> Vec<Row> {
        let mut rows: Vec<Row> = vec![Vec::new(); wanted];
        let mut before = 0.0;
        for &(id, frame) in &sorted {
            let width = f64::from(frame.size.w);
            let row = ((before + width / 2.0) / (total / wanted as f64)) as usize;
            rows[row.min(wanted - 1)].push((id, frame));
            before += width;
        }
        rows.retain(|row| !row.is_empty());
        rows
    };
    let tallest = |row: &Row| row.iter().map(|(_, frame)| frame.size.h).max().unwrap_or(0);
    let area_f = area.to_f64();
    let scale_of = |rows: &[Row]| {
        let mut scale: f64 = 1.0;
        let mut height = 0.0;
        for row in rows {
            let width: f64 = row.iter().map(|(_, frame)| f64::from(frame.size.w)).sum();
            let room = area_f.size.w - GAP * (row.len() as f64 - 1.0);
            scale = scale.min(room / width.max(1.0));
            height += f64::from(tallest(row));
        }
        let room = area_f.size.h - ROW_GAP * (rows.len() as f64 - 1.0);
        scale.min(room / height.max(1.0))
    };
    let (rows, scale) = (1..=sorted.len())
        .map(|wanted| {
            let rows = split(wanted);
            let scale = scale_of(&rows);
            (rows, scale)
        })
        .fold((Vec::new(), -1.0), |best, tried| {
            if tried.1 > best.1 { tried } else { best }
        });

    let height = ROW_GAP * (rows.len() as f64 - 1.0)
        + rows
            .iter()
            .map(|row| f64::from(tallest(row)) * scale)
            .sum::<f64>();
    let mut top = area_f.loc.y + (area_f.size.h - height) / 2.0;
    let mut placed = Vec::new();
    for (index, mut row) in rows.into_iter().enumerate() {
        row.sort_by(|a, b| center(a.1).x.total_cmp(&center(b.1).x));
        let width = GAP * (row.len() as f64 - 1.0)
            + row
                .iter()
                .map(|(_, frame)| f64::from(frame.size.w) * scale)
                .sum::<f64>();
        let row_height = f64::from(tallest(&row)) * scale;
        let mut left = area_f.loc.x + (area_f.size.w - width) / 2.0;
        for (id, frame) in row {
            let (w, h) = (
                f64::from(frame.size.w) * scale,
                f64::from(frame.size.h) * scale,
            );
            let at = Rectangle::new(
                (
                    left.round() as i32,
                    (top + (row_height - h) / 2.0).round() as i32,
                )
                    .into(),
                (w.round() as i32, h.round() as i32).into(),
            );
            placed.push((id, at, index));
            left += w + GAP;
        }
        top += row_height + ROW_GAP;
    }
    placed
}

pub(crate) fn draw_title(title: &str, font: &str) -> Title {
    let measure =
        cairo::ImageSurface::create(cairo::Format::ARgb32, 1, 1).expect("a one pixel image");
    let context = cairo::Context::new(&measure).expect("a context on an image");
    let layout = pangocairo::functions::create_layout(&context);
    pangocairo::functions::context_set_resolution(&layout.context(), 96.0);
    layout.context_changed();
    layout.set_font_description(Some(&pangocairo::pango::FontDescription::from_string(font)));
    layout.set_text(title);
    layout.set_single_paragraph_mode(true);
    layout.set_ellipsize(pangocairo::pango::EllipsizeMode::End);
    layout.set_width(
        ((TITLE_MAX_WIDTH - 2.0 * TITLE_PAD_X) * f64::from(pangocairo::pango::SCALE)) as i32,
    );
    let (text_width, text_height) = layout.pixel_size();
    let width = (f64::from(text_width) + 2.0 * TITLE_PAD_X).ceil() as i32;
    let height = (f64::from(text_height) + 2.0 * TITLE_PAD_Y).ceil() as i32;

    let (text_width, text_height) = (text_width.max(1), text_height.max(1));
    let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, text_width, text_height)
        .expect("a title-sized image");
    {
        let cr = cairo::Context::new(&surface).expect("a context on an image");
        pangocairo::functions::update_layout(&cr, &layout);
        cr.set_source_rgba(1.0, 1.0, 1.0, 1.0);
        pangocairo::functions::show_layout(&cr, &layout);
    }
    surface.flush();
    let data = surface.data().expect("the only reference to the image");
    Title {
        text: MemoryRenderBuffer::from_slice(
            &data,
            Fourcc::Argb8888,
            (text_width, text_height),
            1,
            Transform::Normal,
            None,
        ),
        size: (width, height).into(),
        pill: Id::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_large_window_lifts_no_further_than_small_ones() {
        let small = Rectangle::new((0.0, 0.0).into(), (200.0, 150.0).into());
        let large = Rectangle::new((0.0, 0.0).into(), (1800.0, 1000.0).into());
        for frame in [small, large] {
            let lifted = lift(frame);
            let reach = frame.loc.x - lifted.loc.x;
            assert!(reach > 0.0 && reach + HIGHLIGHT < GAP / 2.0, "{reach}");
        }
    }

    fn frame(x: i32, y: i32, w: i32, h: i32) -> Rectangle<i32, Logical> {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    #[test]
    fn windows_are_laid_out_apart_within_the_area_at_one_scale() {
        let windows = [
            (WindowId(1), frame(0, 0, 400, 300)),
            (WindowId(2), frame(0, 0, 300, 400)),
            (WindowId(3), frame(0, 0, 600, 250)),
        ];
        let area = frame(48, 48, 864, 544);
        let placed = lay_out(&windows, area);
        assert_eq!(placed.len(), 3);
        for (id, at, _) in &placed {
            assert!(area.contains_rect(*at), "{id:?} at {at:?}");
            for (other, elsewhere, _) in &placed {
                assert!(
                    id == other || !at.overlaps(*elsewhere),
                    "{id:?} over {other:?}"
                );
            }
        }
        let scales: Vec<f64> = placed
            .iter()
            .map(|(id, at, _)| {
                let (_, original) = windows.iter().find(|(window, _)| window == id).unwrap();
                f64::from(at.size.w) / f64::from(original.size.w)
            })
            .collect();
        assert!(
            scales.iter().all(|scale| (scale - scales[0]).abs() < 0.01),
            "{scales:?}"
        );
    }

    #[test]
    fn a_window_alone_keeps_its_size() {
        let placed = lay_out(
            &[(WindowId(1), frame(0, 0, 300, 200))],
            frame(0, 0, 1000, 800),
        );
        assert_eq!(placed[0].1, frame(350, 300, 300, 200));
    }

    #[test]
    fn the_strip_keeps_to_the_middle_and_fits_across() {
        let usable = frame(0, 32, 960, 608);
        let few = strip(usable, (960, 640).into(), 2);
        assert_eq!(
            few,
            [
                Rectangle::new((364.0, 56.0).into(), (108.0, 72.0).into()),
                Rectangle::new((488.0, 56.0).into(), (108.0, 72.0).into()),
            ]
        );
        let many = strip(usable, (960, 640).into(), 12);
        let across = many[0].merge(many[11]);
        assert!(usable.to_f64().contains_rect(across), "{across:?}");
        for pair in many.windows(2) {
            assert!(!pair[0].overlaps(pair[1]), "{pair:?}");
        }
    }

    #[test]
    fn wide_windows_go_in_rows() {
        let windows: Vec<_> = (0..4)
            .map(|index: i32| {
                (
                    WindowId(index.unsigned_abs()),
                    frame(0, index * 10, 800, 300),
                )
            })
            .collect();
        let placed = lay_out(&windows, frame(0, 0, 1000, 800));
        let rows: std::collections::HashSet<usize> =
            placed.iter().map(|(_, _, row)| *row).collect();
        assert!(rows.len() > 1);
    }
}
