//! A client's toplevel window, as Meridian manages it.

use std::{fmt, sync::Arc};

use serde::{Deserialize, Serialize};
use smithay::{
    backend::renderer::{buffer_has_alpha, element::Id, utils::RendererSurfaceStateUserData},
    desktop::Window as SurfaceWindow,
    output::Output,
    reexports::{
        wayland_protocols::xdg::shell::server::xdg_toplevel::State as XdgState,
        wayland_server::{Resource, protocol::wl_surface::WlSurface},
    },
    utils::{Logical, Point, Rectangle, Size},
    wayland::{
        compositor::with_states,
        shell::xdg::{
            SurfaceCachedState, ToplevelSurface, XdgToplevelSurfaceData, dialog::ToplevelDialogHint,
        },
        xdg_toplevel_tag::XdgToplevelTagSurfaceData,
    },
};

use crate::{
    animation::{Animated, Motion, Pose},
    control::Image,
    glass::glass_of,
    grabs::Edges,
    render::{lamp::Lamp, shadow::SliceIds, snapshot::Reshaped},
    tiling::{Fit, TILED, Tile},
    titlebar::{self, Titlebar},
    workspaces::WorkspaceId,
};

/// Frames are rounded to what libadwaita windows use.
pub const CORNER_RADIUS: i32 = 15;
const SMALLEST: i32 = 32;

