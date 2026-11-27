//! The overview: the windows of the workspace shown, spread out side by side
//! over their outputs and scaled down alike, to pick one from, under a strip
//! of every workspace to go to or drag a window onto. Windows stay where
//! they are for their clients and keep drawing; only where they are drawn
//! changes.
//!
//! On a Mobile display, where each window has a workspace of its own, the
//! row of workspaces is the row of windows: a large card each with its
//! app's icon and name under it, no strip, a sideways drag anywhere taking
//! the row and a tap on any card opening its window.

mod layout;
mod row;
mod search;
mod title;

use meridian_i18n::tr;
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    time::{Duration, Instant},
};

use crate::{
    animation::{Animated, Kind, Motion, Pose, Spring},
    geometry::{Logical, Point, Rectangle, Size},
    gestures::{Hold, Tracker, rubber, snap},
    layers::usable_area,
    outputs::Output,
    render::stream::{CHIP_ROOM, close_button as stream_close_button},
    scene::Id,
    seat::{
        events::{AxisFrame, AxisSource, InputTime},
        keyboard::Keysym,
    },
    shell::output_area,
    state::{Shell, State},
    stream_workspaces::Streams,
    toplevels::icon::icon_of,
    typeset::{Text, one_line},
    window::{Window, WindowId, center},
    workspaces::{WorkspaceId, Workspaces},
};

use self::layout::{CARD_RADIUS, card, inside, lay_out, lift, mobile_card, placed_pose, strip};
pub use self::layout::{LABEL_BELOW, LABEL_ICON, LABEL_ICON_GAP};
pub use self::row::CardShown;
use self::row::View;
use self::search::Search;
pub(crate) use self::title::{DARK_INK, WHITE_INK, set_title};
pub use self::title::{TITLE_BELOW, TITLE_PAD_X, TITLE_PAD_Y, TITLE_PILL, Title};
use meridian_vulkan::Texture;

/// How far the highlight reaches out around the selected window.
pub const HIGHLIGHT: f64 = 5.0;
/// Premultiplied: white, faint.
pub const HIGHLIGHT_COLOR: [f32; 4] = [0.3, 0.3, 0.3, 0.3];
/// Premultiplied black over the wallpaper blurred behind the cards.
pub const DIM_COLOR: [f32; 4] = [0.0, 0.0, 0.0, 0.4];
/// How far the ring reaches out around the workspace shown, and the one a
/// window would be dropped on.
pub const WORKSPACE_RING: f64 = 3.0;
/// Across the dot on a workspace with a window wanting attention, and how
/// far in from the corner of its picture.
pub const ATTENTION_MARK: f64 = 10.0;
pub const ATTENTION_INSET: f64 = 6.0;
/// The button closing the window the pointer is over, on its top right
/// corner: how wide, and its color, premultiplied.
pub const CLOSE_SIZE: f64 = 28.0;
pub const CLOSE_COLOR: [f32; 4] = [0.08, 0.08, 0.08, 0.85];
/// Pointer distance threshold that starts a window drag instead of a click.
const LEAST_DRAG: f64 = 8.0;
/// How much smaller than its place in a Mobile display's app switcher the
/// card under a finger gets, at most, as the finger takes it on up.
const SHRINKS_PAST: f64 = 0.25;
/// How long a window is held over a card at the side before the row slides
/// over to it.
const CARRY_WAIT: Duration = meridian_motion::SPRING_LOADING;
const SHRINK_REACH: f64 = 240.0;
const CLOSE_LINE: f64 = 0.15;
const CLOSE_SHRINK: f64 = 0.6;
/// A window flicked down, or a card on a Mobile display up, this fast, in
/// logical pixels a second, is closed wherever it is let go, when it moved
/// that fast this recently.
const FLICK_SPEED: f64 = 1200.0;
const FLICK_RECENT: Duration = Duration::from_millis(80);
/// How long a window let go to close waits for its app before it goes back.
const CLOSE_WAIT: Duration = Duration::from_secs(1);
const FINGERTIP: f64 = 48.0;
/// The rim of a window that closes when let go: how wide, and its color,
/// premultiplied.
pub const CLOSE_RIM: f64 = 4.0;
pub const CLOSE_RIM_COLOR: [f32; 4] = [0.85, 0.2, 0.2, 1.0];

#[derive(Debug)]
pub struct Overview {
    /// True while open; false while animating closed as windows return.
    pub active: bool,
    places: Vec<Place>,
    selected: Option<WindowId>,
    pressed: Option<Press>,
    /// How far the dim, the highlight, the title and the strip are shown.
    pub shown: Animated,
    pub title: Option<Title>,
    pub dim: Id,
    pub highlight: Id,
    closer: Option<WindowId>,
    stream_closer: Option<WorkspaceId>,
    pub close_button: Id,
    pub close_icon: Id,
    rim: Animated,
    pub close_rim: Id,
    closing: Option<(WindowId, Instant)>,
    thrown: Option<Thrown>,
    views: Vec<View>,
    /// Every workspace on every output, along the top of those that have
    /// more than one.
    pub strip: Vec<WorkspaceThumbnail>,
    flights: Vec<Flight>,
    landing: Option<WindowId>,
    /// The window the pointer was last over: one is selected as the
    /// pointer comes over it, so keys can select another under it.
    under_pointer: Option<WindowId>,
    hold: Option<Hold>,
    held: Option<f64>,
    waiting: Option<(WorkspaceId, Instant)>,
    riding: Option<Riding>,
    reduced: bool,
    from_home: bool,
    laid: bool,
    search: Search,
    /// The app's icon and name under each card of a Mobile display.
    pub labels: Vec<CardLabel>,
    /// Close All, set, while a Mobile display's row has it before its first
    /// card.
    pub close_all: Option<Title>,
    /// Said in the middle of a Mobile display's switcher while it holds no
    /// card: no app is running.
    pub no_apps: Option<Title>,
    cleared: Option<Cleared>,
    pub(crate) apps: Option<crate::layer_pull::Pull>,
    others: Animated,
    carried: (Animated, Animated),
    shrunk: Animated,
    under_finger: [Tracker; 4],
}

/// The icon and name of the app whose window a card of a Mobile display
/// holds, under the card.
#[derive(Debug)]
pub struct CardLabel {
    pub workspace: WorkspaceId,
    window: WindowId,
    app_id: String,
    /// In the icon theme.
    pub icon: String,
    pub name: Text,
    pub icon_id: Id,
}

#[derive(Debug)]
struct Riding {
    output: Output,
    workspace: WorkspaceId,
    offset: f64,
    moved: f64,
}

#[derive(Debug, Clone, Copy)]
struct Press {
    at: Point<f64, Logical>,
    window: Option<WindowId>,
    from: Option<(WorkspaceId, Rectangle<f64, Logical>)>,
    dragged: Option<Point<f64, Logical>>,
    closing: Option<WindowId>,
    velocity: Point<f64, Logical>,
    moved: Instant,
    line: Option<f64>,
    card: Option<WorkspaceId>,
    beside: bool,
    row: Option<Point<f64, Logical>>,
    one_each: bool,
}

#[derive(Debug)]
struct Thrown {
    workspace: WorkspaceId,
    down: Animated,
    up: bool,
    asked: Animated,
}

impl Thrown {
    fn on_its_side(&self, distance: f64) -> f64 {
        if self.up {
            distance.min(0.0)
        } else {
            distance.max(0.0)
        }
    }
}

#[derive(Debug)]
struct Cleared {
    output: Output,
    down: Animated,
    since: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Answer {
    Keep,
    End,
}

impl Press {
    fn takes_row(&mut self, point: Point<f64, Logical>) -> Option<Point<f64, Logical>> {
        if !self.beside && !self.one_each {
            return None;
        }
        let far = point - self.at;
        let across = far.x.abs() >= LEAST_DRAG && far.x.abs() > far.y.abs();
        let deciding = self.dragged.is_none();
        let last = self
            .row
            .or_else(|| (across && deciding).then_some(self.at))?;
        self.row = Some(point);
        Some(last)
    }

    fn toward(&self) -> f64 {
        if self.one_each { -1.0 } else { 1.0 }
    }

    fn pulled(&self, pointer: Point<f64, Logical>) -> f64 {
        (pointer.y - self.at.y) * self.toward()
    }

    fn line_of(&self, (top, bottom): (f64, f64)) -> f64 {
        if self.one_each { top } else { bottom }
    }

    fn past(&self, pointer: Point<f64, Logical>) -> bool {
        self.line
            .is_some_and(|line| (pointer.y - line) * self.toward() >= 0.0)
    }

    fn closes(&self, pointer: Point<f64, Logical>, now: Instant) -> bool {
        let pulled = self.velocity.y * self.toward();
        let flicked = now.saturating_duration_since(self.moved) <= FLICK_RECENT
            && pulled >= FLICK_SPEED
            && pulled > 2.0 * self.velocity.x.abs();
        self.past(pointer) || flicked
    }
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
    pub texture: Option<Texture>,
    /// New with each picture, for the output to see it changed.
    pub element: Id,
    pub ring: Id,
    /// The dot of a workspace with a window wanting attention.
    pub mark: Id,
    drawn: Option<u64>,
}

impl WorkspaceThumbnail {
    pub(crate) fn picture_of(
        &self,
        frame: Rectangle<i32, Logical>,
    ) -> Option<Rectangle<f64, Logical>> {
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
    laid_from: Size<i32, Logical>,
    group: std::ops::Range<usize>,
    row: usize,
    workspace: WorkspaceId,
    view: usize,
    motion: Motion,
}

impl Overview {
    /// Where a window is drawn at `now`, if it is laid out; `here` is how it
    /// is at rest.
    pub fn pose(&self, id: WindowId, now: Instant, here: Pose) -> Option<Pose> {
        let carried = self.dragged() == Some(id);
        let place = self.places.iter().find(|place| place.id == id);
        let pose = self
            .flight_pose(id, now, here)
            .or_else(|| Some(self.place_pose(place?, now, here, carried)))?;
        let (frame, left) = match place {
            Some(place) => {
                let (mut frame, left) = self.lowered(place.workspace, pose.frame, now);
                let shown = self.carry(&self.views[place.view], place.workspace, &mut frame, now);
                (frame, left * shown)
            }
            None => (pose.frame, 1.0),
        };
        let pose = Pose {
            frame,
            alpha: pose.alpha * left * self.cover(now) as f32,
            ..pose
        };
        Some(match self.pressed {
            Some(Press {
                at,
                window: Some(dragged),
                from,
                dragged: Some(pointer),
                line,
                card: None,
                ..
            }) if dragged == id => {
                let pose = if from.is_none() {
                    self.near_strip(pose, here, pointer)
                } else {
                    pose
                };
                toward_close(pose, at, pointer, line)
            }
            _ => pose,
        })
    }

