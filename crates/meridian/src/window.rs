//! A client's toplevel window, as Meridian manages it.

use std::{
    cell::Cell,
    fmt,
    sync::Arc,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use wayland_protocols::xdg::shell::server::xdg_toplevel::State as XdgState;
use wayland_server::{Resource, protocol::wl_surface::WlSurface};

use crate::{
    animation::{Animated, Motion, Pose},
    compositor::{TraversalAction, with_surface_tree_downward},
    control::Image,
    dmabuf::{self, Feedback},
    geometry::{Logical, Point, Rectangle, Size},
    glass::glass_of,
    grabs::Edges,
    outputs::Output,
    presentation::Presented,
    render::{lamp::Lamp, shadow::SliceIds, snapshot::Reshaped},
    scene::{self, Id},
    settings::WindowBorder,
    tiling::{Fit, TILED, Tile},
    titlebar::{self, Titlebar},
    workspaces::WorkspaceId,
    xdg::{self, Toplevel},
    xwayland::{X11Window, wm::States},
};

/// Frames are rounded as clients drawing their own frames round theirs.
pub const CORNER_RADIUS: i32 = 15;
const SMALLEST: i32 = 32;
/// How long an interactive resize anchor stays active on a floating window
/// after the grab ends once the final configure is acknowledged, so clients
/// that round sizes do not keep it indefinitely.
const RESIZE_SETTLE: Duration = Duration::from_secs(2);

/// Layout state saved before `arrange` or `refit` mutates a window so its
/// pre-change snapshot can be captured in the frame pass.
#[derive(Debug, Clone)]
pub struct PendingReshape {
    pub location: Point<i32, Logical>,
    pub fit: Fit,
    pub fullscreen_on: Option<Output>,
    pub gapped: bool,
    pub asked_size: Option<Size<i32, Logical>>,
}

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
enum Role {
    Xdg(Toplevel),
    X11(X11Window),
}

#[derive(Debug)]
pub struct Window {
    pub id: WindowId,
    role: Role,
    root: WlSurface,
    bbox: Rectangle<i32, Logical>,
    geometry: Rectangle<i32, Logical>,
    x11_asked: Cell<X11Asked>,
    /// The surface of the window an X11 dialog is transient for.
    pub x11_parent: Option<WlSurface>,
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
    /// What its corners' radius is multiplied by: the desktop's corner
    /// size.
    pub corner_scale: f32,
    /// How much of what is behind shows through, from a window rule.
    pub opacity: f32,
    /// A browser's video, kept in a corner.
    pub picture_in_picture: bool,
    pub activated: bool,
    /// Meridian draws its frame: the client asked for that, or a rule says.
    pub decorated: bool,
    /// The client asked for server-side decorations.
    pub wants_frame: bool,
    /// A rule's word on Meridian's shadow and corners for it.
    pub shadow: Option<bool>,
    /// A rule keeps the titlebar off its frame.
    pub titlebar_off: bool,
    /// Held filling a Mobile display, where it has no titlebar: it closes
    /// from the overview.
    pub held_filling: bool,
    /// Held in the middle of a Mobile display, being of a single size it
    /// cannot fill it at: it has no titlebar there either, and stays where
    /// it is held.
    pub held_centred: bool,
    /// The color along its top as last read while it rested held filling a
    /// Mobile display, which the room above it under the bar is drawn in.
    pub top_color: Option<[f32; 4]>,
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
    /// Where a finger holds its picture, over where it is and where it
    /// moves.
    pub held: Option<Pose>,
    /// How it showed as it was fitted to the room the on-screen keyboard
    /// leaves, and when: shown so until its client draws at the new size.
    pub until_drawn: Option<(Pose, std::time::Instant)>,
    /// Where a reshape plays from once its client draws at the new size,
    /// and since when it waits for that: shown there until then.
    pub reshape_from: Option<(Pose, std::time::Instant)>,
    /// While its frame is being resized from some edges: those, and the frame
    /// when it began, whose opposite edges stay where they were.
    pub resize_anchor: Option<(Edges, Rectangle<i32, Logical>)>,
    /// When the last interactive resize ended, for expiring `resize_anchor` on
    /// clients that round sizes.
    pub resize_ended: Option<Instant>,
    /// An interactive resize updated the asked size, waiting to be sent with
    /// the next frame.
    pub resize_configure: bool,
    /// Where Meridian placed it as it opened, kept inside the room on its
    /// output as its client resizes it, until something else places it.
    pub opened: Option<Opened>,
    /// The icon in the layout it was started from, as its app said before
    /// it first mapped.
    pub launched_from: Option<Rectangle<i32, Logical>>,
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
    /// How many of those commits brought a new buffer. Empty commits, as
    /// Vulkan's FIFO mode makes one after each frame, do not count.
    pub frames: u64,
    /// When its surfaces last committed.
    pub committed: Instant,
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
    /// Pre-reshape layout state awaiting snapshot capture in the frame pass.
    pub pending_reshape: Option<PendingReshape>,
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
    /// Its border focused, then not.
    pub border: [Id; 2],
    /// The room above it under a Mobile display's bar, in its color.
    pub room: Id,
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
            border: [Id::new(), Id::new()],
            room: Id::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct X11Asked {
    size: Option<Size<i32, Logical>>,
    maximized: bool,
    fullscreen: bool,
    activated: bool,
    resizing: bool,
}

impl Window {
    pub fn new(id: WindowId, toplevel: Toplevel, workspace: WorkspaceId) -> Self {
        let root = toplevel.wl_surface().clone();
        Self::of(id, Role::Xdg(toplevel), root, workspace)
    }

    /// An X11 app's window, drawn on `root`.
    pub fn new_x11(id: WindowId, x11: X11Window, root: WlSurface, workspace: WorkspaceId) -> Self {
        Self::of(id, Role::X11(x11), root, workspace)
    }

    fn of(id: WindowId, role: Role, root: WlSurface, workspace: WorkspaceId) -> Self {
        Self {
            id,
            role,
            root,
            bbox: Rectangle::default(),
            geometry: Rectangle::default(),
            x11_asked: Cell::default(),
            x11_parent: None,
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
            corner_scale: 1.0,
            opacity: 1.0,
            picture_in_picture: false,
            activated: false,
            decorated: false,
            wants_frame: false,
            shadow: None,
            titlebar_off: false,
            held_filling: false,
            held_centred: false,
            top_color: None,
            placed: false,
            fit: Fit::Floating,
            fullscreen_on: None,
            floating: None,
            gapped: false,
            covering: None,
            titlebar: Titlebar::default(),
            ids: ElementIds::default(),
            motion: None,
            held: None,
            until_drawn: None,
            reshape_from: None,
            resize_anchor: None,
            resize_ended: None,
            resize_configure: false,
            opened: None,
            launched_from: None,
            in_use: Animated::at(0.0),
            dimmed: Animated::at(0.0),
            buttons: [Animated::at(0.0); 3],
            commits: 0,
            frames: 0,
            committed: Instant::now(),
            minimizations: 0,
            preview: None,
            icon: None,
            lamp: None,
            reshaped: None,
            pending_reshape: None,
        }
    }

    /// The xdg toplevel of a Wayland app's window.
    pub fn toplevel(&self) -> Option<&Toplevel> {
        match &self.role {
            Role::Xdg(toplevel) => Some(toplevel),
            Role::X11(_) => None,
        }
    }

    /// The X11 window of an X11 app's window.
    pub fn x11(&self) -> Option<&X11Window> {
        match &self.role {
            Role::Xdg(_) => None,
            Role::X11(x11) => Some(x11),
        }
    }

    pub fn wl_surface(&self) -> &WlSurface {
        &self.root
    }

    fn surface_trees(&self) -> impl Iterator<Item = WlSurface> {
        let popups = xdg::popups_of(&self.root)
            .into_iter()
            .map(|(popup, _)| popup.wl_surface().clone());
        std::iter::once(self.root.clone()).chain(popups)
    }

    /// Lets its surfaces draw their next frame.
    pub fn send_frame(&self, time: std::time::Duration) {
        for surface in self.surface_trees() {
            scene::frame_done(&surface, time);
        }
    }

    /// Tells the clients drawing its surfaces which buffers suit them best.
    pub fn prefer_buffers(&self, feedback: &Feedback) {
        for surface in self.surface_trees() {
            with_surface_tree_downward(
                &surface,
                &(),
                |_, _, ()| TraversalAction::DoChildren(()),
                |_, states, ()| dmabuf::prefer(states, feedback),
                |_, _, ()| true,
            );
        }
    }

    /// Takes what its surfaces asked to hear of the frame on `output`.
    pub fn take_presentation_feedback(&self, taken: &mut Presented) {
        for surface in self.surface_trees() {
            taken.take(&surface);
        }
    }

    /// The size the client was last asked to take, if any.
    pub fn asked_size(&self) -> Option<Size<i32, Logical>> {
        match self.toplevel() {
            Some(toplevel) => toplevel.with_asked(|state| state.size),
            None => self.x11_asked.get().size,
        }
    }

    /// Asks the client to take `size`, or a size of its own, at the next
    /// configure.
    pub fn ask_size(&self, size: Option<Size<i32, Logical>>) {
        match self.toplevel() {
            Some(toplevel) => toplevel.with_asked(|state| state.size = size),
            None => self.x11_asked.set(X11Asked {
                size,
                ..self.x11_asked.get()
            }),
        }
    }

    fn taken_size(&self) -> Option<Size<i32, Logical>> {
        match (self.toplevel(), self.x11()) {
            (Some(toplevel), _) => toplevel.committed().and_then(|state| state.size),
            (None, Some(x11)) => {
                let extents = x11.frame_extents();
                let shadows =
                    Size::from((extents.left + extents.right, extents.top + extents.bottom));
                Some(x11.last_configure().size - shadows)
            }
            (None, None) => None,
        }
    }

    /// Sets or clears a state the client is told at the next configure:
    /// whether that changed it.
    pub fn ask_state(&self, asked: XdgState, on: bool) -> bool {
        if let Some(toplevel) = self.toplevel() {
            return toplevel.with_asked(|state| state.states.set(asked, on));
        }
        let mut x11 = self.x11_asked.get();
        let flag = match asked {
            XdgState::Maximized => &mut x11.maximized,
            XdgState::Fullscreen => &mut x11.fullscreen,
            XdgState::Activated => &mut x11.activated,
            XdgState::Resizing => &mut x11.resizing,
            _ => return false,
        };
        let changed = *flag != on;
        *flag = on;
        self.x11_asked.set(x11);
        changed
    }

    fn has_state(&self, asked: XdgState) -> bool {
        if let Some(toplevel) = self.toplevel() {
            return toplevel.with_asked(|asked_of| asked_of.states.contains(asked));
        }
        let x11 = self.x11_asked.get();
        match asked {
            XdgState::Maximized => x11.maximized,
            XdgState::Fullscreen => x11.fullscreen,
            XdgState::Activated => x11.activated,
            XdgState::Resizing => x11.resizing,
            _ => false,
        }
    }

    /// Whether the client was told anything yet; an X11 window always was.
    pub fn configured(&self) -> bool {
        self.toplevel().is_none_or(Toplevel::configured)
    }

    /// Tells the client what changed since it was last told: its size and
    /// states and, for an X11 window, where it is in the layout.
    pub fn configure(&self) {
        match (self.toplevel(), self.x11()) {
            (Some(toplevel), _) => {
                toplevel.send_pending_configure();
            }
            (None, Some(_)) => self.configure_x11(),
            (None, None) => {}
        }
    }

    /// Tells the client its size and states even when nothing changed, as
    /// toolkits asking for what a window already is wait to hear.
    pub fn configure_anyway(&self) {
        match (self.toplevel(), self.x11()) {
            (Some(toplevel), _) => {
                toplevel.send_configure();
            }
            (None, Some(_)) => self.configure_x11(),
            (None, None) => {}
        }
    }

    fn configure_x11(&self) {
        // A window placed by itself is not configured.
        let Some(x11) = self.x11().filter(|x11| !x11.is_override_redirect()) else {
            return;
        };
        let asked = self.x11_asked.get();
        let mut states = States::empty();
        states.set(States::MAXIMIZED, asked.maximized);
        states.set(States::FULLSCREEN, asked.fullscreen);
        states.set(States::FOCUSED, asked.activated);
        x11.set_states(
            states,
            States::MAXIMIZED | States::FULLSCREEN | States::FOCUSED,
        );
        x11.configure(self.x11_place(x11));
    }

    fn x11_place(&self, x11: &X11Window) -> Rectangle<i32, Logical> {
        let extents = x11.frame_extents();
        let shadows = Size::from((extents.left + extents.right, extents.top + extents.bottom));
        let size = self
            .x11_asked
            .get()
            .size
            .map_or_else(|| x11.last_configure().size, |size| size + shadows);
        let origin = self.content_origin() - Point::from((extents.left, extents.top));
        Rectangle::new(origin, size)
    }

    /// Whether a resize by hand is over and the client has drawn its end:
    /// the size last asked, no longer resizing. A commit for a configure
    /// sent before the last one, as a client drawing on while it catches
    /// up, is not the size that ends it; nor one that answers the last
    /// configure still at the size before, as browsers do.
    pub fn resize_settled(&self) -> bool {
        let Some(toplevel) = self.toplevel() else {
            return !self.has_state(XdgState::Resizing) && self.caught_up();
        };
        let asked =
            toplevel.with_asked(|state| (state.size, state.states.contains(XdgState::Resizing)));
        let taken = toplevel
            .committed()
            .map(|state| (state.size, state.states.contains(XdgState::Resizing)));
        taken == Some(asked) && !asked.1 && asked.0 == Some(self.geometry().size)
    }

    /// Whether the settle grace window after an interactive resize has elapsed
    /// once the client acknowledged the final non-resizing configure.
    pub fn resize_expired(&self, now: Instant) -> bool {
        let Some(ended) = self.resize_ended else {
            return false;
        };
        if self.fitted()
            || now.saturating_duration_since(ended) < RESIZE_SETTLE
            || self.has_state(XdgState::Resizing)
        {
            return false;
        }
        let Some(toplevel) = self.toplevel() else {
            return true;
        };
        let asked =
            toplevel.with_asked(|state| (state.size, state.states.contains(XdgState::Resizing)));
        let taken = toplevel
            .committed()
            .map(|state| (state.size, state.states.contains(XdgState::Resizing)));
        taken == Some(asked) && !asked.1
    }

    /// Tells an X11 window where it now is, when that moved: X11 apps
    /// place their menus by it.
    pub fn tell_place(&self) {
        if let Some(x11) = self.x11().filter(|x11| !x11.is_override_redirect()) {
            let place = self.x11_place(x11);
            if x11.last_configure().loc != place.loc {
                x11.configure(place);
            }
        }
    }

    /// Asks the client to close the window.
    pub fn close(&self) {
        match (self.toplevel(), self.x11()) {
            (Some(toplevel), _) => toplevel.close(),
            (None, Some(x11)) => x11.close(),
            (None, None) => {}
        }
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
        if let Some(held) = self.held {
            return held;
        }
        if let Some((shown, _)) = self.until_drawn.or(self.reshape_from) {
            return shown;
        }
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
        self.reshape_from = None;
        self.pending_reshape = None;
    }

    /// Whether the client has committed a buffer at the last configured
    /// size (some acknowledge configure while still attaching older buffers).
    pub fn drawn_as_asked(&self) -> bool {
        self.caught_up()
            && self
                .asked_size()
                .is_none_or(|asked| asked == self.geometry().size)
    }

    /// Whether the client has taken the size last asked of it.
    pub fn caught_up(&self) -> bool {
        let asked = self.asked_size();
        // An X11 window asked no size keeps its own.
        if self.x11().is_some() && asked.is_none() {
            return true;
        }
        asked == self.taken_size()
    }

    /// Where the frame goes once the client has taken the size last asked of
    /// it.
    pub fn target_frame(&self) -> Rectangle<i32, Logical> {
        let asked = self.asked_size();
        let taken = self.taken_size();
        let size = match asked {
            Some(size) if asked != taken => size,
            _ => self.geometry().size,
        };
        Rectangle::new(
            self.location,
            (size.w, size.h + self.titlebar_height()).into(),
        )
    }

    /// Where the frame goes resized by hand, once the client takes the size
    /// last asked of it.
    pub fn asked_frame(&self) -> Rectangle<i32, Logical> {
        let asked = self.asked_size();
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
        let size = self.asked_size()?;
        // Resized from its left or top, it shrinks toward the other side.
        let origin = match self.resize_anchor {
            Some(_) => self.asked_frame().loc + Point::from((0, self.titlebar_height())),
            None => self.content_origin(),
        };
        Some(Rectangle::new(origin, size))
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
        !self.decorated && self.geometry().loc == Point::default()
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
    /// and otherwise as a rule says, or every one but those with glass of
    /// their own, whose panes are as round as the client has them and which
    /// draw their own shadow.
    pub fn gets_shadow(&self) -> bool {
        // Fitted ones even with glass of their own: some clients take the
        // size asked of them only while tiled.
        if self.decorated || self.fit != Fit::Floating {
            return true;
        }
        self.shadow
            .unwrap_or_else(|| glass_of(self.wl_surface()).is_none())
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
        let mut changed = false;
        for (told, on) in told {
            changed |= self.ask_state(told, on);
        }
        changed
    }

    /// How round its frame's corners are, at rest: as its canvas says, or
    /// as clients drawing their own frames round theirs, scaled by the
    /// corner size.
    pub fn corner_radius(&self) -> i32 {
        let radius = crate::compositor::with_states(self.wl_surface(), crate::canvas::round)
            .unwrap_or(CORNER_RADIUS);
        #[expect(clippy::cast_possible_truncation, reason = "a corner's radius")]
        let scaled = (f64::from(radius) * f64::from(self.corner_scale)).round() as i32;
        scaled
    }

    /// Whether `point` of the layout is on the window as it shows at rest:
    /// within its frame, and inside the corners Meridian rounds.
    pub fn holds(&self, point: Point<f64, Logical>) -> bool {
        let frame = self.frame().to_f64();
        if !frame.contains(point) {
            return false;
        }
        if self.square() || !self.gets_shadow() {
            return true;
        }
        // As the shader does, a corner takes no more than half the shorter
        // side.
        let radius = f64::from(self.corner_radius()).min(frame.size.w.min(frame.size.h) / 2.0);
        let middle = |at: f64, start: f64, length: f64| {
            if at < start + radius {
                Some(start + radius)
            } else if at > start + length - radius {
                Some(start + length - radius)
            } else {
                None
            }
        };
        let (Some(x), Some(y)) = (
            middle(point.x, frame.loc.x, frame.size.w),
            middle(point.y, frame.loc.y, frame.size.h),
        ) else {
            return true;
        };
        (point.x - x).hypot(point.y - y) <= radius
    }

    /// How wide its part of `border` is: none unless it is round with
    /// Meridian's shadow.
    pub fn border_width(&self, border: Option<WindowBorder>) -> i32 {
        border
            .filter(|_| self.gets_shadow() && !self.square())
            .map_or(0, |border| border.width)
    }

    /// Its frame with its border around it.
    pub fn bordered_frame(&self, border: Option<WindowBorder>) -> Rectangle<i32, Logical> {
        let width = self.border_width(border);
        let frame = self.frame();
        Rectangle::new(
            frame.loc - Point::from((width, width)),
            frame.size + Size::from((2 * width, 2 * width)),
        )
    }

    /// Square, without a shadow: fullscreen or covering an output, or
    /// fitted to one without room around it.
    pub fn square(&self) -> bool {
        self.fullscreen() || self.covering.is_some() || (self.fit != Fit::Floating && !self.gapped)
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
        if self.decorated && !self.titlebar_off && !self.held_filling && !self.held_centred {
            titlebar::HEIGHT
        } else {
            0
        }
    }

    /// Takes in a commit to its surfaces.
    pub fn surfaces_committed(&mut self) {
        self.bbox = scene::bbox(&self.root, Point::default());
        self.geometry = xdg::geometry_of(&self.root)
            .and_then(|geometry| geometry.intersection(self.bbox))
            .unwrap_or(self.bbox);
    }

    /// What its surfaces cover, from the root surface's origin: for an X11
    /// window, its buffer, or the size it was last given before it has one.
    pub fn bbox(&self) -> Rectangle<i32, Logical> {
        match self.x11() {
            Some(x11) => Rectangle::from_size(
                scene::view(&self.root).map_or_else(|| x11.last_configure().size, |view| view.dst),
            ),
            None => self.bbox,
        }
    }

    /// The window's geometry its client set, within what its surfaces
    /// cover, or all they cover when it set none; an X11 window's is its
    /// buffer less the frame its client draws around it.
    pub fn geometry(&self) -> Rectangle<i32, Logical> {
        if let Some(x11) = self.x11() {
            return self.bbox() - x11.frame_extents();
        }
        self.geometry
    }

    /// The window without what the client draws outside its geometry, and the
    /// titlebar above it when there is one, in the layout.
    pub fn frame(&self) -> Rectangle<i32, Logical> {
        let size = self.geometry().size;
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
        if let Some(x11) = self.x11() {
            return x11.title();
        }
        self.toplevel()
            .and_then(Toplevel::title)
            .unwrap_or_default()
    }

    /// The app id, or an X11 window's class, which desktop entries name in
    /// `StartupWMClass`.
    pub fn app_id(&self) -> String {
        if let Some(x11) = self.x11() {
            return x11.class();
        }
        self.toplevel()
            .and_then(Toplevel::app_id)
            .unwrap_or_default()
    }

    /// What the app calls the window over xdg-toplevel-tag, which stays as
    /// its title changes.
    pub fn tag(&self) -> String {
        crate::toplevel_tag::tag_of(self.wl_surface())
    }

    /// The surface of the window it belongs to.
    pub fn parent(&self) -> Option<WlSurface> {
        match self.toplevel() {
            Some(toplevel) => toplevel.parent(),
            None => self.x11_parent.clone(),
        }
    }

    /// A dialog its parent cannot be used past: one that says so, or one
    /// another app made the parent of, as a portal's dialog is, which can
    /// only have been through xdg-foreign.
    pub fn modal(&self) -> bool {
        if let Some(x11) = self.x11() {
            return x11.is_modal();
        }
        self.toplevel().is_some_and(Toplevel::modal)
            || self
                .parent()
                .is_some_and(|parent| parent.client() != self.wl_surface().client())
    }

    /// Of a single size its client allows, as some dialogs and games are.
    pub fn one_size(&self) -> bool {
        let (min, max) = self.size_limits();
        min.w > 0 && min.h > 0 && min == max
    }

    fn size_limits(&self) -> (Size<i32, Logical>, Size<i32, Logical>) {
        if let Some(x11) = self.x11() {
            return (
                x11.min_size().unwrap_or_default(),
                x11.max_size().unwrap_or_default(),
            );
        }
        self.toplevel()
            .map(Toplevel::size_limits)
            .unwrap_or_default()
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

    /// The smallest and largest frame, titlebar included, that
    /// [`Window::bounded_size`] leaves it.
    pub fn frame_bounds(&self, narrowest: i32) -> (Size<i32, Logical>, Size<i32, Logical>) {
        let titlebar = Size::from((0, self.titlebar_height()));
        let largest = i32::MAX / 2;
        (
            self.bounded_size((1, 1).into(), narrowest) + titlebar,
            self.bounded_size((largest, largest).into(), narrowest) + titlebar,
        )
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
