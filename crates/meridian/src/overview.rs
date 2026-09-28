//! The overview: the windows of the workspace shown, spread out side by side
//! over their outputs and scaled down alike, to pick one from, under a strip
//! of every workspace to go to or drag a window onto. Windows stay where
//! they are for their clients and keep drawing; only where they are drawn
//! changes.

use std::{
    hash::{DefaultHasher, Hash, Hasher},
    time::Instant,
};

use glib::prelude::*;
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
    animation::{Kind, Motion, Pose, Ramp, Slide},
    layers::usable_area,
    shell::output_area,
    state::{Shell, State},
    window::{Window, WindowId, center},
    workspaces::{WorkspaceId, Workspaces},
};

const MARGIN: i32 = 48;
const GAP: f64 = 32.0;
const ROW_GAP: f64 = 56.0;
/// The most of itself a window is shown at, so that even one alone is seen
/// to be in the overview.
const MOST_SCALE: f64 = 0.95;
const SHORT_BOOST: f64 = 0.5;
const SPACE_WEIGHT: f64 = 0.1;
const LEVEL: f64 = 64.0;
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
/// The button closing the window the pointer is over, on its top right
/// corner: how wide, and its color, premultiplied.
pub const CLOSE_SIZE: f64 = 28.0;
pub const CLOSE_COLOR: [f32; 4] = [0.08, 0.08, 0.08, 0.85];
/// Pointer distance threshold that starts a window drag instead of a click.
const LEAST_DRAG: f64 = 8.0;
const SHRINK_REACH: f64 = 240.0;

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
    closer: Option<WindowId>,
    pub close_button: Id,
    pub close_icon: Id,
    /// Every workspace on every output.
    pub strip: Vec<WorkspaceThumbnail>,
    flights: Vec<Flight>,
    leaving: Vec<(WindowId, Pose)>,
}

#[derive(Debug, Clone, Copy)]
struct Press {
    at: Point<f64, Logical>,
    window: Option<WindowId>,
    from: Option<(WorkspaceId, Rectangle<f64, Logical>)>,
    dragged: Option<Point<f64, Logical>>,
    closing: Option<WindowId>,
}

#[derive(Debug)]
struct Flight {
    id: WindowId,
    motion: Motion,
    carried: bool,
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

impl WorkspaceThumbnail {
    fn picture_of(&self, frame: Rectangle<i32, Logical>) -> Option<Rectangle<f64, Logical>> {
        let area = output_area(&self.output);
        frame.overlaps(area).then(|| {
            let scale = self.frame.size.w / f64::from(area.size.w.max(1));
            Rectangle::new(
                self.frame.loc + (frame.loc - area.loc).to_f64().upscale(scale),
                frame.size.to_f64().upscale(scale),
            )
        })
    }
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
        let pose = self
            .flight_pose(id, now, here)
            .or_else(|| {
                self.places
                    .iter()
                    .find(|place| place.id == id)
                    .map(|place| place.motion.pose(now, here))
            })
            .or_else(|| self.leaving_pose(id))?;
        Some(match self.pressed {
            Some(Press {
                window: Some(dragged),
                from: None,
                dragged: Some(pointer),
                ..
            }) if dragged == id => self.near_strip(pose, here, pointer),
            _ => pose,
        })
    }

    fn near_strip(&self, pose: Pose, here: Pose, pointer: Point<f64, Logical>) -> Pose {
        let Some(thumbnail) = self
            .strip
            .iter()
            .find(|thumbnail| output_area(&thumbnail.output).to_f64().contains(pointer))
        else {
            return pose;
        };
        let area = output_area(&thumbnail.output);
        let picture = thumbnail.frame.size.w / f64::from(area.size.w.max(1)) * here.frame.size.w;
        let width = pose.frame.size.w;
        if width <= picture {
            return pose;
        }
        let bottom = thumbnail.frame.loc.y + thumbnail.frame.size.h;
        let near = 1.0 - ((pointer.y - bottom) / SHRINK_REACH).clamp(0.0, 1.0);
        let scale = 1.0 + (picture / width - 1.0) * near;
        Pose {
            frame: Rectangle::new(
                pointer + (pose.frame.loc - pointer).upscale(scale),
                pose.frame.size.upscale(scale),
            ),
            ..pose
        }
    }