    /// How far the red rim shows around a window at `now`: the one dragged,
    /// or the one let go to close.
    pub fn close_rim(&self, id: WindowId, now: Instant) -> f32 {
        let marked =
            self.dragged() == Some(id) || self.closing.is_some_and(|(closing, _)| closing == id);
        if marked {
            self.rim.value(now).clamp(0.0, 1.0) as f32
        } else {
            0.0
        }
    }

    fn mark_closing(&mut self, shown: bool, speed: f64, now: Instant) {
        let to = if shown { 1.0 } else { 0.0 };
        if (self.rim.target() - to).abs() > f64::EPSILON {
            self.rim = self.rim.toward(to, Spring::QUICK.at_speed(speed), now);
        }
    }

    fn place_pose(&self, place: &Place, now: Instant, here: Pose, carried: bool) -> Pose {
        let progress = self.progress(now);
        let view = &self.views[place.view];
        let fades = self.fades(view);
        let across = if carried {
            0.0
        } else {
            view.shift(place.workspace, progress, fades, now)
        };
        let placed = place.motion.pose(now, here);
        let mut pose = if fades {
            Pose {
                alpha: placed.alpha * progress as f32,
                ..placed
            }
        } else {
            here.toward(placed, progress, progress)
        };
        pose.frame.loc.x += across;
        pose
    }

    /// How far the overview is open at `now`, from 0 as the desktop is to 1
    /// with the windows spread.
    pub fn progress(&self, now: Instant) -> f64 {
        self.held
            .unwrap_or_else(|| self.shown.value(now))
            .clamp(0.0, 1.0)
    }

    /// How far the rest of a Mobile display's app switcher shows at `now`,
    /// besides the card under the finger: from 0 to 1.
    pub fn others(&self, now: Instant) -> f64 {
        self.others.value(now).clamp(0.0, 1.0)
    }

    /// Whether it is `output`'s app switcher opened from home, the apps in
    /// its cards not on home's screen.
    pub fn opened_from_home(&self, output: &Output) -> bool {
        self.from_home && self.switcher(output)
    }

    fn fades(&self, view: &View) -> bool {
        self.reduced || (self.from_home && view.one_each)
    }

    fn carry(
        &self,
        view: &View,
        workspace: WorkspaceId,
        frame: &mut Rectangle<f64, Logical>,
        now: Instant,
    ) -> f32 {
        // From home, no card is under the finger: it comes in with the rest.
        if workspace == view.active && !(self.from_home && view.one_each) {
            let shrunk = self.shrunk.value(now);
            if (shrunk - 1.0).abs() > f64::EPSILON
                && let Some(card) = view
                    .cards(self.progress(now), self.reduced, now)
                    .into_iter()
                    .find(|card| card.workspace == view.active)
            {
                let (x, bottom) = (
                    card.frame.loc.x + card.frame.size.w / 2.0,
                    card.frame.loc.y + card.frame.size.h,
                );
                frame.loc.x = x + (frame.loc.x - x) * shrunk;
                frame.loc.y = bottom + (frame.loc.y - bottom) * shrunk;
                frame.size.w *= shrunk;
                frame.size.h *= shrunk;
            }
            frame.loc.x += self.carried.0.value(now);
            frame.loc.y += self.carried.1.value(now);
            1.0
        } else {
            self.others(now) as f32
        }
    }

    fn follow_carried(&mut self, now: Instant) {
        let carried = self
            .views
            .iter()
            .filter(|view| view.one_each)
            .find_map(|view| {
                self.cards(&view.output, now)
                    .into_iter()
                    .find(|card| card.workspace == view.active)
            });
        let Some(card) = carried else {
            return;
        };
        let frame = card.frame;
        let sides = [frame.loc.x, frame.loc.y, frame.size.w, frame.size.h];
        for (tracker, side) in self.under_finger.iter_mut().zip(sides) {
            tracker.seen(side, now);
        }
    }

    /// How fast the card under a finger taking a Mobile display's app
    /// switcher open went as the finger last carried it, in a second:
    /// across, down, wider and taller.
    pub fn carried_rate(&self, now: Instant) -> [f64; 4] {
        self.under_finger
            .each_ref()
            .map(|tracker| tracker.speed(now))
    }

    fn switcher_card(&self, output: &Output, progress: f64, now: Instant) -> Option<CardShown> {
        let view = self
            .views
            .iter()
            .find(|view| view.output == *output && view.one_each)?;
        view.cards(progress, self.fades(view), now)
            .into_iter()
            .find(|card| card.workspace == view.active)
    }

    /// How far the bottom of the card shown in `output`'s app switcher
    /// goes up from the display, where it fills it, to its place, in
    /// logical pixels; none when it does not move there.
    pub fn switcher_travel(&self, output: &Output, now: Instant) -> Option<f64> {
        let bottom = |progress| {
            self.switcher_card(output, progress, now)
                .map(|card| card.frame.loc.y + card.frame.size.h)
        };
        let travel = bottom(0.0)? - bottom(1.0)?;
        (travel >= 1.0).then_some(travel)
    }

    fn shrunk_past(&self, output: &Output, past: f64, now: Instant) -> f64 {
        let (Some(whole), Some(placed), Some(travel)) = (
            self.switcher_card(output, 0.0, now),
            self.switcher_card(output, 1.0, now),
            self.switcher_travel(output, now),
        ) else {
            return 1.0;
        };
        let rate = (whole.frame.size.w / placed.frame.size.w.max(1.0) - 1.0) / travel;
        if rate <= 0.0 || past <= 0.0 {
            return 1.0;
        }
        let give = SHRINKS_PAST / rate;
        1.0 - SHRINKS_PAST * (1.0 - 1.0 / (past / give + 1.0))
    }

    /// The cards of `output`'s row as they are drawn at `now`: the one in the
    /// middle grows out of the output as the overview opens, or only fades
    /// in, and the ones at its sides slide in.
    pub fn cards(&self, output: &Output, now: Instant) -> Vec<CardShown> {
        let mut cards = self.resting_cards(output, now);
        let view = self.views.iter().find(|view| view.output == *output);
        for card in &mut cards {
            let (mut frame, left) = self.lowered(card.workspace, card.frame, now);
            let shown = view.map_or(1.0, |view| {
                self.carry(view, card.workspace, &mut frame, now)
            });
            card.frame = frame;
            card.alpha *= left * shown;
        }
        cards
    }

    fn resting_cards(&self, output: &Output, now: Instant) -> Vec<CardShown> {
        self.views
            .iter()
            .find(|view| view.output == *output)
            .map(|view| view.cards(self.progress(now), self.fades(view), now))
            .unwrap_or_default()
    }

    fn resting_card(&self, workspace: WorkspaceId, now: Instant) -> Option<CardShown> {
        self.views
            .iter()
            .flat_map(|view| view.cards(self.progress(now), self.fades(view), now))
            .find(|card| card.workspace == workspace)
    }

    fn lowered(
        &self,
        workspace: WorkspaceId,
        frame: Rectangle<f64, Logical>,
        now: Instant,
    ) -> (Rectangle<f64, Logical>, f32) {
        let down = self.card_down(workspace, now);
        let asked = self
            .thrown
            .as_ref()
            .filter(|thrown| thrown.workspace == workspace)
            .map_or(0.0, |thrown| thrown.asked.value(now).clamp(0.0, 1.0));
        let mut moved = frame;
        moved.loc.y += down - self.apps.map_or(0.0, |apps| apps.rise(now));
        let left = (1.0 - down.abs() / frame.size.h.max(1.0)).clamp(0.0, 1.0) * (1.0 - asked);
        (moved, left as f32)
    }

    fn card_down(&self, workspace: WorkspaceId, now: Instant) -> f64 {
        if let Some(press) = self.pressed
            && let Some(pointer) = press.dragged
            && press.card == Some(workspace)
        {
            let reach = self.card_reach(workspace, now);
            return press.toward() * resisted(press.pulled(pointer), reach).0;
        }
        if let Some(cleared) = self.cleared_with(workspace) {
            return cleared.down.value(now).min(0.0);
        }
        self.thrown
            .as_ref()
            .filter(|thrown| thrown.workspace == workspace)
            .map_or(0.0, |thrown| thrown.on_its_side(thrown.down.value(now)))
    }

    fn cleared_with(&self, workspace: WorkspaceId) -> Option<&Cleared> {
        let cleared = self.cleared.as_ref()?;
        self.views
            .iter()
            .any(|view| view.output == cleared.output && view.ids.contains(&workspace))
            .then_some(cleared)
    }

    /// Where Close All is on `output` at `now`, and how far it shows: in
    /// the middle of the room before the first card, while no card is
    /// thrown.
    pub fn close_all_at(
        &self,
        output: &Output,
        now: Instant,
    ) -> Option<(Rectangle<f64, Logical>, f32)> {
        let title = self.close_all.as_ref().filter(|_| self.cleared.is_none())?;
        let view = self.views.iter().find(|view| view.output == *output)?;
        let room = view.close_all_room(self.progress(now), self.fades(view), now)?;
        let size = title.size.to_f64();
        let at = Point::from((
            room.loc.x + (room.size.w - size.w) / 2.0,
            room.loc.y + (room.size.h - size.h) / 2.0,
        ));
        Some((Rectangle::new(at, size), self.content(now) as f32))
    }

