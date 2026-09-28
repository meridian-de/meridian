//! The overview: the windows of the workspace shown, spread out side by side
//! over their outputs and scaled down alike, to pick one from, under a strip
//! of every workspace to go to or drag a window onto. Windows stay where
//! they are for their clients and keep drawing; only where they are drawn
//! changes.

mod layout;
mod title;

use std::{
    hash::{DefaultHasher, Hash, Hasher},
    time::Instant,
};

use glib::prelude::*;
use smithay::{
    backend::{
        input::InputTime,
        renderer::{element::Id, gles::GlesTexture},
    },
    input::keyboard::Keysym,
    output::Output,
    utils::{Logical, Point, Rectangle},
};

use self::layout::{CARD_RADIUS, card, inside, lay_out, lift, placed_pose, strip};
pub(crate) use self::title::draw_title;
pub use self::title::{TITLE_BELOW, TITLE_PAD_X, TITLE_PAD_Y, TITLE_PILL, Title};
use crate::{
    animation::{Kind, Motion, Pose, Ramp, Slide},
    layers::usable_area,
    shell::output_area,
    state::{Shell, State},
    window::{Window, WindowId, center},
    workspaces::{WorkspaceId, Workspaces},
};

/// How far the highlight reaches out around the selected window.
pub const HIGHLIGHT: f64 = 5.0;
/// Premultiplied: white, faint.
pub const HIGHLIGHT_COLOR: [f32; 4] = [0.3, 0.3, 0.3, 0.3];
/// Premultiplied black over the wallpaper blurred behind the cards.
pub const DIM_COLOR: [f32; 4] = [0.0, 0.0, 0.0, 0.4];
/// Behind the cards, when the wallpaper is not shown there.
pub const BACKDROP_COLOR: [f32; 4] = [0.05, 0.05, 0.06, 1.0];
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
    cards: Vec<Card>,
    /// Every workspace on every output, along the top of those that have
    /// more than one.
    pub strip: Vec<WorkspaceThumbnail>,
    flights: Vec<Flight>,
    leaving: Vec<(WindowId, Pose)>,
    reduced: bool,
    laid: bool,
}

#[derive(Debug)]
struct Card {
    output: Output,
    frame: Rectangle<f64, Logical>,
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
                    .map(|place| self.zoomed(place.motion.pose(now, here), here, now))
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

    /// How far the overview is open at `now`, from 0 as the desktop is to 1
    /// with the windows spread.
    pub fn progress(&self, now: Instant) -> f64 {
        self.shown.value(now)
    }

    fn zoomed(&self, placed: Pose, here: Pose, now: Instant) -> Pose {
        let progress = self.progress(now);
        if self.reduced {
            Pose {
                alpha: placed.alpha * progress as f32,
                ..placed
            }
        } else {
            here.toward(placed, progress, progress)
        }
    }

    /// The card of the workspace shown on `output` as it is drawn at `now`:
    /// where it is, how round its corners are and how opaque it is. It
    /// grows out of the output as the overview opens, or only fades in.
    pub fn card_shown(
        &self,
        output: &Output,
        now: Instant,
    ) -> Option<(Rectangle<f64, Logical>, f64, f32)> {
        let card = self.cards.iter().find(|card| card.output == *output)?;
        let progress = self.progress(now);
        if self.reduced {
            return Some((card.frame, CARD_RADIUS, progress as f32));
        }
        let from = output_area(output).to_f64();
        let mix = |from: f64, to: f64| from + (to - from) * progress;
        let frame = Rectangle::new(
            (
                mix(from.loc.x, card.frame.loc.x),
                mix(from.loc.y, card.frame.loc.y),
            )
                .into(),
            (
                mix(from.size.w, card.frame.size.w),
                mix(from.size.h, card.frame.size.h),
            )
                .into(),
        );
        Some((frame, CARD_RADIUS * progress, 1.0))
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
            cards: Vec::new(),
            strip: Vec::new(),
            flights: Vec::new(),
            leaving: Vec::new(),
            reduced: self.shell.desktop.animations.reduced,
            laid: false,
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
            if ids.len() < 2 {
                continue;
            }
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

    fn spread_speed(&self) -> f64 {
        if self.shell.desktop.animations.reduced {
            f64::INFINITY
        } else {
            self.overview_speed()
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
        let speed = self.spread_speed();
        let mut laid = Vec::new();
        let mut cards = Vec::new();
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
            let strip = self
                .shell
                .workspaces
                .row(&output.name())
                .is_some_and(|row| row.ids().len() > 1);
            let frame = card(usable_area(output), area.size, strip);
            cards.push(Card {
                output: output.clone(),
                frame,
            });
            let first = laid.len();
            let placed = lay_out(&windows, inside(frame));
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
        overview.cards = cards;
        self.lay_out_strip(&mut overview);
        let old = std::mem::take(&mut overview.places);
        for (id, frame, output, row) in laid {
            let Some(window) = self.shell.windows.iter().find(|window| window.id == id) else {
                continue;
            };
            let rest = window.pose(now);
            let to = placed_pose(frame.to_f64());
            // Windows there when it opens go from where they are as it
            // opens, not by a motion of their own.
            let from = overview
                .flight_pose(id, now, rest)
                .or_else(|| {
                    old.iter()
                        .find(|place| place.id == id)
                        .map(|place| place.motion.pose(now, rest))
                })
                .unwrap_or(if overview.laid { rest } else { to });
            overview.places.push(Place {
                id,
                frame,
                output,
                row,
                motion: Motion::new(Kind::Spread, from, Some(to), now, speed),
            });
        }
        overview.laid = true;
        let places = &overview.places;
        overview
            .flights
            .retain(|flight| places.iter().all(|place| place.id != flight.id));
        self.shell.overview = Some(overview);
    }

    fn select(&mut self, id: Option<WindowId>) {
        let now = Instant::now();
        let speed = self.spread_speed();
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
/// Where the close button of a window shown in `frame` is.
pub fn close_button(frame: Rectangle<f64, Logical>) -> Rectangle<f64, Logical> {
    let middle = Point::from((frame.loc.x + frame.size.w, frame.loc.y));
    Rectangle::new(
        middle - Point::from((CLOSE_SIZE / 2.0, CLOSE_SIZE / 2.0)),
        (CLOSE_SIZE, CLOSE_SIZE).into(),
    )
}