    /// Where a window spread out is drawn on `output` at `now`, sliding
    /// along with its workspace; none for one of a workspace that slid out.
    pub fn slid_pose(
        &self,
        window: &Window,
        workspaces: &Workspaces,
        output: &Output,
        now: Instant,
    ) -> Option<Pose> {
        let mut pose = self.pose(window.id, now, window.pose(now))?;
        let offset = workspaces.window_offset(window, output, now);
        if offset.is_none() && self.leaving_pose(window.id).is_some() {
            return None;
        }
        pose.frame.loc.x += offset.unwrap_or_default();
        pose.alpha *= workspaces.window_opacity(window, now);
        Some(pose)
    }

    fn leaving_pose(&self, id: WindowId) -> Option<Pose> {
        self.leaving
            .iter()
            .find(|(leaving, _)| *leaving == id)
            .map(|&(_, pose)| pose)
    }

    fn flight_pose(&self, id: WindowId, now: Instant, here: Pose) -> Option<Pose> {
        self.flights
            .iter()
            .find(|flight| flight.id == id)
            .map(|flight| flight.motion.pose(now, here))
    }

    /// Whether a window goes over the rest: dragged, or on its way into a
    /// workspace's picture.
    pub fn above(&self, id: WindowId) -> bool {
        self.dragged() == Some(id) || self.flights.iter().any(|flight| flight.id == id)
    }

    pub fn selected(&self) -> Option<WindowId> {
        self.selected.filter(|_| self.active)
    }

    /// The window whose close button shows: the pointer is over it, and
    /// it is not being dragged.
    pub fn closer(&self) -> Option<WindowId> {
        self.closer
            .filter(|_| self.active && self.dragged().is_none())
    }

    fn on_close_button(
        &self,
        id: WindowId,
        here: Pose,
        now: Instant,
        point: Point<f64, Logical>,
    ) -> bool {
        self.pose(id, now, here)
            .is_some_and(|pose| close_button(pose.frame).contains(point))
    }

    /// The windows laid out and where, without the selected one's lift.
    pub fn places(&self) -> Vec<(WindowId, Rectangle<i32, Logical>)> {
        self.places
            .iter()
            .map(|place| (place.id, place.frame))
            .collect()
    }