    /// How far a card thrown away still has to go at `now`, down, or up
    /// when less than nothing.
    pub fn thrown_left(&self, workspace: WorkspaceId, now: Instant) -> Option<f64> {
        if let Some(cleared) = self.cleared_with(workspace) {
            return Some((cleared.down.target() - cleared.down.value(now)).min(0.0));
        }
        let thrown = self
            .thrown
            .as_ref()
            .filter(|thrown| thrown.workspace == workspace && thrown.down.target() != 0.0)?;
        Some(thrown.on_its_side(thrown.down.target() - thrown.down.value(now)))
    }

    fn card_reach(&self, workspace: WorkspaceId, now: Instant) -> f64 {
        self.resting_card(workspace, now)
            .map_or(1.0, |card| card.frame.size.h)
    }

    /// The stream whose card is away, its place asking whether to end it,
    /// where that place is on `output`, and how far the question shows.
    pub fn asking(
        &self,
        output: &Output,
        now: Instant,
    ) -> Option<(WorkspaceId, Rectangle<f64, Logical>, f32)> {
        let thrown = self.thrown.as_ref()?;
        let shown = thrown.asked.value(now).clamp(0.0, 1.0);
        let card = self
            .resting_cards(output, now)
            .into_iter()
            .find(|card| card.workspace == thrown.workspace)?;
        (shown > 0.0).then_some((thrown.workspace, card.frame, shown as f32))
    }

    fn answer_at(
        &self,
        streams: &Streams,
        point: Point<f64, Logical>,
        now: Instant,
    ) -> Option<(WorkspaceId, Option<Answer>)> {
        let thrown = self
            .thrown
            .as_ref()
            .filter(|thrown| thrown.asked.target() > 0.0)?;
        let card = self.resting_card(thrown.workspace, now)?;
        if !card.frame.contains(point) {
            return None;
        }
        let places = streams
            .of_workspace(thrown.workspace)?
            .question
            .as_ref()?
            .places(card.frame);
        let answer = if places.keep.contains(point) {
            Some(Answer::Keep)
        } else if places.end.contains(point) {
            Some(Answer::End)
        } else {
            None
        };
        Some((thrown.workspace, answer))
    }

    fn throw(
        &mut self,
        workspace: WorkspaceId,
        (down, velocity): (f64, f64),
        (away, asks): (Option<f64>, bool),
        speed: f64,
        now: Instant,
    ) {
        let spring = Spring::SMOOTH.at_speed(speed);
        let asked = Animated::at(0.0);
        self.thrown = Some(Thrown {
            workspace,
            down: Animated::let_go(down, velocity, away.unwrap_or(0.0), spring, now),
            up: down < 0.0 || away.is_some_and(|away| away < 0.0),
            asked: if away.is_some() && asks {
                asked.toward(1.0, spring, now)
            } else {
                asked
            },
        });
    }

    fn answered(&mut self, answer: Answer, speed: f64, now: Instant) {
        let Some(thrown) = self.thrown.as_mut() else {
            return;
        };
        let spring = Spring::SMOOTH.at_speed(speed);
        thrown.asked = thrown.asked.toward(0.0, spring, now);
        if answer == Answer::Keep {
            thrown.down = thrown.down.toward(0.0, spring, now);
        }
    }

    /// How round the cards are at `now`: square on the desktop, and as round
    /// as they get once open, or at once with reduced motion.
    pub fn card_radius(&self, now: Instant) -> f64 {
        if self.reduced {
            CARD_RADIUS
        } else {
            CARD_RADIUS * self.progress(now)
        }
    }

    /// How round a picture in the strip is: as round as the card it stands
    /// for, at its size.
    pub fn picture_radius(&self, thumbnail: &WorkspaceThumbnail) -> f64 {
        self.views
            .iter()
            .find(|view| view.output == thumbnail.output)
            .map_or(0.0, |view| {
                CARD_RADIUS * thumbnail.frame.size.w / view.frame.size.w.max(1.0)
            })
    }

    fn peek_at(&self, point: Point<f64, Logical>, now: Instant) -> Option<WorkspaceId> {
        let progress = self.progress(now);
        self.views.iter().find_map(|view| {
            let area = output_area(&view.output).to_f64();
            if !area.contains(point) {
                return None;
            }
            view.cards(progress, self.fades(view), now)
                .into_iter()
                .find(|card| card.workspace != view.active && card.frame.contains(point))
                .map(|card| card.workspace)
        })
    }