/// The middle of a box.
pub fn center(rect: Rectangle<i32, Logical>) -> Point<f64, Logical> {
    let rect = rect.to_f64();
    rect.loc + Point::from((rect.size.w / 2.0, rect.size.h / 2.0))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WindowId(pub u32);

impl fmt::Display for WindowId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// A window as Meridian placed it as it opened: where its top left was put,
/// and what of it stays put while its client resizes it.
#[derive(Debug, Clone, Copy)]
pub struct Opened {
    pub at: Point<i32, Logical>,
    pub anchor: Anchor,
}

#[derive(Debug, Clone, Copy)]
pub enum Anchor {
    /// Centered, around this middle.
    Middle(Point<i32, Logical>),
    /// Cascaded, from this top left.
    TopLeft(Point<i32, Logical>),
}

#[derive(Debug)]
pub struct Window {
    pub id: WindowId,
    pub surface: SurfaceWindow,
    /// Top left of the frame, titlebar included, in the layout.
    pub location: Point<i32, Logical>,
    pub mapped: bool,
    pub minimized: bool,
    /// Moved aside to show the desktop; not minimized, so the dock and the
    /// tiles go on as they are.
    pub aside: bool,
    /// A terminal hidden while a window opened from it takes its place.
    pub swallowed: bool,
    /// The terminal whose place it took, given back as it closes.
    pub in_place_of: Option<WindowId>,
    pub workspace: WorkspaceId,
    /// Kept over the windows that are not.
    pub above: bool,
    /// Shown on every workspace.
    pub sticky: bool,
    /// Asked to be raised without input from the user, which marks it
    /// until it has the focus.
    pub attention: bool,
    /// One of Meridian's password prompts, black in every capture.
    pub prompt: bool,
    /// How much of what is behind shows through, from a window rule.
    pub opacity: f32,
    /// A browser's video, kept in a corner.
    pub picture_in_picture: bool,
    pub activated: bool,
    /// Meridian draws its frame: the client asked for that, or a rule says.
    pub decorated: bool,
    /// The client asked for server-side decorations.
    pub wants_frame: bool,
    /// Made by an X11 app, through the satellite.
    pub x11: bool,
    /// A rule's word on Meridian's shadow and corners for it.
    pub shadow: Option<bool>,
    /// A rule keeps the titlebar off its frame.
    pub titlebar_off: bool,
    /// Placed on its first map, and left where the user put it afterwards.
    pub placed: bool,
    /// What of an output it lies over.
    pub fit: Fit,
    /// The output it is fullscreen on, over whatever it fits.
    pub fullscreen_on: Option<Output>,
    /// The frame it floats at, kept while it is fitted to an output, and
    /// out of that until its client has taken the size again.
    pub floating: Option<Rectangle<i32, Logical>>,
    /// Tiled or maximized with room around it, so it keeps its corners and
    /// shadow.
    pub gapped: bool,
    /// The output it lies bare over all of, as a game in a borderless window
    /// does: square, and in front of the panels as a fullscreen window is.
    pub covering: Option<Output>,
    pub titlebar: Titlebar,
    pub ids: ElementIds,
    pub motion: Option<Motion>,
    /// While its frame is being resized from some edges: those, and the frame
    /// when it began, whose opposite edges stay where they were.
    pub resize_anchor: Option<(Edges, Rectangle<i32, Logical>)>,
    /// Where Meridian placed it as it opened, kept inside the room on its
    /// output as its client resizes it, until something else places it.
    pub opened: Option<Opened>,
    /// How far it looks the window in use, from 0 to 1: on its way while
    /// the focus changes.
    pub in_use: Animated,
    /// How far it is dimmed under a modal dialog of its own, from 0 to 1.
    pub dimmed: Animated,
    /// How far its close, maximize and minimize buttons answer the
    /// pointer: 1 under it, 2 pressed.
    pub buttons: [Animated; 3],
    /// How many times its surfaces committed, which tells a capture of it
    /// whether there is anything new.
    pub commits: u64,
    /// How many times it was minimized, and a picture of it as it was the
    /// last time.
    pub minimizations: u64,
    pub preview: Option<Arc<Image>>,
    /// Where a dock shows the window's icon: on one of its surfaces, and
    /// where on it.
    pub icon: Option<(WlSurface, Rectangle<i32, Logical>)>,
    /// A picture of it bending into that icon or out of it, while it does.
    pub lamp: Option<Lamp>,
    /// A picture of it as it was before it was reshaped, fading out over
    /// what its client draws at the new size while the reshape plays.
    pub reshaped: Option<Reshaped>,
}

/// What the parts Meridian draws around a window are known by from frame to
/// frame, so that only what changes is drawn again.
#[derive(Debug)]
pub struct ElementIds {
    /// The shadow of the window unfocused, then focused.
    pub shadow: [SliceIds; 2],
    pub dim: Id,
    pub titlebar: Id,
    /// The icons of the close, maximize and minimize buttons.
    pub buttons: [Id; 3],
    /// What a capture shows in its place, and of its picture in the
    /// overview's strip or the switcher, when it is kept out of captures.
    pub blackout: Id,
    pub blackout_picture: Id,
}

impl Default for ElementIds {
    fn default() -> Self {
        Self {
            shadow: std::array::from_fn(|_| std::array::from_fn(|_| Id::new())),
            dim: Id::new(),
            titlebar: Id::new(),
            buttons: std::array::from_fn(|_| Id::new()),
            blackout: Id::new(),
            blackout_picture: Id::new(),
        }
    }
}

impl Window {
    pub fn new(id: WindowId, toplevel: ToplevelSurface, workspace: WorkspaceId) -> Self {
        Self {
            id,
            surface: SurfaceWindow::new_wayland_window(toplevel),
            location: Point::default(),
            mapped: false,
            minimized: false,
            aside: false,
            swallowed: false,
            in_place_of: None,
            workspace,
            above: false,
            sticky: false,
            attention: false,
            prompt: false,
            opacity: 1.0,
            picture_in_picture: false,
            activated: false,
            decorated: false,
            wants_frame: false,
            x11: false,
            shadow: None,
            titlebar_off: false,
            placed: false,
            fit: Fit::Floating,
            fullscreen_on: None,
            floating: None,
            gapped: false,
            covering: None,
            titlebar: Titlebar::default(),
            ids: ElementIds::default(),
            motion: None,
            resize_anchor: None,
            opened: None,
            in_use: Animated::at(0.0),
            dimmed: Animated::at(0.0),
            buttons: [Animated::at(0.0); 3],
            commits: 0,
            minimizations: 0,
            preview: None,
            icon: None,
            lamp: None,
            reshaped: None,
        }
    }

    pub fn toplevel(&self) -> &ToplevelSurface {
        self.surface.toplevel().expect("only Wayland windows")
    }

    pub fn wl_surface(&self) -> &WlSurface {
        self.toplevel().wl_surface()
    }

    /// Mapped and neither minimized nor aside: on screen, and taking input,
    /// when its workspace is the one shown.
    pub fn shown(&self) -> bool {
        self.mapped && !self.minimized && !self.aside && !self.swallowed
    }

    /// Drawn: shown, or still on its way to minimized or aside.
    pub fn drawn(&self) -> bool {
        self.mapped
            && !self.swallowed
            && ((!self.minimized && !self.aside) || self.motion.is_some())
    }

    /// The window as it is, at rest.
    pub fn rest_pose(&self) -> Pose {
        Pose::at(self.frame(), !self.square())
    }

    /// The window as it is once the client has taken the size last asked of
    /// it.
    pub fn target_pose(&self) -> Pose {
        Pose::at(self.target_frame(), !self.square())
    }

    /// Where the window shows at `now`.
    pub fn pose(&self, now: std::time::Instant) -> Pose {
        match &self.motion {
            Some(motion) => motion.pose(now, self.target_pose()),
            None => self.rest_pose(),
        }
    }

    /// Sets out on `motion` at the speed it shows going at, when it is on
    /// its way already.
    pub fn set_out(&mut self, motion: Option<&Motion>) {
        let now = std::time::Instant::now();
        let rate = self.motion.map(|going| going.rate(now, self.target_pose()));
        self.motion = motion.map(|motion| match rate {
            Some(rate) => motion.carrying(rate, now),
            None => *motion,
        });
    }

    /// Whether the client has taken the size last asked of it.
    pub fn caught_up(&self) -> bool {
        let toplevel = self.toplevel();
        let asked = toplevel.with_pending_state(|state| state.size);
        let taken = toplevel.with_committed_state(|state| state.and_then(|state| state.size));
        asked == taken
    }

    /// Where the frame goes once the client has taken the size last asked of
    /// it.
    pub fn target_frame(&self) -> Rectangle<i32, Logical> {
        let toplevel = self.toplevel();
        let asked = toplevel.with_pending_state(|state| state.size);
        let taken = toplevel.with_committed_state(|state| state.and_then(|state| state.size));
        let size = match asked {
            Some(size) if asked != taken => size,
            _ => self.surface.geometry().size,
        };
        Rectangle::new(
            self.location,
            (size.w, size.h + self.titlebar_height()).into(),
        )
    }

    /// Where the frame goes resized by hand, once the client takes the size
    /// last asked of it.
    pub fn asked_frame(&self) -> Rectangle<i32, Logical> {
        let asked = self.toplevel().with_pending_state(|state| state.size);
        match (self.resize_anchor, asked) {
            (Some((edges, grabbed)), Some(size)) => {
                let size = Size::from((size.w, size.h + self.titlebar_height()));
                Rectangle::new(edges.anchored(grabbed, size), size)
            }
            _ => self.frame(),
        }
    }

    /// Where the client's window is asked to be while it fills a tile.
    pub fn asked_content(&self) -> Option<Rectangle<i32, Logical>> {
        self.tile()?;
        let size = self.toplevel().with_pending_state(|state| state.size)?;
        Some(Rectangle::new(self.content_origin(), size))
    }

    /// Being resized by hand.
    pub fn resizing(&self) -> bool {
        self.has_state(XdgState::Resizing)
    }

    /// The part of an output it is tiled over.
    pub fn tile(&self) -> Option<Tile> {
        match self.fit {
            Fit::Tiled { tile, .. } => Some(tile),
            _ => None,
        }
    }

    pub fn maximized(&self) -> bool {
        matches!(self.fit, Fit::Maximized { .. })
    }

    pub fn fullscreen(&self) -> bool {
        self.fullscreen_on.is_some()
    }

    /// Filling an output, so its edges are not the user's to drag.
    pub fn fills(&self) -> bool {
        self.maximized() || self.fullscreen()
    }

    /// Fitted, and fullscreen, on another output, as it is on this one.
    pub fn move_fit_to(&mut self, output: &Output) {
        self.fit = self.fit.on(output);
        if self.fullscreen_on.is_some() {
            self.fullscreen_on = Some(output.clone());
        }
    }

    /// The output it is fullscreen on, else the one it is fitted to.
    pub fn filling(&self) -> Option<&Output> {
        self.fullscreen_on.as_ref().or(self.fit.output())
    }

    /// Drawing nothing around its window, neither Meridian's frame nor a
    /// shadow of its own, as games do.
    pub fn bare(&self) -> bool {
        !self.decorated && self.surface.geometry().loc == Point::default()
    }

    /// Over all of `output`, in front of its panels: fullscreen on it, or
    /// covering it.
    pub fn covers(&self, output: &Output) -> bool {
        self.fullscreen_on.as_ref() == Some(output) || self.covering.as_ref() == Some(output)
    }

    /// Filling an output or tiled on it: square against its edges, and
    /// dragged away, back to its own size.
    pub fn fitted(&self) -> bool {
        self.fit != Fit::Floating || self.fullscreen()
    }

    /// Given Meridian's shadow and corners: every window framed or tiled,
    /// and otherwise as a rule says, or every one but those drawing their
    /// own shape: one with glass of its own, whose panes are as round as
    /// the client has them and which draws its own shadow, and an X11
    /// window with clear pixels and no frame, as launchers with ornate
    /// edges are.
    pub fn gets_shadow(&self) -> bool {
        // Fitted ones even with glass of their own: some clients take the
        // size asked of them only while tiled.
        if self.decorated || self.fit != Fit::Floating {
            return true;
        }
        self.shadow.unwrap_or_else(|| {
            glass_of(self.wl_surface()).is_none()
                && !(self.x11 && !self.wants_frame && self.has_alpha())
        })
    }

    fn has_alpha(&self) -> bool {
        with_states(self.wl_surface(), |states| {
            let data = states.data_map.get::<RendererSurfaceStateUserData>()?;
            buffer_has_alpha(data.lock().ok()?.buffer()?)
        })
        .unwrap_or(false)
    }

    /// Tells the client whether it is maximized and fullscreen, and that it
    /// is tiled on every edge when it gets Meridian's shadow and corners,
    /// for it to draw square, with no shadow or margin of its own around
    /// it. True when any of that changed.
    pub fn tell_states(&self) -> bool {
        let tiled = self.gets_shadow();
        let told = [
            (XdgState::Maximized, self.maximized()),
            (XdgState::Fullscreen, self.fullscreen()),
        ]
        .into_iter()
        .chain(TILED.map(|edge| (edge, tiled)));
        self.toplevel().with_pending_state(|state| {
            let mut changed = false;
            for (told, on) in told {
                changed |= state.states.contains(told) != on;
                if on {
                    state.states.set(told);
                } else {
                    state.states.unset(told);
                }
            }
            changed
        })
    }

    /// Square, without a shadow: fullscreen or covering an output, or
    /// fitted to one without room around it.
    pub fn square(&self) -> bool {
        self.fullscreen() || self.covering.is_some() || (self.fit != Fit::Floating && !self.gapped)
    }

    fn has_state(&self, state: XdgState) -> bool {
        self.toplevel()
            .with_pending_state(|pending| pending.states.contains(state))
    }

    pub fn titlebar_height(&self) -> i32 {
        if self.fullscreen() {
            0
        } else {
            self.framed_titlebar_height()
        }
    }

    /// The titlebar's height out of fullscreen.
    pub fn framed_titlebar_height(&self) -> i32 {
        if self.decorated && !self.titlebar_off {
            titlebar::HEIGHT
        } else {
            0
        }
    }

    /// The window without what the client draws outside its geometry, and the
    /// titlebar above it when there is one, in the layout.
    pub fn frame(&self) -> Rectangle<i32, Logical> {
        let size = self.surface.geometry().size;
        Rectangle::new(
            self.location,
            (size.w, size.h + self.titlebar_height()).into(),
        )
    }

    /// Where the client's window geometry starts, in the layout.
    pub fn content_origin(&self) -> Point<i32, Logical> {
        self.location + Point::from((0, self.titlebar_height()))
    }

    pub fn title(&self) -> String {
        self.role_attribute(|data| data.title.clone())
            .unwrap_or_default()
    }

    pub fn app_id(&self) -> String {
        self.role_attribute(|data| data.app_id.clone())
            .unwrap_or_default()
    }

    /// What the app calls the window over xdg-toplevel-tag, which stays as
    /// its title changes.
    pub fn tag(&self) -> String {
        with_states(self.wl_surface(), |states| {
            states
                .data_map
                .get::<XdgToplevelTagSurfaceData>()
                .and_then(XdgToplevelTagSurfaceData::tag)
        })
        .map(|tag| tag.to_string())
        .unwrap_or_default()
    }

    fn role_attribute<T>(
        &self,
        read: impl FnOnce(&smithay::wayland::shell::xdg::XdgToplevelSurfaceRoleAttributes) -> Option<T>,
    ) -> Option<T> {
        with_states(self.wl_surface(), |states| {
            states
                .data_map
                .get::<XdgToplevelSurfaceData>()
                .and_then(|data| read(&data.lock().expect("the toplevel's state")))
        })
    }

    pub fn parent(&self) -> Option<WlSurface> {
        self.toplevel().parent()
    }

    /// A dialog its parent cannot be used past: one that says so, or one
    /// another app made the parent of, as a portal's dialog is, which can
    /// only have been through xdg-foreign.
    pub fn modal(&self) -> bool {
        self.role_attribute(|data| Some(data.dialog_hint)) == Some(ToplevelDialogHint::Modal)
            || self
                .parent()
                .is_some_and(|parent| parent.client() != self.wl_surface().client())
    }

    fn size_limits(&self) -> (Size<i32, Logical>, Size<i32, Logical>) {
        with_states(self.wl_surface(), |states| {
            let mut cached = states.cached_state.get::<SurfaceCachedState>();
            let current = cached.current();
            (current.min_size, current.max_size)
        })
    }

    /// A size for the client's surface within what it allows, so that one
    /// of a fixed size keeps it.
    pub fn within_limits(&self, size: Size<i32, Logical>) -> Size<i32, Logical> {
        let (min, max) = self.size_limits();
        let clamp = |value: i32, min: i32, max: i32| {
            let value = value.max(min);
            if max > 0 { value.min(max) } else { value }
        };
        (clamp(size.w, min.w, max.w), clamp(size.h, min.h, max.h)).into()
    }

    /// A size for the client's surface, held within what it asked for and
    /// what keeps the window usable.
    pub fn bounded_size(&self, size: Size<i32, Logical>, narrowest: i32) -> Size<i32, Logical> {
        let (min, max) = self.size_limits();
        let clamp = |value: i32, min: i32, max: i32, floor: i32| {
            let value = value.max(min).max(floor);
            if max > 0 { value.min(max) } else { value }
        };
        let floor = if self.titlebar_height() > 0 {
            narrowest.max(SMALLEST)
        } else {
            SMALLEST
        };
        (
            clamp(size.w, min.w, max.w, floor),
            clamp(size.h, min.h, max.h, SMALLEST),
        )
            .into()
    }
}