    pub fn animating(&self, now: Instant) -> bool {
        !self.shown.done(now)
            || self.places.iter().any(|place| !place.motion.done(now))
            || self.flights.iter().any(|flight| !flight.motion.done(now))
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

    fn pictured_at(
        &self,
        windows: &[Window],
        workspaces: &Workspaces,
        point: Point<f64, Logical>,
    ) -> Option<(WindowId, WorkspaceId, Rectangle<f64, Logical>)> {
        let thumbnail = self
            .strip
            .iter()
            .find(|thumbnail| thumbnail.frame.contains(point))?;
        windows
            .iter()
            .rev()
            .filter(|window| workspaces.holds(window, thumbnail.workspace) && window.shown())
            .find_map(|window| {
                let pictured = thumbnail.picture_of(window.frame())?;
                pictured
                    .contains(point)
                    .then_some((window.id, thumbnail.workspace, pictured))
            })
    }

    fn flying(&self) -> Vec<WindowId> {
        self.flights.iter().map(|flight| flight.id).collect()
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
            closer: None,
            close_button: Id::new(),
            close_icon: Id::new(),
            strip: Vec::new(),
            flights: Vec::new(),
            leaving: Vec::new(),
        });
        self.lay_out_overview();
        self.select(self.focused());
        self.repoint(InputTime::now());
        self.shell_actions
            .activate_with("overview", Some(true.to_variant()));
    }

    /// Closes it, giving the keyboard to the window chosen, if any; the
    /// windows go back to where they are.
    pub fn close_overview(&mut self, chosen: Option<WindowId>) {
        let now = Instant::now();
        let speed = self.overview_speed();
        let reduced = self.shell.desktop.animations.reduced;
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
        overview.flights.clear();
        overview.leaving.clear();
        overview.shown = overview.shown.toward(0.0, now, speed);
        for place in &mut overview.places {
            if let Some((_, rest)) = rests.iter().find(|(id, _)| *id == place.id) {
                let from = place.motion.pose(now, *rest);
                place.motion = Motion::new(Kind::Spread, from, None, now, speed).calmed(reduced);
            }
        }
        if let Some(chosen) = chosen {
            self.focus(Some(chosen));
        }
        self.repoint(InputTime::now());
        self.shell_actions
            .activate_with("overview", Some(false.to_variant()));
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
        overview.flights.retain(|flight| flight.id != id);
        overview.closer.take_if(|&mut closer| closer == id);
        let selected = overview.selected.take().filter(|&selected| selected != id);
        self.lay_out_overview();
        self.select(selected);
    }

    pub(crate) fn overview_pressed(&self) -> bool {
        self.shell
            .overview
            .as_ref()
            .is_some_and(|overview| overview.active && overview.pressed.is_some())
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
                if press.dragged.is_none()
                    && let Some((_, pictured)) = press.from
                {
                    let pose = placed_pose(pictured);
                    overview.leaving.retain(|&(leaving, _)| leaving != id);
                    overview.flights.push(Flight {
                        id,
                        motion: Motion::new(
                            Kind::Spread,
                            pose,
                            Some(pose),
                            Instant::now(),
                            f64::INFINITY,
                        ),
                        carried: true,
                    });
                }
                press.dragged = Some(point);
                let by = point - last;
                // Taken out of a picture, the window shown is the picture
                // carried, even when it has a place of its own too.
                if let Some(flight) = overview.flights.iter_mut().find(|flight| flight.id == id) {
                    flight.motion.shift(by);
                } else if let Some(index) = overview.index_of(Some(id)) {
                    overview.places[index].motion.shift(by);
                }
                return;
            }
        }
        let now = Instant::now();
        let hovered = overview.place_at(point);
        let kept = overview.closer.filter(|&id| {
            self.shell
                .windows
                .iter()
                .find(|window| window.id == id)
                .is_some_and(|window| overview.on_close_button(id, window.pose(now), now, point))
        });
        overview.closer = kept.or(hovered);
        if let Some(hovered) = hovered {
            self.select(Some(hovered));
        }
    }

    /// A window clicked is chosen, a workspace clicked is shown, and a
    /// click beside all of them goes back; on release, so the release does
    /// not reach the window chosen. A window dragged onto a workspace goes
    /// there; dragged out of a workspace's picture, it comes to the one shown
    /// anywhere else, and from the one shown it goes back to its place.
    pub(crate) fn overview_button(&mut self, pressed: bool) {
        let point = self.shell.pointer;
        let now = Instant::now();
        let Some(overview) = self.shell.overview.as_mut() else {
            return;
        };
        let on_close_button = |overview: &Overview, id: WindowId| {
            self.shell
                .windows
                .iter()
                .find(|window| window.id == id)
                .is_some_and(|window| overview.on_close_button(id, window.pose(now), now, point))
        };
        if pressed {
            let closing = overview
                .closer()
                .filter(|&id| on_close_button(overview, id));
            let pictured = overview.pictured_at(&self.shell.windows, &self.shell.workspaces, point);
            overview.pressed = Some(Press {
                at: point,
                window: if closing.is_some() {
                    None
                } else {
                    overview.place_at(point).or(pictured.map(|(id, _, _)| id))
                },
                from: pictured.map(|(_, workspace, at)| (workspace, at)),
                dragged: None,
                closing,
            });
            return;
        }
        let Some(press) = overview.pressed else {
            return;
        };
        let workspace = overview.workspace_at(point);
        // As it shows while it is held.
        let carried = press.window.and_then(|id| {
            let window = self.shell.windows.iter().find(|window| window.id == id)?;
            overview.pose(id, now, window.pose(now))
        });
        overview.pressed = None;
        if let Some(id) = press.closing {
            if on_close_button(overview, id) {
                self.close(id);
            }
            return;
        }
        match (press.window, press.dragged, workspace) {
            (Some(id), Some(_), _) => {
                let from = press.from.map(|(from, _)| from);
                self.drop_on_workspace(id, from, workspace, carried);
            }
            (_, _, Some(workspace)) => self.overview_workspace(workspace),
            _ => {
                let chosen = overview.place_at(point);
                self.close_overview(chosen);
            }
        }
    }

    pub(crate) fn overview_workspace(&mut self, workspace: WorkspaceId) {
        if self.shell.workspaces.is_active(workspace) {
            self.close_overview(None);
            return;
        }
        let Some(row) = self.shell.workspaces.row_of(workspace) else {
            return;
        };
        let (shown, from, to) = (
            row.active(),
            row.active_index(),
            row.index_of(workspace).unwrap_or_default(),
        );
        let now = Instant::now();
        let animations = self.shell.desktop.animations;
        let slide = animations
            .enabled
            .then(|| Slide::new(now, animations.speed, to > from).calmed(animations.reduced));
        let leaving: Vec<(WindowId, Pose)> = self
            .shell
            .overview
            .as_ref()
            .map(|overview| {
                overview
                    .places
                    .iter()
                    .filter_map(|place| {
                        let window = self.shell.window(place.id)?;
                        let rest = window.pose(now);
                        (!window.sticky && window.workspace == shown)
                            .then(|| (place.id, place.motion.pose(now, rest)))
                    })
                    .collect()
            })
            .unwrap_or_default();
        self.activate_workspace(workspace, slide);
        let output = self
            .shell
            .workspaces
            .output_of(workspace)
            .map(str::to_owned);
        self.focus(output.and_then(|output| self.front_on(&output)));
        if let Some(overview) = self.shell.overview.as_mut() {
            overview.selected = None;
            overview.leaving = if slide.is_some() { leaving } else { Vec::new() };
        }
        self.lay_out_overview();
        // In their places already, to slide in with the workspace.
        if slide.is_some()
            && let Some(overview) = self.shell.overview.as_mut()
        {
            for place in &mut overview.places {
                let coming = self
                    .shell
                    .windows
                    .iter()
                    .any(|window| window.id == place.id && window.workspace == workspace);
                if coming {
                    let placed = placed_pose(place.frame.to_f64());
                    place.motion =
                        Motion::new(Kind::Spread, placed, Some(placed), now, f64::INFINITY);
                }
            }
        }
        self.select(self.focused());
    }

    fn drop_on_workspace(
        &mut self,
        id: WindowId,
        from: Option<WorkspaceId>,
        workspace: Option<WorkspaceId>,
        carried: Option<Pose>,
    ) {
        let Some(on) = self.shell.window(id).map(|window| window.workspace) else {
            return;
        };
        let shown = self.current_workspace();
        let Some(overview) = self.shell.overview.as_mut() else {
            return;
        };
        let selected = overview.selected;
        // Laid out again, it goes to its place from where it was let go.
        if let Some(carried) = carried {
            overview.flights.retain(|flight| flight.id != id);
            overview.leaving.retain(|&(leaving, _)| leaving != id);
            overview.flights.push(Flight {
                id,
                motion: Motion::new(
                    Kind::Spread,
                    carried,
                    Some(carried),
                    Instant::now(),
                    f64::INFINITY,
                ),
                carried: false,
            });
        }
        let target = workspace.unwrap_or(shown);
        if target != from.unwrap_or(on) {
            self.send_to_workspace(id, target);
            self.tidy_workspaces();
        }
        if target == shown {
            // Let go over another window, it comes before it.
            self.focus(Some(id));
            self.spread_again(if from.is_some() { Some(id) } else { selected });
            return;
        }
        if self.focused() == Some(id) {
            self.focus(self.front());
        }
        let selected = selected.filter(|&selected| selected != id);
        self.spread_again(selected.or_else(|| self.focused()));
        if let Some(carried) = carried {
            self.fly_into_picture(id, target, carried);
        }
    }

    fn fly_into_picture(&mut self, id: WindowId, workspace: WorkspaceId, from: Pose) {
        let now = Instant::now();
        let speed = self.overview_speed();
        let reduced = self.shell.desktop.animations.reduced;
        let Some(window) = self.shell.windows.iter().find(|window| window.id == id) else {
            return;
        };
        let frame = window.frame();
        let Some(overview) = self.shell.overview.as_mut() else {
            return;
        };
        let mut pictures = overview
            .strip
            .iter()
            .filter(|thumbnail| thumbnail.workspace == workspace);
        let Some(first) = pictures.clone().next() else {
            return;
        };
        let to = pictures
            .find_map(|thumbnail| thumbnail.picture_of(frame))
            .map_or_else(|| from.iconified(first.frame.to_i32_round()), placed_pose);
        overview.flights.retain(|flight| flight.id != id);
        overview.leaving.retain(|&(leaving, _)| leaving != id);
        overview.flights.push(Flight {
            id,
            motion: Motion::new(Kind::Spread, from, Some(to), now, speed).calmed(reduced),
            carried: false,
        });
    }

    fn spread_again(&mut self, selected: Option<WindowId>) {
        if let Some(overview) = self.shell.overview.as_mut() {
            overview.selected = None;
        }
        self.lay_out_overview();
        self.select(selected);
    }

    pub(crate) fn draw_overview(&mut self) {
        let now = Instant::now();
        let Some(mut overview) = self.shell.overview.take_if(|overview| overview.active) else {
            return;
        };
        overview
            .flights
            .retain(|flight| flight.carried || !flight.motion.done(now));
        let flying = overview.flying();
        self.lay_out_strip(&mut overview);
        for thumbnail in &mut overview.strip {
            let stamp = workspace_stamp(&self.shell, thumbnail, &flying);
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
                &flying,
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
        for output in &self.shell.outputs {
            let Some(row) = self.shell.workspaces.row(&output.name()) else {
                continue;
            };
            let ids = row.ids();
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
        let reduced = self.shell.desktop.animations.reduced;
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
            let from = overview
                .flight_pose(id, now, rest)
                .or_else(|| {
                    old.iter()
                        .find(|place| place.id == id)
                        .map(|place| place.motion.pose(now, rest))
                })
                .unwrap_or(rest);
            let to = placed_pose(frame.to_f64());
            overview.places.push(Place {
                id,
                frame,
                output,
                row,
                motion: Motion::new(Kind::Spread, from, Some(to), now, speed).calmed(reduced),
            });
        }
        let places = &overview.places;
        overview
            .flights
            .retain(|flight| places.iter().all(|place| place.id != flight.id));
        self.shell.overview = Some(overview);
    }

    fn select(&mut self, id: Option<WindowId>) {
        let now = Instant::now();
        let speed = self.overview_speed();
        let reduced = self.shell.desktop.animations.reduced;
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
            place.motion = Motion::new(Kind::Spread, from, Some(placed_pose(frame)), now, speed)
                .calmed(reduced);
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

fn workspace_stamp(shell: &Shell, thumbnail: &WorkspaceThumbnail, flying: &[WindowId]) -> u64 {
    let mut hasher = DefaultHasher::new();
    let size = thumbnail.frame.size;
    let scale = thumbnail.output.current_scale().fractional_scale();
    (size.w.to_bits(), size.h.to_bits(), scale.to_bits()).hash(&mut hasher);
    for window in shell.windows.iter().filter(|window| {
        shell.workspaces.holds(window, thumbnail.workspace)
            && window.shown()
            && !flying.contains(&window.id)
    }) {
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

/// The selected window's frame: larger, but with its highlight short of
/// halfway to the windows beside it, however large it is.
/// Where the close button of a window shown in `frame` is.
pub fn close_button(frame: Rectangle<f64, Logical>) -> Rectangle<f64, Logical> {
    let middle = Point::from((frame.loc.x + frame.size.w, frame.loc.y));
    Rectangle::new(
        middle - Point::from((CLOSE_SIZE / 2.0, CLOSE_SIZE / 2.0)),
        (CLOSE_SIZE, CLOSE_SIZE).into(),
    )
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

type Row = Vec<(WindowId, Rectangle<i32, Logical>)>;

struct Sizing {
    area: Rectangle<f64, Logical>,
}

impl Sizing {
    fn boost(&self, frame: Rectangle<i32, Logical>) -> f64 {
        let short = 1.0 - (f64::from(frame.size.h) / self.area.size.h.max(1.0)).min(1.0);
        1.0 + SHORT_BOOST * short
    }

    fn shown(&self, frame: Rectangle<i32, Logical>, scale: f64) -> f64 {
        (scale * self.boost(frame)).min(MOST_SCALE)
    }

    fn row_width(&self, row: &Row, scale: f64) -> f64 {
        GAP * (row.len() as f64 - 1.0)
            + row
                .iter()
                .map(|&(_, frame)| f64::from(frame.size.w) * self.shown(frame, scale))
                .sum::<f64>()
    }

    fn row_height(&self, row: &Row, scale: f64) -> f64 {
        row.iter()
            .map(|&(_, frame)| f64::from(frame.size.h) * self.shown(frame, scale))
            .fold(0.0, f64::max)
    }

    fn height(&self, rows: &[Row], scale: f64) -> f64 {
        ROW_GAP * rows.len() as f64
            + rows
                .iter()
                .map(|row| self.row_height(row, scale))
                .sum::<f64>()
    }

    fn fits(&self, rows: &[Row], scale: f64) -> bool {
        self.height(rows, scale) <= self.area.size.h
            && rows
                .iter()
                .all(|row| self.row_width(row, scale) <= self.area.size.w)
    }

    /// The largest scale the rows fit at. As windows reach the most they
    /// are shown at, the rest keep growing, so it is searched for.
    fn largest(&self, rows: &[Row]) -> f64 {
        if self.fits(rows, MOST_SCALE) {
            return MOST_SCALE;
        }
        let (mut fitting, mut over) = (0.0, MOST_SCALE);
        for _ in 0..32 {
            let middle = f64::midpoint(fitting, over);
            if self.fits(rows, middle) {
                fitting = middle;
            } else {
                over = middle;
            }
        }
        fitting
    }

    fn worth(&self, rows: &[Row], scale: f64) -> f64 {
        let covered: f64 = rows
            .iter()
            .flatten()
            .map(|&(_, frame)| {
                let shown = self.shown(frame, scale);
                f64::from(frame.size.w) * shown * f64::from(frame.size.h) * shown
            })
            .sum();
        scale + SPACE_WEIGHT * covered / (self.area.size.w * self.area.size.h).max(1.0)
    }

    fn split(&self, sorted: &[(WindowId, Rectangle<i32, Logical>)], wanted: usize) -> Vec<Row> {
        let width = |frame: Rectangle<i32, Logical>| f64::from(frame.size.w) * self.boost(frame);
        let total: f64 = sorted.iter().map(|&(_, frame)| width(frame)).sum();
        let mut rows: Vec<Row> = vec![Vec::new(); wanted];
        let mut before = 0.0;
        for &(id, frame) in sorted {
            let row = ((before + width(frame) / 2.0) / (total / wanted as f64)) as usize;
            rows[row.min(wanted - 1)].push((id, frame));
            before += width(frame);
        }
        rows.retain(|row| !row.is_empty());
        rows
    }
}

/// Lays windows out in rows over an area, in the order they are on their
/// output: rows top to bottom as the windows were, each left to right, the
/// windows of a row standing on one line with room for a title under it.
/// Windows keep their sizes to each other, but a short one is shown larger
/// against the rest, so a small window beside a large one can still be made
/// out; none is shown larger than [`MOST_SCALE`] of itself. Every window
/// with its frame there and its row.
fn lay_out(
    windows: &[(WindowId, Rectangle<i32, Logical>)],
    area: Rectangle<i32, Logical>,
) -> Vec<(WindowId, Rectangle<i32, Logical>, usize)> {
    if windows.is_empty() {
        return Vec::new();
    }
    let sizing = Sizing {
        area: area.to_f64(),
    };
    let mut sorted = windows.to_vec();
    order_along(&mut sorted, |middle| middle.y);
    let (rows, scale, _) = (1..=sorted.len())
        .map(|wanted| {
            let rows = sizing.split(&sorted, wanted);
            let scale = sizing.largest(&rows);
            let worth = sizing.worth(&rows, scale);
            (rows, scale, worth)
        })
        .fold((Vec::new(), 0.0, f64::MIN), |best, tried| {
            if tried.2 > best.2 { tried } else { best }
        });

    let area = sizing.area;
    let mut top = area.loc.y + (area.size.h - sizing.height(&rows, scale)) / 2.0;
    let mut placed = Vec::new();
    for (index, mut row) in rows.into_iter().enumerate() {
        order_along(&mut row, |middle| middle.x);
        let tallest = sizing.row_height(&row, scale);
        let mut left = area.loc.x + (area.size.w - sizing.row_width(&row, scale)) / 2.0;
        for (id, frame) in row {
            let shown = sizing.shown(frame, scale);
            let (w, h) = (
                f64::from(frame.size.w) * shown,
                f64::from(frame.size.h) * shown,
            );
            let at = Rectangle::new(
                (left.round() as i32, (top + tallest - h).round() as i32).into(),
                (w.round() as i32, h.round() as i32).into(),
            );
            placed.push((id, at, index));
            left += w + GAP;
        }
        top += tallest + ROW_GAP;
    }
    placed
}

fn order_along(
    windows: &mut [(WindowId, Rectangle<i32, Logical>)],
    along: impl Fn(Point<f64, Logical>) -> f64,
) {
    let at = |window: &(WindowId, Rectangle<i32, Logical>)| along(center(window.1));
    windows.sort_by(|a, b| at(a).total_cmp(&at(b)));
    let mut start = 0;
    while start < windows.len() {
        let first = at(&windows[start]);
        let end = windows[start..]
            .iter()
            .position(|window| at(window) - first > LEVEL)
            .map_or(windows.len(), |run| start + run);
        windows[start..end].sort_by_key(|&(id, _)| id);
        start = end;
    }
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
    fn windows_are_laid_out_apart_within_the_area() {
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
        let height = |id: u32| {
            let (_, at, _) = placed
                .iter()
                .find(|(placed, _, _)| *placed == WindowId(id))
                .unwrap();
            at.size.h
        };
        assert!(height(2) > height(1) && height(1) > height(3), "{placed:?}");
    }

    #[test]
    fn a_window_alone_is_shown_a_little_smaller_in_the_middle() {
        let placed = lay_out(
            &[(WindowId(1), frame(0, 0, 300, 200))],
            frame(0, 0, 1000, 800),
        );
        assert_eq!(placed[0].1, frame(358, 277, 285, 190));
    }

    #[test]
    fn a_small_window_is_shown_larger_beside_a_large_one() {
        let placed = lay_out(
            &[
                (WindowId(1), frame(0, 0, 1800, 1000)),
                (WindowId(2), frame(1800, 0, 200, 150)),
            ],
            frame(0, 0, 1200, 700),
        );
        let scale = |index: usize, width: i32| f64::from(placed[index].1.size.w) / f64::from(width);
        assert!(scale(1, 200) > 1.3 * scale(0, 1800), "{placed:?}");
        assert!(scale(1, 200) <= MOST_SCALE);
    }

    #[test]
    fn windows_of_a_row_stand_on_one_line() {
        let placed = lay_out(
            &[
                (WindowId(1), frame(0, 0, 400, 300)),
                (WindowId(2), frame(500, 0, 400, 500)),
            ],
            frame(0, 0, 1600, 900),
        );
        let bottom = |index: usize| placed[index].1.loc.y + placed[index].1.size.h;
        assert_eq!(placed[0].2, placed[1].2);
        assert!((bottom(0) - bottom(1)).abs() <= 1, "{placed:?}");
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
    fn windows_at_one_place_go_in_the_order_they_opened_in() {
        let order = |stacked: [u32; 3], offset: i32| {
            let windows: Vec<_> = stacked
                .iter()
                .enumerate()
                .map(|(index, &id)| {
                    let step = offset * i32::try_from(index).unwrap();
                    (WindowId(id), frame(step, step, 800, 600))
                })
                .collect();
            let mut placed = lay_out(&windows, frame(0, 0, 1600, 900));
            placed.sort_by_key(|(_, at, row)| (*row, at.loc.x));
            placed
                .into_iter()
                .map(|(id, _, _)| id.0)
                .collect::<Vec<_>>()
        };
        assert_eq!(order([3, 1, 2], 0), [1, 2, 3]);
        assert_eq!(order([2, 3, 1], 0), [1, 2, 3]);
        // Cascaded, a little apart.
        assert_eq!(order([3, 1, 2], 24), [1, 2, 3]);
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