    fn card_shows(&self, workspace: WorkspaceId, now: Instant) -> bool {
        let progress = self.progress(now);
        self.views.iter().any(|view| {
            let area = output_area(&view.output).to_f64();
            view.cards(progress, self.fades(view), now)
                .iter()
                .any(|card| card.workspace == workspace && card.frame.overlaps(area))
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

    fn flight_pose(&self, id: WindowId, now: Instant, here: Pose) -> Option<Pose> {
        self.flights
            .iter()
            .find(|flight| flight.id == id)
            .map(|flight| flight.motion.pose(now, here))
    }

    /// Whether a window goes over the rest: dragged, on its way into a
    /// workspace's picture, or back to its place once let go.
    pub fn above(&self, id: WindowId, now: Instant) -> bool {
        self.dragged() == Some(id)
            || self.flights.iter().any(|flight| flight.id == id)
            || self.landing(now) == Some(id)
    }

    fn open_still(&self, now: Instant) -> bool {
        self.active && self.held.is_none() && self.shown.done(now)
    }

    fn landing(&self, now: Instant) -> Option<WindowId> {
        self.landing.filter(|&id| {
            self.places
                .iter()
                .any(|place| place.id == id && !place.motion.done(now))
        })
    }

    pub fn selected(&self) -> Option<WindowId> {
        self.selected.filter(|_| self.active)
    }

    /// Whether `output`'s row is a Mobile display's app switcher, home
    /// behind it.
    pub fn switcher(&self, output: &Output) -> bool {
        self.views
            .iter()
            .any(|view| view.output == *output && view.one_each)
    }

    /// Whether a window selected is shown lifted, with its title: not on
    /// a Mobile display, where its card is labeled.
    pub fn lifts(&self, id: WindowId) -> bool {
        !self.on_a_card(id)
    }

    fn on_a_card(&self, id: WindowId) -> bool {
        self.places
            .iter()
            .find(|place| place.id == id)
            .is_some_and(|place| self.views[place.view].one_each)
    }

    /// The window whose close button shows: the pointer is over it, and
    /// it is not being dragged.
    pub fn closer(&self) -> Option<WindowId> {
        self.closer
            .filter(|_| self.active && self.dragged().is_none())
    }

    pub fn stream_closer(&self) -> Option<WorkspaceId> {
        self.stream_closer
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

    fn is_shown(&self, place: &Place) -> bool {
        self.views[place.view].active == place.workspace
    }

    fn shown_places(&self) -> impl Iterator<Item = (usize, &Place)> {
        self.places
            .iter()
            .enumerate()
            .filter(|(_, place)| self.is_shown(place))
    }

    /// The windows of the workspaces shown laid out and where, without the
    /// selected one's lift.
    pub fn places(&self) -> Vec<(WindowId, Rectangle<i32, Logical>)> {
        self.shown_places()
            .map(|(_, place)| (place.id, place.frame))
            .collect()
    }

    pub fn animating(&self, now: Instant) -> bool {
        !self.shown.done(now)
            || self.search.moving(now)
            || self.held.is_some()
            || self.waiting.is_some()
            || self.views.iter().any(|view| view.moving(now))
            || self.places.iter().any(|place| !place.motion.done(now))
            || self.flights.iter().any(|flight| !flight.motion.done(now))
            || !self.rim.done(now)
            || !self.others.done(now)
            || !self.carried.0.done(now)
            || !self.carried.1.done(now)
            || !self.shrunk.done(now)
            || self.closing.is_some()
            || self
                .thrown
                .as_ref()
                .is_some_and(|thrown| !thrown.down.done(now) || !thrown.asked.done(now))
    }

    /// Whether it has closed and every window is back.
    pub fn over(&self, now: Instant) -> bool {
        !self.active && !self.animating(now)
    }

    fn place_at(
        &self,
        windows: &[Window],
        point: Point<f64, Logical>,
        now: Instant,
    ) -> Option<WindowId> {
        windows
            .iter()
            .rev()
            .filter(|window| self.shown_places().any(|(_, place)| place.id == window.id))
            .filter(|window| {
                self.pose(window.id, now, window.pose(now))
                    .is_some_and(|pose| pose.frame.contains(point))
            })
            .min_by_key(|window| {
                (
                    !self.above(window.id, now),
                    self.selected != Some(window.id),
                    !window.minimized,
                )
            })
            .map(|window| window.id)
    }

    /// The window a button is dragging.
    pub fn dragged(&self) -> Option<WindowId> {
        self.pressed
            .filter(|press| press.dragged.is_some())
            .and_then(|press| press.window)
    }

    /// The workspace a window dragged would be dropped on: one in the
    /// strip, or one whose card peeks in at the side.
    pub fn drop_target(&self, pointer: Point<f64, Logical>, now: Instant) -> Option<WorkspaceId> {
        self.dragged()?;
        self.workspace_at(pointer)
            .or_else(|| self.peek_at(pointer, now))
    }

    fn press_at(
        &self,
        windows: &[Window],
        workspaces: &Workspaces,
        streams: &Streams,
        (point, now): (Point<f64, Logical>, Instant),
        closing: Option<WindowId>,
    ) -> Press {
        let ending = self.stream_close_at(streams, point).is_some()
            || self.answer_at(streams, point, now).is_some();
        let pictured = self
            .pictured_at(windows, workspaces, point)
            .filter(|_| !ending);
        let window = if closing.is_some() || ending {
            None
        } else {
            self.place_at(windows, point, now)
                .or(pictured.map(|(id, _, _)| id))
        };
        let card = window
            .filter(|_| pictured.is_none())
            .and_then(|id| streams.of_window(windows, id)?.workspace);
        Press {
            at: point,
            window,
            from: pictured.map(|(_, workspace, at)| (workspace, at)),
            dragged: None,
            closing,
            velocity: Point::default(),
            moved: now,
            line: None,
            card,
            beside: window.is_none()
                && closing.is_none()
                && !ending
                && self.workspace_at(point).is_none(),
            row: None,
            one_each: false,
        }
    }

    fn stream_close_at(
        &self,
        streams: &Streams,
        point: Point<f64, Logical>,
    ) -> Option<WorkspaceId> {
        self.strip
            .iter()
            .filter(|thumbnail| streams.of_workspace(thumbnail.workspace).is_some())
            .find(|thumbnail| stream_close_button(thumbnail.frame).contains(point))
            .map(|thumbnail| thumbnail.workspace)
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
            return self.shown_places().next().map(|(_, place)| place.id);
        };
        let range = &self.places[current].group;
        let next = current.checked_add_signed(by)?;
        range.contains(&next).then(|| self.places[next].id)
    }

    fn step_row(&self, by: isize) -> Option<WindowId> {
        let Some(current) = self.index_of(self.selected) else {
            return self.shown_places().next().map(|(_, place)| place.id);
        };
        let place = &self.places[current];
        let row = place.row.checked_add_signed(by)?;
        let across = center(place.frame).x;
        self.places[place.group.clone()]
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
        self.start_overview(false);
    }

    pub(crate) fn open_overview_held(&mut self) {
        self.start_overview(true);
    }

    fn start_overview(&mut self, held: bool) {
        if self.locked()
            || self
                .shell
                .overview
                .as_ref()
                .is_some_and(|overview| overview.active)
        {
            return;
        }
        // From home on a Mobile display, the apps put aside come into their
        // cards without first coming back out of their icons.
        let from_home = self.mobile_output().is_some_and(|mobile| {
            self.shell.windows.iter().any(|window| {
                window.aside
                    && self.shell.workspaces.output_of(window.workspace)
                        == Some(mobile.name().as_str())
            })
        });
        if from_home {
            self.end_show_desktop_at_once();
        } else {
            self.end_show_desktop();
        }
        self.hide_scratchpad(true);
        let now = Instant::now();
        let before = self.shell.overview.take();
        let at = before
            .as_ref()
            .map_or(0.0, |overview| overview.progress(now));
        let speed = self.overview_speed();
        self.shell.overview = Some(Overview {
            active: true,
            places: Vec::new(),
            selected: None,
            pressed: None,
            shown: if held {
                Animated::at(at)
            } else {
                Animated::at(at).toward(1.0, Spring::SMOOTH.at_speed(speed), now)
            },
            title: None,
            dim: Id::new(),
            highlight: Id::new(),
            closer: None,
            stream_closer: None,
            close_button: Id::new(),
            close_icon: Id::new(),
            rim: Animated::at(0.0),
            close_rim: Id::new(),
            closing: None,
            thrown: None,
            views: Vec::new(),
            strip: Vec::new(),
            flights: Vec::new(),
            landing: None,
            under_pointer: None,
            hold: None,
            held: held.then_some(at),
            waiting: None,
            riding: None,
            reduced: self.shell.desktop.animations.reduced,
            from_home,
            laid: false,
            search: Search::default(),
            labels: Vec::new(),
            close_all: None,
            no_apps: None,
            cleared: None,
            apps: None,
            others: Animated::at(1.0),
            carried: (Animated::at(0.0), Animated::at(0.0)),
            shrunk: Animated::at(1.0),
            under_finger: Default::default(),
        });
        self.lay_out_overview();
        self.select(self.focused());
        self.repoint(InputTime::now());
        self.shortcuts_follow_focus(self.keyboard_focus().as_ref());
        self.shell_actions
            .activate_with("overview", Some(meridian_loop::bus::owned(true)));
    }

    /// Closes it, giving the keyboard to the window chosen, if any; the
    /// windows go back to where they are, or home where it was opened from
    /// there and none is chosen.
    pub fn close_overview(&mut self, chosen: Option<WindowId>) {
        let now = Instant::now();
        let speed = self.overview_speed();
        let switcher = self.in_app_switcher();
        let Some(overview) = self
            .shell
            .overview
            .as_mut()
            .filter(|overview| overview.active)
        else {
            return;
        };
        if let Some(held) = overview.held.take() {
            overview.shown = Animated::at(held);
        }
        overview.active = false;
        overview.selected = None;
        overview.pressed = None;
        overview.stream_closer = None;
        overview.title = None;
        overview.flights.clear();
        overview.waiting = None;
        overview.riding = None;
        overview.closing = None;
        overview.thrown = None;
        overview.cleared = None;
        overview.rim = Animated::at(0.0);
        // A card chosen grows into its app, as from any switcher.
        let home = overview.from_home && chosen.is_none();
        overview.from_home &= home;
        let searching = overview.search.active;
        overview.search.withdraw(now, speed);
        overview.shown = overview
            .shown
            .toward(0.0, Spring::SMOOTH.at_speed(speed), now);
        if let Some(chosen) = chosen {
            self.focus(Some(chosen));
        } else if switcher && !home {
            // The cards looked at in the app switcher had no focus: the app
            // it was opened from shows again.
            self.focus(self.focused());
        }
        self.repoint(InputTime::now());
        self.shortcuts_follow_focus(self.keyboard_focus().as_ref());
        self.shell_actions
            .activate_with("overview", Some(meridian_loop::bus::owned(false)));
        if searching {
            self.shell_actions.activate("overview-search-end");
        }
        if home {
            self.go_home();
        }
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
        let Some(index) = overview.index_of(Some(id)) else {
            return;
        };
        let switcher = overview.views[overview.places[index].view].output.clone();
        overview.places.retain(|place| place.id != id);
        overview.flights.retain(|flight| flight.id != id);
        overview.closer.take_if(|&mut closer| closer == id);
        if overview
            .closing
            .take_if(|&mut (closing, _)| closing == id)
            .is_some()
        {
            overview.rim = Animated::at(0.0);
        }
        let selected = overview.selected.take().filter(|&selected| selected != id);
        self.lay_out_overview();
        self.select(selected);
        // A Mobile display's app switcher with no app left goes home.
        let emptied = self.shell.overview.as_ref().is_some_and(|overview| {
            overview
                .views
                .iter()
                .any(|view| view.output == switcher && view.one_each && !view.closes_all)
        });
        if emptied {
            self.close_overview(None);
            self.go_home();
        }
    }

    pub(crate) fn overview_hold(&mut self, progress: f64) {
        if let Some(overview) = self
            .shell
            .overview
            .as_mut()
            .filter(|overview| overview.active)
        {
            overview.held = Some(progress.clamp(0.0, 1.0));
        }
    }

    pub(crate) fn overview_let_go(&mut self, open: bool, velocity: f64) {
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
        let at = overview
            .held
            .take()
            .unwrap_or_else(|| overview.shown.value(now));
        let spring = Spring::SMOOTH.at_speed(speed);
        overview.shown = Animated::let_go(at, velocity, 1.0, spring, now);
        let (across, down) = overview.carried;
        overview.carried = (
            across.toward(0.0, spring, now),
            down.toward(0.0, spring, now),
        );
        overview.shrunk = overview.shrunk.toward(1.0, spring, now);
        if open {
            overview.others = overview.others.toward(1.0, spring, now);
        } else {
            self.close_overview(None);
        }
    }

    pub(crate) fn overview_carry(&mut self, by: Point<f64, Logical>, past: f64) {
        let now = Instant::now();
        let output = self.current_output();
        if let Some(overview) = self.shell.overview.as_mut() {
            let shrunk = output.map_or(1.0, |output| overview.shrunk_past(&output, past, now));
            overview.carried = (Animated::at(by.x), Animated::at(by.y));
            overview.shrunk = Animated::at(shrunk);
            overview.follow_carried(now);
        }
    }

    pub(crate) fn switcher_travel(&self) -> Option<f64> {
        let output = self.current_output()?;
        self.shell
            .overview
            .as_ref()?
            .switcher_travel(&output, Instant::now())
    }

    pub(crate) fn overview_others(&mut self, shown: bool, now: Option<Instant>) {
        let speed = self.overview_speed();
        let Some(overview) = self.shell.overview.as_mut() else {
            return;
        };
        let to = if shown { 1.0 } else { 0.0 };
        let coming = shown && now.is_some() && overview.others.target() < 1.0;
        overview.others = match now {
            Some(now) => overview
                .others
                .toward(to, Spring::SMOOTH.at_speed(speed), now),
            None => Animated::at(to),
        };
        if coming {
            self.feel(crate::haptics::Feel::Edge);
        }
    }

    pub(crate) fn overview_scroll(&mut self, frame: &AxisFrame) {
        if self.shell.overview.as_ref().is_some_and(Overview::filled) {
            return;
        }
        let touchpad = matches!(
            frame.source,
            Some(AxisSource::Finger | AxisSource::Continuous)
        );
        if !touchpad {
            self.scroll_workspaces(frame);
            return;
        }
        self.overview_row_move(frame.axis.0);
        if frame.stop.0 || frame.stop.1 {
            self.overview_row_release(false);
        }
    }

    pub(crate) fn overview_row_move(&mut self, by: f64) {
        let now = Instant::now();
        let Some(output) = self.current_output() else {
            return;
        };
        let Some(overview) = self
            .shell
            .overview
            .as_mut()
            .filter(|overview| overview.active)
        else {
            return;
        };
        let Some(view) = overview.views.iter_mut().find(|view| view.output == output) else {
            return;
        };
        if overview
            .hold
            .as_ref()
            .is_none_or(|hold| hold.output != output)
        {
            overview.hold = Some(Hold::new(output, view.offset_at(now), view.active_place()));
        }
        let Some(hold) = overview.hold.as_mut() else {
            return;
        };
        hold.moved(by / view.pitch(now), now);
        view.held = Some(rubber(hold.raw, view.last()));
    }

    pub(crate) fn overview_row_release(&mut self, cancelled: bool) {
        let now = Instant::now();
        let speed = self.spread_speed();
        let Some(overview) = self.shell.overview.as_mut() else {
            return;
        };
        let Some(hold) = overview.hold.take() else {
            return;
        };
        let Some(view) = overview
            .views
            .iter_mut()
            .find(|view| view.output == hold.output)
        else {
            return;
        };
        let current = view.offset_at(now);
        let velocity = if cancelled { 0.0 } else { hold.speed(now) };
        let target = snap(hold.raw, velocity, hold.start, view.last());
        view.held = None;
        view.offset = Animated::landing(
            current,
            velocity,
            target as f64,
            Spring::SMOOTH.at_speed(speed),
            now,
        );
        if let Some(workspace) = view.at_place(target)
            && workspace != view.active
        {
            self.overview_workspace(workspace);
        }
    }

    pub(crate) fn overview_sync(&mut self) {
        let Some(overview) = self.shell.overview.as_ref() else {
            return;
        };
        let rows: Vec<_> = self
            .shell
            .outputs
            .iter()
            .filter_map(|output| {
                self.shell
                    .workspaces
                    .row(&output.name())
                    .map(|row| (output, row))
            })
            .collect();
        let current = rows.len() == overview.views.len()
            && rows
                .iter()
                .zip(&overview.views)
                .all(|((output, row), view)| {
                    view.output == **output
                        && view.area == output_area(output)
                        && view.ids == row.ids()
                        && view.active == row.active()
                })
            && overview.places.iter().all(|place| {
                self.shell
                    .window(place.id)
                    .is_none_or(|window| window.frame().size == place.laid_from)
            });
        if current {
            return;
        }
        let selected = self
            .shell
            .overview
            .as_mut()
            .and_then(|overview| overview.selected.take());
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
        self.stream_closer_follows(point);
        let lines = self.close_lines(point);
        let speed = self.overview_speed();
        let Some(overview) = self.shell.overview.as_mut() else {
            return;
        };
        if overview.filled() {
            overview.closer = None;
            return;
        }
        if let Some(last) = overview
            .pressed
            .as_mut()
            .and_then(|press| press.takes_row(point))
        {
            self.overview_row_move(last.x - point.x);
            return;
        }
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
                press.line = lines.map(|lines| press.line_of(lines));
                let card = press.card.is_some();
                let now = Instant::now();
                let elapsed = now.saturating_duration_since(press.moved).as_secs_f64();
                if elapsed > 0.0 {
                    let velocity = (point - last).downscale(elapsed);
                    press.velocity = (press.velocity + velocity).downscale(2.0);
                    press.moved = now;
                }
                let past = press.past(point);
                overview.mark_closing(past, speed, now);
                // A card goes with the press, up or down, and nowhere else.
                if card {
                    self.queue_frame();
                    return;
                }
                let by = point - last;
                // Taken out of a picture, the window shown is the picture
                // carried, even when it has a place of its own too.
                if let Some(flight) = overview.flights.iter_mut().find(|flight| flight.id == id) {
                    flight.motion.shift(by);
                } else if let Some(index) = overview.index_of(Some(id)) {
                    overview.places[index].motion.shift(by);
                }
                // Held over a card at the side, it waits there to slide over.
                let over = overview.peek_at(point, now);
                if over != overview.waiting.map(|(workspace, _)| workspace) {
                    overview.waiting = over.map(|workspace| (workspace, now));
                }
                return;
            }
        }
        let now = Instant::now();
        // Not while it opens or closes: windows on their way would be
        // picked out and lifted as they pass under the pointer.
        if !overview.open_still(now) {
            overview.closer = None;
            overview.under_pointer = None;
            return;
        }
        let hovered = overview.place_at(&self.shell.windows, point, now);
        let kept = overview.closer.filter(|&id| {
            self.shell
                .windows
                .iter()
                .find(|window| window.id == id)
                .is_some_and(|window| overview.on_close_button(id, window.pose(now), now, point))
        });
        // A stream is ended from its picture in the strip, not over it.
        let streams = &self.shell.streams;
        overview.closer = kept
            .or(hovered)
            .filter(|&id| streams.of_window(&self.shell.windows, id).is_none())
            .filter(|&id| !overview.on_a_card(id));
        if std::mem::replace(&mut overview.under_pointer, hovered) != hovered
            && let Some(hovered) = hovered
        {
            self.select(Some(hovered));
        }
    }

    pub(crate) fn overview_pointer_away(&mut self) {
        if let Some(overview) = self.shell.overview.as_mut() {
            overview.closer = None;
            overview.stream_closer = None;
            overview.under_pointer = None;
        }
    }

    fn stream_closer_follows(&mut self, point: Point<f64, Logical>) {
        let streams = &self.shell.streams;
        let Some(overview) = self.shell.overview.as_mut() else {
            return;
        };
        let over = overview
            .strip
            .iter()
            .filter(|thumbnail| streams.of_workspace(thumbnail.workspace).is_some())
            .find(|thumbnail| {
                thumbnail.frame.contains(point)
                    || stream_close_button(thumbnail.frame).contains(point)
            })
            .map(|thumbnail| thumbnail.workspace);
        if std::mem::replace(&mut overview.stream_closer, over) != over {
            self.queue_frame();
        }
    }

    /// A window clicked is chosen, a workspace clicked is shown, and a
    /// click beside all of them goes back; on release, so the release does
    /// not reach the window chosen. Dragged across beside them, the row of
    /// workspaces goes with it and settles as fingers leave it. A window dragged onto a workspace goes
    /// there; dragged out of a workspace's picture, it comes to the one shown
    /// anywhere else, and from the one shown it goes back to its place.
    /// Let go near the bottom of the display, or flicked down, it closes.
    /// A press taken back before it was let go of, as fingers becoming a
    /// gesture are: no click comes of it. A window being dragged is still
    /// dropped where it is.
    pub(crate) fn overview_press_withdrawn(&mut self) {
        if let Some(overview) = self.shell.overview.as_mut()
            && let Some(press) = overview.pressed.filter(|press| press.dragged.is_none())
        {
            overview.pressed = None;
            if press.row.is_some() {
                self.overview_row_release(true);
            }
        }
    }

    pub(crate) fn overview_button(&mut self, pressed: bool) {
        let point = self.shell.pointer;
        let now = Instant::now();
        let lines = self.close_lines(point);
        let speed = self.overview_speed();
        let Some(overview) = self.shell.overview.as_mut() else {
            return;
        };
        if overview.filled() {
            overview.pressed = None;
            if !pressed {
                self.end_overview_search();
            }
            return;
        }
        if pressed {
            self.overview_press_down(point, now, lines);
            return;
        }
        let on_close_button = |overview: &Overview, id: WindowId| {
            self.shell
                .windows
                .iter()
                .find(|window| window.id == id)
                .is_some_and(|window| overview.on_close_button(id, window.pose(now), now, point))
        };
        let Some(press) = overview.pressed else {
            return;
        };
        if press.row.is_some() {
            overview.pressed = None;
            self.overview_row_release(false);
            return;
        }
        let on_strip = overview.workspace_at(point).is_some();
        let workspace = overview
            .workspace_at(point)
            .or_else(|| overview.peek_at(point, now));
        let in_view = workspace.is_some_and(|workspace| overview.card_shows(workspace, now));
        overview.waiting = None;
        overview.riding = None;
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
        if self.stream_let_go(press, point, carried) {
            return;
        }
        let Some(overview) = self.shell.overview.as_mut() else {
            return;
        };
        if let (Some(id), Some(_)) = (press.window, press.dragged)
            && press.closes(point, now)
        {
            self.close_dragged(id, carried);
            return;
        }
        overview.mark_closing(false, speed, now);
        if press.one_each {
            self.mobile_let_go(point, workspace);
            return;
        }
        match (press.window, press.dragged, workspace) {
            (Some(id), Some(_), _) => {
                let from = press.from.map(|(from, _)| from);
                // Let go on a picture in the strip, it goes from the hand and
                // grows in its place in the card peeking in, if one does.
                let grows = on_strip && in_view;
                self.drop_on_workspace(id, from, workspace, carried, in_view, grows);
            }
            (_, _, Some(workspace)) => self.overview_workspace(workspace),
            _ => {
                let chosen = overview.place_at(&self.shell.windows, point, now);
                self.close_overview(chosen);
            }
        }
    }

    fn overview_press_down(
        &mut self,
        point: Point<f64, Logical>,
        now: Instant,
        lines: Option<(f64, f64)>,
    ) {
        let one_each = self
            .mobile_output()
            .is_some_and(|output| output_area(&output).to_f64().contains(point));
        let Some(overview) = self.shell.overview.as_mut() else {
            return;
        };
        let windows = &self.shell.windows;
        let closing = overview.closer().filter(|&id| {
            windows
                .iter()
                .find(|window| window.id == id)
                .is_some_and(|window| overview.on_close_button(id, window.pose(now), now, point))
        });
        let mut press = overview.press_at(
            windows,
            &self.shell.workspaces,
            &self.shell.streams,
            (point, now),
            closing,
        );
        press.one_each = one_each;
        press.line = lines.map(|lines| press.line_of(lines));
        // There a window's card is its workspace, pulled whole.
        if one_each && press.card.is_none() {
            press.card = press.window.and_then(|id| {
                let window = windows.iter().find(|window| window.id == id)?;
                Some(window.workspace)
            });
        }
        overview.pressed = Some(press);
    }

    fn mobile_let_go(&mut self, point: Point<f64, Logical>, workspace: Option<WorkspaceId>) {
        if let Some(workspace) = workspace {
            self.overview_workspace(workspace);
            let chosen = self.shell.overview.as_ref().and_then(Overview::selected);
            self.close_overview(chosen);
            return;
        }
        let now = Instant::now();
        let Some(overview) = self.shell.overview.as_ref() else {
            return;
        };
        let on_close_all = self.mobile_output().is_some_and(|output| {
            overview
                .close_all_at(&output, now)
                .is_some_and(|(button, _)| touched(button).contains(point))
        });
        if on_close_all {
            self.close_all();
            return;
        }
        let chosen = overview.place_at(&self.shell.windows, point, now);
        self.close_overview(chosen);
        if chosen.is_none() {
            self.go_home();
        }
    }

    fn close_all(&mut self) {
        let now = Instant::now();
        let speed = self.overview_speed();
        let Some(output) = self.mobile_output() else {
            return;
        };
        let Some(overview) = self.shell.overview.as_mut() else {
            return;
        };
        let Some(view) = overview.views.iter().position(|view| view.output == output) else {
            return;
        };
        let reach = overview.views[view].card(now).size.h;
        overview.cleared = Some(Cleared {
            output,
            down: Animated::at(0.0).toward(-reach, Spring::SMOOTH.at_speed(speed), now),
            since: now,
        });
        let ending: Vec<WindowId> = overview
            .places
            .iter()
            .filter(|place| place.view == view)
            .map(|place| place.id)
            .collect();
        for id in ending {
            if self.attached_to(id).is_none() {
                self.end_app(id);
            }
        }
    }

    fn stream_let_go(
        &mut self,
        press: Press,
        point: Point<f64, Logical>,
        carried: Option<Pose>,
    ) -> bool {
        let now = Instant::now();
        let speed = self.overview_speed();
        let streams = &self.shell.streams;
        let Some(overview) = self.shell.overview.as_mut() else {
            return false;
        };
        if let Some(ending) = overview.stream_close_at(streams, press.at) {
            if overview.stream_close_at(streams, point) == Some(ending)
                && let Some(stream) = streams.of_workspace(ending)
            {
                stream.ask_to_disconnect();
            }
            return true;
        }
        if let Some((asked, answer)) = overview.answer_at(streams, press.at, now) {
            if let Some(answer) = answer.filter(|&answer| {
                overview.answer_at(streams, point, now) == Some((asked, Some(answer)))
            }) {
                if answer == Answer::End
                    && let Some(stream) = streams.of_workspace(asked)
                {
                    stream.end();
                }
                overview.answered(answer, speed, now);
            }
            return true;
        }
        if let (Some(workspace), Some(_)) = (press.card, press.dragged) {
            overview.mark_closing(false, speed, now);
            let stream = streams.of_workspace(workspace);
            let closes = press.closes(point, now);
            let reach = overview.card_reach(workspace, now);
            let away = match stream {
                Some(stream) if closes && stream.question.is_none() => {
                    stream.ask_to_disconnect();
                    None
                }
                _ => closes.then_some(press.toward() * reach),
            };
            let (pulled, follows) = resisted(press.pulled(point), reach);
            let velocity = press.velocity.y * follows;
            let asks = stream.is_some();
            let down = press.toward() * pulled;
            overview.throw(workspace, (down, velocity), (away, asks), speed, now);
            // Away, it waits for the window to go, as one let go to close
            // does. Only a card on a Mobile display is a window's.
            let ending = press.window.filter(|_| closes && !asks);
            if let Some(id) = ending {
                overview.closing = Some((id, now));
                self.end_app(id);
            }
            return true;
        }
        let Some((id, stream)) = press
            .window
            .and_then(|id| Some((id, streams.of_window(&self.shell.windows, id)?)))
        else {
            return false;
        };
        overview.mark_closing(false, speed, now);
        // Carried out of its picture in the strip.
        if press.dragged.is_some() {
            // Its client has the user confirm first, so it goes back to its
            // place instead of waiting to close.
            if press.closes(point, now) {
                stream.ask_to_disconnect();
            }
            let own = stream.workspace;
            self.drop_on_workspace(id, None, own, carried, true, false);
            return true;
        }
        if let Some(window) = self.shell.windows.iter().find(|window| window.id == id)
            && let Some(pose) = overview.pose(id, now, window.pose(now))
        {
            let width = f64::from(window.frame().size.w.max(1));
            return stream.press_lost(pose.frame, pose.frame.size.w / width, point);
        }
        false
    }

    pub(crate) fn overview_workspace(&mut self, workspace: WorkspaceId) {
        if self.shell.workspaces.is_active(workspace) {
            self.close_overview(None);
            return;
        }
        self.activate_workspace(workspace, None);
        let output = self
            .shell
            .workspaces
            .output_of(workspace)
            .map(str::to_owned);
        let front = output.and_then(|output| self.front_on(&output));
        // A card in a Mobile display's app switcher is only looked at: its
        // app is used once chosen.
        let switcher = self.in_app_switcher();
        if !switcher {
            self.focus(front);
        }
        if let Some(overview) = self.shell.overview.as_mut() {
            overview.selected = None;
            overview.waiting = None;
        }
        self.lay_out_overview();
        self.select(if switcher { front } else { self.focused() });
    }

    fn in_app_switcher(&self) -> bool {
        let mobile = self.mobile_output();
        self.shell
            .overview
            .as_ref()
            .zip(mobile)
            .is_some_and(|(overview, mobile)| overview.switcher(&mobile))
    }

    fn drop_on_workspace(
        &mut self,
        id: WindowId,
        from: Option<WorkspaceId>,
        workspace: Option<WorkspaceId>,
        carried: Option<Pose>,
        in_view: bool,
        grows: bool,
    ) {
        let Some(on) = self.shell.window(id).map(|window| window.workspace) else {
            return;
        };
        let shown = self.current_workspace();
        let Some(overview) = self.shell.overview.as_mut() else {
            return;
        };
        let selected = overview.selected;
        overview.flights.retain(|flight| flight.id != id);
        // Laid out again, it goes to its place from where it was let go.
        if let Some(carried) = carried.filter(|_| !grows) {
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
            if let Some(overview) = self.shell.overview.as_mut() {
                overview.landing = Some(id);
            }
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
        if grows {
            self.grow_into_place(id);
        } else if let Some(carried) = carried.filter(|_| !in_view) {
            self.fly_into_picture(id, target, carried);
        }
    }

    fn close_dragged(&mut self, id: WindowId, carried: Option<Pose>) {
        let now = Instant::now();
        let speed = self.overview_speed();
        if let Some(overview) = self.shell.overview.as_mut() {
            overview.flights.retain(|flight| flight.id != id);
            if let Some(carried) = carried {
                overview.flights.push(Flight {
                    id,
                    motion: Motion::new(Kind::Spread, carried, Some(carried), now, f64::INFINITY),
                    carried: true,
                });
            }
            overview.closing = Some((id, now));
            overview.mark_closing(true, speed, now);
        }
        self.close(id);
    }

    fn back_from_closing(&mut self, now: Instant) {
        let speed = self.overview_speed();
        let Some(overview) = self.shell.overview.as_mut() else {
            return;
        };
        // Cards Close All threw up whose apps keep their windows come back.
        if let Some(cleared) = overview.cleared.as_mut()
            && now.saturating_duration_since(cleared.since) >= CLOSE_WAIT
        {
            if cleared.down.target() != 0.0 {
                cleared.down = cleared
                    .down
                    .toward(0.0, Spring::SMOOTH.at_speed(speed), now);
            } else if cleared.down.done(now) {
                overview.cleared = None;
            }
        }
        let Some((id, since)) = overview.closing else {
            return;
        };
        if now.saturating_duration_since(since) < CLOSE_WAIT {
            return;
        }
        overview.closing = None;
        overview.mark_closing(false, speed, now);
        let workspace = self
            .shell
            .windows
            .iter()
            .find(|window| window.id == id)
            .map(|window| window.workspace);
        if overview
            .thrown
            .as_ref()
            .is_some_and(|thrown| Some(thrown.workspace) == workspace)
        {
            overview.answered(Answer::Keep, speed, now);
        }
        // Laid out again, it goes to its place from where it is held.
        for flight in &mut overview.flights {
            if flight.id == id {
                flight.carried = false;
            }
        }
        let selected = overview.selected;
        self.spread_again(selected);
    }

    fn close_lines(&self, point: Point<f64, Logical>) -> Option<(f64, f64)> {
        let area = output_area(&self.output_at(point)?).to_f64();
        Some((
            area.loc.y + area.size.h * CLOSE_LINE,
            area.loc.y + area.size.h * (1.0 - CLOSE_LINE),
        ))
    }

    fn grow_into_place(&mut self, id: WindowId) {
        let now = Instant::now();
        let speed = self.spread_speed();
        let reduced = self.shell.desktop.animations.reduced;
        let Some(place) = self
            .shell
            .overview
            .as_mut()
            .and_then(|overview| overview.places.iter_mut().find(|place| place.id == id))
        else {
            return;
        };
        let to = placed_pose(place.frame.to_f64());
        let middle = to.frame.loc + to.frame.size.downscale(2.0).to_point();
        let from = Pose {
            frame: Rectangle::new(middle, (1.0, 1.0).into()),
            ..to
        };
        place.motion = Motion::new(Kind::Spread, from, Some(to), now, speed).calmed(reduced);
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

    fn start_riding(&mut self, workspace: WorkspaceId, now: Instant) {
        let Some(overview) = self.shell.overview.as_mut() else {
            return;
        };
        if overview.dragged().is_none() {
            return;
        }
        overview.riding = overview
            .views
            .iter()
            .find(|view| view.index(workspace).is_some())
            .map(|view| Riding {
                output: view.output.clone(),
                workspace,
                offset: view.offset_at(now),
                moved: 0.0,
            });
    }

    /// Takes the pointer along with the row as it slides, so that it stays
    /// over the same spot of the workspace it waited on, and with it the
    /// window it holds; moved off that workspace's card, as up to the
    /// strip, it is left where it is put.
    fn ride(&mut self, now: Instant) {
        let pointer = self.shell.pointer;
        let Some(overview) = self.shell.overview.as_mut() else {
            return;
        };
        let (progress, reduced) = (overview.progress(now), overview.reduced);
        let Some(riding) = overview.riding.as_mut() else {
            return;
        };
        let Some(view) = overview
            .views
            .iter()
            .find(|view| view.output == riding.output)
        else {
            overview.riding = None;
            return;
        };
        let along = -(view.offset_at(now) - riding.offset) * view.pitch(now);
        let area = output_area(&riding.output).to_f64();
        let x =
            (pointer.x + along - riding.moved).clamp(area.loc.x, area.loc.x + area.size.w - 1.0);
        let on_card = view
            .cards(progress, reduced, now)
            .iter()
            .any(|card| card.workspace == riding.workspace && card.frame.contains((x, pointer.y)));
        if !on_card {
            overview.riding = None;
            return;
        }
        riding.moved += x - pointer.x;
        if view.offset.done(now) {
            overview.riding = None;
        }
        if (x - pointer.x).abs() > f64::EPSILON {
            self.pointer_moved((x, pointer.y).into(), InputTime::now());
        }
    }

    pub(crate) fn draw_overview(&mut self) {
        let now = Instant::now();
        let due = self.shell.overview.as_ref().and_then(|overview| {
            let (workspace, since) = overview.waiting?;
            (now.duration_since(since) >= CARRY_WAIT).then_some(workspace)
        });
        if let Some(workspace) = due {
            self.start_riding(workspace, now);
            self.overview_workspace(workspace);
        }
        self.ride(now);
        self.back_from_closing(now);
        if let Some(overview) = self.shell.overview.as_mut()
            && overview.landing(now).is_none()
        {
            overview.landing = None;
        }
        // What is under the pointer is found again as windows move under it
        // without it moving.
        if !self.pointer_away
            && self
                .shell
                .overview
                .as_ref()
                .is_some_and(|overview| overview.pressed.is_none())
        {
            self.overview_hover(self.shell.pointer);
        }
        let Some(mut overview) = self.shell.overview.take_if(|overview| overview.active) else {
            return;
        };
        overview
            .flights
            .retain(|flight| flight.carried || !flight.motion.done(now));
        let flying = overview.flying();
        self.lay_out_strip(&mut overview);
        let icons = self.backend.gpu().assets.theme_icons.taken();
        for thumbnail in &mut overview.strip {
            let stamp = workspace_stamp(&self.shell, thumbnail, &flying, icons);
            if thumbnail.drawn == Some(stamp) {
                continue;
            }
            let scale = thumbnail.output.current_scale();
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
        let mobile = self.mobile_output();
        for output in &self.shell.outputs {
            if mobile.as_ref() == Some(output) {
                continue;
            }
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
                        mark: Id::new(),
                        drawn: None,
                    },
                });
            }
        }
    }

    pub(crate) fn overview_key(&mut self, keysym: Keysym, typed: Option<char>) {
        if self.overview_search_key(keysym, typed) {
            return;
        }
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

    pub(crate) fn overview_speed(&self) -> f64 {
        let pace = self.shell.desktop.animations.pace();
        if self.mobile_output().is_some() {
            pace * crate::mobile::PACE
        } else {
            pace
        }
    }

    fn card_of(&self, output: &Output, strip: bool) -> Rectangle<f64, Logical> {
        if self.mobile_output().as_ref() == Some(output) {
            return mobile_card(usable_area(output), self.card_bottom_room(output));
        }
        let size = output_area(output).size;
        card(
            usable_area(output),
            size,
            strip,
            self.card_bottom_room(output),
        )
    }

    /// How far the cards keep above the foot of `output`, past what layer
    /// surfaces exclude: a margin, and more where the dock's plate reaches
    /// higher, so that it stays outside the cards and a stream's chip under
    /// its card.
    fn card_bottom_room(&self, output: &Output) -> f64 {
        let margin = f64::from(layout::MARGIN);
        let there = crate::layers::map_of(output)
            .layers()
            .any(|layer| layer.namespace() == "dock");
        if self.shell.dock_reach <= 0 || !there || self.shell.overview_hides("dock") {
            return margin;
        }
        let streamed = (self.shell.workspaces.row(&output.name()))
            .is_some_and(|row| row.ordinary() < row.ids().len());
        let gap = if streamed {
            layout::CARD_GAP.max(CHIP_ROOM)
        } else {
            layout::CARD_GAP
        };
        let (area, usable) = (output_area(output), usable_area(output));
        let excluded = (area.loc.y + area.size.h) - (usable.loc.y + usable.size.h);
        margin.max(f64::from(self.shell.dock_reach - excluded) + gap)
    }

    pub(crate) fn dock_reach_request(&mut self, reach: i32) -> crate::control::Response {
        if self.shell.dock_reach != reach {
            self.shell.dock_reach = reach;
            if self.overview_active() {
                self.lay_out_overview();
            }
        }
        crate::control::Response::Done
    }

    fn lay_out_card(
        &self,
        workspace: WorkspaceId,
        windows: Vec<(WindowId, Rectangle<i32, Logical>)>,
        (frame, one_each): (Rectangle<f64, Logical>, bool),
    ) -> (Vec<Spread>, Vec<Spread>) {
        if one_each {
            return self.fill_card(windows, frame);
        }
        if self.shell.streams.of_workspace(workspace).is_none() {
            return self.spread_over(windows, inside(frame));
        }
        let card = frame.to_i32_round();
        let placed = windows.into_iter().map(|(id, _)| (id, card, 0)).collect();
        (placed, Vec::new())
    }

    fn fill_card(
        &self,
        windows: Vec<(WindowId, Rectangle<i32, Logical>)>,
        frame: Rectangle<f64, Logical>,
    ) -> (Vec<Spread>, Vec<Spread>) {
        let card = frame.to_i32_round();
        let display = self.mobile_output().map(|output| output_area(&output));
        let (dialogs, windows): (Vec<_>, Vec<_>) = windows
            .into_iter()
            .partition(|&(id, _)| self.attached_to(id).is_some());
        let placed: Vec<Spread> = windows
            .into_iter()
            .map(|(id, real)| {
                let centred = self
                    .shell
                    .window(id)
                    .is_some_and(|window| window.held_centred);
                match display.filter(|_| centred) {
                    Some(display) => (id, as_in_card(real, display, frame), 0),
                    None => (id, card, 0),
                }
            })
            .collect();
        let over_parents = dialogs
            .into_iter()
            .filter_map(|(id, dialog)| {
                let parent = self.attached_to(id)?;
                let real = self.shell.window(parent)?.frame();
                let (_, at, _) = placed.iter().find(|(placed, ..)| *placed == parent)?;
                Some((id, over_placed_parent(dialog, real, *at), 0))
            })
            .collect();
        (placed, over_parents)
    }

    fn spread_over(
        &self,
        windows: Vec<(WindowId, Rectangle<i32, Logical>)>,
        area: Rectangle<i32, Logical>,
    ) -> (Vec<Spread>, Vec<Spread>) {
        let (dialogs, windows): (Vec<_>, Vec<_>) = windows
            .into_iter()
            .partition(|&(id, _)| self.attached_to(id).is_some());
        let placed = lay_out(&windows, area);
        let over_parents = dialogs
            .into_iter()
            .filter_map(|(id, dialog)| {
                let parent = self.attached_to(id)?;
                let (_, placed, row) = placed.iter().find(|(placed, ..)| *placed == parent)?;
                let real = self.shell.window(parent)?.frame();
                Some((id, over_placed_parent(dialog, real, *placed), *row))
            })
            .collect();
        (placed, over_parents)
    }

    fn windows_in_card(
        &self,
        workspace: WorkspaceId,
        shown: bool,
        area: Rectangle<i32, Logical>,
    ) -> Vec<(WindowId, Rectangle<i32, Logical>)> {
        self.shell
            .windows
            .iter()
            .filter(|window| {
                if window.sticky {
                    shown
                        && self.shell.shows(window)
                        && area.to_f64().contains(center(window.frame()))
                } else {
                    window.workspace == workspace && window.shown()
                }
            })
            .map(|window| (window.id, window.frame()))
            .collect()
    }

    fn lay_out_overview(&mut self) {
        let now = Instant::now();
        let speed = self.spread_speed();
        let mut laid = Vec::new();
        let mut views = Vec::new();
        let mobile = self.mobile_output();
        let mut labelled = Vec::new();
        for output in &self.shell.outputs {
            let Some(row) = self.shell.workspaces.row(&output.name()) else {
                continue;
            };
            let one_each = mobile.as_ref() == Some(output);
            let area = output_area(output);
            let frame = self.card_of(output, row.ids().len() > 1 && !one_each);
            let view = views.len();
            let labelled_before = labelled.len();
            for &workspace in row.ids() {
                let shown = workspace == row.active();
                let windows = self.windows_in_card(workspace, shown, area);
                if one_each
                    && let Some(&(own, _)) = windows
                        .iter()
                        .find(|&&(id, _)| self.attached_to(id).is_none())
                {
                    labelled.push((workspace, own, frame.size.w));
                }
                let first = laid.len();
                let (placed, over_parents) =
                    self.lay_out_card(workspace, windows, (frame, one_each));
                let group = first..first + placed.len();
                laid.extend(
                    placed
                        .into_iter()
                        .chain(over_parents)
                        .map(|(id, frame, row)| (id, frame, group.clone(), row, workspace, view)),
                );
            }
            let closes_all = one_each && labelled.len() > labelled_before;
            let ids = row.ids().to_vec();
            let mut view = View::new(output.clone(), ids, row.active(), frame, closes_all);
            view.one_each = one_each;
            views.push(view);
        }
        let Some(mut overview) = self.shell.overview.take() else {
            return;
        };
        self.label_cards(&mut overview, &labelled);
        for view in &mut views {
            if let Some(old) = overview.views.iter().find(|old| old.output == view.output) {
                view.follows(old, now, speed);
            }
        }
        overview.views = views;
        self.lay_out_strip(&mut overview);
        let old = std::mem::take(&mut overview.places);
        for (id, frame, group, row, workspace, view) in laid {
            let Some(window) = self.shell.windows.iter().find(|window| window.id == id) else {
                continue;
            };
            let rest = window.pose(now);
            let to = placed_pose(frame.to_f64());
            let shown = overview.views[view].active == workspace;
            // Windows there when it opens go from where they are as it
            // opens, not by a motion of their own; one let go is where it
            // was let go, in the card it goes to.
            let from = overview
                .flight_pose(id, now, rest)
                .map(|mut pose| {
                    pose.frame.loc.x -= overview.views[view].shift(
                        workspace,
                        overview.progress(now),
                        overview.fades(&overview.views[view]),
                        now,
                    );
                    pose
                })
                .or_else(|| {
                    old.iter()
                        .find(|place| place.id == id)
                        .map(|place| place.motion.pose(now, rest))
                })
                .unwrap_or(if overview.laid && shown { rest } else { to });
            // A window in the hand stays where the hand has it.
            let to = if overview.dragged() == Some(id) {
                from
            } else {
                to
            };
            overview.places.push(Place {
                id,
                frame,
                laid_from: window.frame().size,
                group,
                row,
                workspace,
                view,
                motion: Motion::new(Kind::Spread, from, Some(to), now, speed),
            });
        }
        overview.laid = true;
        self.shell.overview = Some(overview);
    }

    fn label_cards(&self, overview: &mut Overview, labelled: &[(WorkspaceId, WindowId, f64)]) {
        let font = &self.shell.desktop.look.title_font;
        let typesetter = &self.shell.typesetter;
        if labelled.is_empty() {
            overview.no_apps.get_or_insert_with(|| {
                set_title(typesetter, &tr!("no-running-apps"), font, WHITE_INK)
            });
        } else {
            overview.no_apps = None;
            overview
                .close_all
                .get_or_insert_with(|| set_title(typesetter, &tr!("close-all"), font, WHITE_INK));
        }
        let mut old = std::mem::take(&mut overview.labels);
        for &(workspace, id, width) in labelled {
            let Some(window) = self.shell.window(id) else {
                continue;
            };
            let app_id = window.app_id();
            if let Some(index) = old
                .iter()
                .position(|label| label.window == id && label.app_id == app_id)
            {
                let mut label = old.swap_remove(index);
                label.workspace = workspace;
                overview.labels.push(label);
                continue;
            }
            let entry = self.desktop_entry(&app_id);
            let read = |key: &str| {
                entry
                    .as_ref()?
                    .locale_string("Desktop Entry", key, None)
                    .ok()
                    .map(String::from)
                    .filter(|text| !text.is_empty())
            };
            let icon = window
                .toplevel()
                .and_then(|toplevel| icon_of(toplevel.wl_surface())?.name.clone())
                .or_else(|| read("Icon"))
                .unwrap_or_else(|| "application-x-executable".to_owned());
            let name = read("Name")
                .or_else(|| Some(window.title()).filter(|title| !title.is_empty()))
                .unwrap_or_else(|| app_id.clone());
            let room = (width - LABEL_ICON - LABEL_ICON_GAP).max(1.0);
            let name = self.shell.typesetter.set(
                &one_line(&name),
                &self.shell.desktop.look.title_font,
                Some(room),
            );
            overview.labels.push(CardLabel {
                workspace,
                window: id,
                app_id,
                icon,
                name,
                icon_id: Id::new(),
            });
        }
    }

    fn select(&mut self, id: Option<WindowId>) {
        // A window waiting on its modal dialog is picked as the dialog, which
        // stays over it.
        let id = id.map(|mut id| {
            while let Some(dialog) = self
                .shell
                .windows
                .iter()
                .find(|window| self.attached_to(window.id) == Some(id))
            {
                id = dialog.id;
            }
            id
        });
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
        let held = overview.dragged();
        for (changed, lifted) in [(previous, false), (id, true)] {
            // A window in the hand stays where the hand has it.
            if changed.is_some() && changed == held {
                continue;
            }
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
            let lifts = overview.lifts(window.id);
            let place = &mut overview.places[index];
            let from = place.motion.pose(now, window.pose(now));
            let frame = if lifted && lifts {
                lift(place.frame.to_f64())
            } else {
                place.frame.to_f64()
            };
            place.motion = Motion::new(Kind::Spread, from, Some(placed_pose(frame)), now, speed);
        }
        overview.title = id
            .filter(|&id| overview.lifts(id))
            .and_then(|id| self.shell.windows.iter().find(|window| window.id == id))
            .map(Window::title)
            .filter(|title| !title.is_empty())
            .map(|title| set_title(&self.shell.typesetter, &title, &look.title_font, WHITE_INK));
    }
}

impl Shell {
    /// Whether the overview hides a layer surface of `namespace` while it
    /// is open: the shell's top bar or dock, or the desktop's icons, when the
    /// settings have it so.
    pub fn overview_hides(&self, namespace: &str) -> bool {
        let behaviour = self.desktop.behaviour;
        match namespace {
            "panel" => behaviour.overview_hides_top_bar,
            "dock" => behaviour.overview_hides_dock,
            crate::layers::DESKTOP_ICONS => !behaviour.overview_shows_desktop_icons,
            _ => false,
        }
    }

    /// How far a layer surface of `namespace` on `output` shows at `now`,
    /// faded out as far as the overview is shown when it hides it.
    pub fn layer_shown(&self, namespace: &str, output: &Output, now: Instant) -> f32 {
        let alpha = self.layer_alpha(namespace, output, now);
        match &self.overview {
            Some(overview) if self.overview_hides(namespace) => {
                (1.0 - overview.progress(now) as f32) * alpha
            }
            _ => alpha,
        }
    }

    /// How far a layer surface of `namespace` on `output` over a fullscreen
    /// window shows at `now`: as far as the overview over the window is
    /// shown, unless it hides it.
    pub fn layer_uncovered(&self, namespace: &str, output: &Output, now: Instant) -> f32 {
        match &self.overview {
            Some(overview) if !self.overview_hides(namespace) => {
                overview.progress(now) as f32 * self.layer_alpha(namespace, output, now)
            }
            _ => 0.0,
        }
    }
}

fn touched(button: Rectangle<f64, Logical>) -> Rectangle<f64, Logical> {
    let grown = (FINGERTIP - button.size.h).max(0.0) / 2.0;
    Rectangle::new(
        (button.loc.x - grown, button.loc.y - grown).into(),
        (button.size.w + 2.0 * grown, button.size.h + 2.0 * grown).into(),
    )
}

fn resisted(raw: f64, reach: f64) -> (f64, f64) {
    let (raw, reach) = (raw.max(0.0), reach.max(1.0));
    let follows = reach / (raw + reach);
    (raw * follows, follows * follows)
}

fn workspace_stamp(
    shell: &Shell,
    thumbnail: &WorkspaceThumbnail,
    flying: &[WindowId],
    icons: u64,
) -> u64 {
    let mut hasher = DefaultHasher::new();
    let size = thumbnail.frame.size;
    let scale = thumbnail.output.current_scale();
    (size.w.to_bits(), size.h.to_bits(), scale.to_bits(), icons).hash(&mut hasher);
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
fn toward_close(
    pose: Pose,
    at: Point<f64, Logical>,
    pointer: Point<f64, Logical>,
    line: Option<f64>,
) -> Pose {
    let Some(line) = line.filter(|&line| line > at.y) else {
        return pose;
    };
    let near = ((pointer.y - at.y) / (line - at.y)).clamp(0.0, 1.0);
    let scale = 1.0 - (1.0 - CLOSE_SHRINK) * near;
    Pose {
        frame: Rectangle::new(
            pointer + (pose.frame.loc - pointer).upscale(scale),
            pose.frame.size.upscale(scale),
        ),
        ..pose
    }
}

pub fn close_button(frame: Rectangle<f64, Logical>) -> Rectangle<f64, Logical> {
    let middle = Point::from((frame.loc.x + frame.size.w, frame.loc.y));
    Rectangle::new(
        middle - Point::from((CLOSE_SIZE / 2.0, CLOSE_SIZE / 2.0)),
        (CLOSE_SIZE, CLOSE_SIZE).into(),
    )
}

type Spread = (WindowId, Rectangle<i32, Logical>, usize);

fn as_in_card(
    real: Rectangle<i32, Logical>,
    display: Rectangle<i32, Logical>,
    card: Rectangle<f64, Logical>,
) -> Rectangle<i32, Logical> {
    let scale = card.size.w / f64::from(display.size.w.max(1));
    let offset = (real.loc - display.loc).to_f64().upscale(scale);
    Rectangle::new(card.loc + offset, real.size.to_f64().upscale(scale)).to_i32_round()
}

fn over_placed_parent(
    dialog: Rectangle<i32, Logical>,
    parent: Rectangle<i32, Logical>,
    placed: Rectangle<i32, Logical>,
) -> Rectangle<i32, Logical> {
    let scale = f64::from(placed.size.w) / f64::from(parent.size.w.max(1));
    let offset = (dialog.loc - parent.loc).to_f64().upscale(scale);
    Rectangle::new(
        placed.loc + offset.to_i32_round(),
        dialog.size.to_f64().upscale(scale).to_i32_round(),
    )
}
