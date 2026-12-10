//! Low-level Wayland surfaces, options, and [`Component`] plumbing for panels,
//! docks, overlays, session locks, and custom window chrome.
//!
//! Regular desktop applications should implement [`App`](crate::App) instead
//! of constructing [`Surface`] values directly.
//!
//! ```
//! use meridian_toolkit::surface::{Anchor, Layer, LayerOptions, WindowOptions};
//!
//! let bar = LayerOptions::new()
//!     .layer(Layer::Top)
//!     .anchor(Anchor::Top | Anchor::Left | Anchor::Right)
//!     .size(0, 36)
//!     .exclusive_zone(36)
//!     .namespace("top-bar");
//! assert_eq!(bar.exclusive_zone, 36);
//!
//! let win = WindowOptions::new().title("Viewer").size(960, 640);
//! assert_eq!(win.size, (960, 640));
//! ```

mod copy;
mod layer;
mod painted;
mod popup;
mod window;

#[cfg(feature = "own-drawing")]
use std::rc::Rc;
use std::{
    cell::{Cell, RefCell},
    fmt, io,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Instant,
};

use meridian_canvas::Edit;
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle,
    backend::ObjectId,
    protocol::{wl_output::WlOutput, wl_region::WlRegion, wl_surface},
};
use wayland_protocols::wp::keyboard_shortcuts_inhibit::zv1::client::zwp_keyboard_shortcuts_inhibitor_v1::ZwpKeyboardShortcutsInhibitorV1;
use wayland_protocols::ext::session_lock::v1::client::ext_session_lock_surface_v1::{
    self, ExtSessionLockSurfaceV1,
};
use wayland_protocols::xdg::{
    dialog::v1::client::xdg_dialog_v1::XdgDialogV1,
    foreign::zv2::client::zxdg_imported_v2::ZxdgImportedV2,
    shell::client::{
        xdg_popup::XdgPopup,
        xdg_positioner::XdgPositioner,
        xdg_surface::{self, XdgSurface},
        xdg_toplevel::XdgToplevel,
    },
};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::ZwlrLayerSurfaceV1;

pub use crate::app::{Component, Running, Surface, copy, layer, lock_surface, window};
pub use crate::export::Exported;
pub use crate::lock::{Locking, SessionLock};
pub use crate::outputs::Output;
pub use crate::view::{Glass, WidgetMaterial};
pub use wayland_client::protocol::wl_surface::WlSurface;
pub use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::Layer, zwlr_layer_surface_v1::Anchor,
    zwlr_layer_surface_v1::KeyboardInteractivity,
};

use self::copy::Copying;
#[cfg(feature = "own-drawing")]
use crate::drawing::OwnCanvas;
use crate::{
    display::{Display, Heard},
    error::ArcError,
    protocol::meridian_canvas_v1::{self, MeridianCanvasV1},
    seat::Input,
    view::{Align, Cursor, Modifiers, Side},
};

/// The most bytes of edits one request carries, inside Wayland's 4 KiB a
/// message.
const CHUNK: usize = 3000;

/// The room round a window the toolkit frames itself, for its shadow and
/// to be resized by, in logical pixels: as far as the shadow reaches.
#[cfg(feature = "own-drawing")]
const FRAME_ROOM: u32 = 24;

const CORNER_REACH: f32 = 24.0;

/// Where a layer surface goes and how it takes the keyboard.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
#[non_exhaustive]
pub struct LayerOptions {
    pub layer: Layer,
    pub anchor: Anchor,
    /// In logical pixels; 0 across or down stretches it between the edges
    /// it is anchored to.
    pub size: (u32, u32),
    /// The room it keeps from windows along its edge, or -1 to go over
    /// what others keep.
    pub exclusive_zone: i32,
    /// From the top, right, bottom and left edges.
    pub margins: [i32; 4],
    pub keyboard: KeyboardInteractivity,
    /// The output it goes on, by name; the compositor picks one for none,
    /// or one it does not have.
    pub output: Option<String>,
    /// What it is, for the compositor's rules.
    pub namespace: String,
    /// The pointer and fingers go through it to what is under it.
    pub passive: bool,
}

impl LayerOptions {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn layer(mut self, layer: Layer) -> Self {
        self.layer = layer;
        self
    }

    pub fn anchor(mut self, anchor: Anchor) -> Self {
        self.anchor = anchor;
        self
    }

    pub fn size(mut self, width: u32, height: u32) -> Self {
        self.size = (width, height);
        self
    }

    pub fn exclusive_zone(mut self, exclusive_zone: i32) -> Self {
        self.exclusive_zone = exclusive_zone;
        self
    }

    pub fn margins(mut self, margins: [i32; 4]) -> Self {
        self.margins = margins;
        self
    }

    pub fn keyboard(mut self, keyboard: KeyboardInteractivity) -> Self {
        self.keyboard = keyboard;
        self
    }

    pub fn output(mut self, output: impl Into<String>) -> Self {
        self.output = Some(output.into());
        self
    }

    pub fn namespace(mut self, namespace: impl Into<String>) -> Self {
        self.namespace = namespace.into();
        self
    }

    pub fn passive(mut self, passive: bool) -> Self {
        self.passive = passive;
        self
    }
}

impl Default for LayerOptions {
    fn default() -> Self {
        Self {
            layer: Layer::Top,
            anchor: Anchor::empty(),
            size: (0, 0),
            exclusive_zone: 0,
            margins: [0; 4],
            keyboard: KeyboardInteractivity::None,
            output: None,
            namespace: String::new(),
            passive: false,
        }
    }
}

/// What a window is and how it opens.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[must_use]
#[non_exhaustive]
pub struct WindowOptions {
    pub title: String,
    /// The name of its desktop entry, without `.desktop`.
    pub app_id: String,
    /// Distinguishes a secondary window from the app's other windows for
    /// compositor-side size and placement persistence (`xdg-toplevel-tag-v1`).
    /// Empty tags are ignored.
    pub tag: Option<String>,
    /// In logical pixels, until the compositor or the person sizes it; 0
    /// along an axis for the room its view takes.
    pub size: (u32, u32),
    /// The least it can be made, in logical pixels; 0 along an axis for
    /// the least its view takes.
    pub min_size: (u32, u32),
    /// Opens maximized when true.
    pub maximized: bool,
    /// The window of another program it is a dialog of, by the handle that
    /// program exported it with.
    pub parent: Option<String>,
    /// Another window of this same component it is transient for, by its
    /// surface [`crate::Key`]: sets `xdg_toplevel::set_parent` so the window
    /// keeps its own size without colliding with the app's remembered size.
    pub parent_window: Option<crate::view::Key>,
    /// Its parent cannot be used while it is open.
    pub modal: bool,
    /// How round its corners are, and its shadow, in logical pixels, for
    /// a window whose view is a card rounded so; 0 for as Meridian rounds
    /// windows.
    pub corners: u32,
}

impl WindowOptions {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.title = title.into();
        self
    }

    pub fn app_id(mut self, app_id: impl Into<String>) -> Self {
        self.app_id = app_id.into();
        self
    }

    /// Sets the window's `xdg-toplevel-tag-v1` tag so the compositor tracks
    /// its saved size and maximized state separately from other windows of the
    /// same app.
    pub fn tag(mut self, tag: impl Into<String>) -> Self {
        self.tag = Some(tag.into());
        self
    }

    pub fn size(mut self, width: u32, height: u32) -> Self {
        self.size = (width, height);
        self
    }

    pub fn min_size(mut self, width: u32, height: u32) -> Self {
        self.min_size = (width, height);
        self
    }

    pub fn maximized(mut self, maximized: bool) -> Self {
        self.maximized = maximized;
        self
    }

    pub fn parent(mut self, parent: impl Into<String>) -> Self {
        self.parent = Some(parent.into());
        self
    }

    pub fn parent_window(mut self, parent_window: crate::view::Key) -> Self {
        self.parent_window = Some(parent_window);
        self
    }

    pub fn modal(mut self, modal: bool) -> Self {
        self.modal = modal;
        self
    }

    pub fn corners(mut self, corners: u32) -> Self {
        self.corners = corners;
        self
    }
}

/// How a window is, as the compositor last told.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct WindowState {
    /// It has the keyboard, or is what was last used.
    pub active: bool,
    pub maximized: bool,
    pub fullscreen: bool,
    /// The compositor shows no part of the window, as when minimized or on
    /// another workspace.
    pub suspended: bool,
    /// The compositor offers no maximizing or restoring: a button for it
    /// would do nothing.
    pub no_maximize: bool,
}

impl WindowState {
    #[must_use]
    pub fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    #[must_use]
    pub fn maximized(mut self, maximized: bool) -> Self {
        self.maximized = maximized;
        self
    }

    #[must_use]
    pub fn fullscreen(mut self, fullscreen: bool) -> Self {
        self.fullscreen = fullscreen;
        self
    }

    #[must_use]
    pub fn suspended(mut self, suspended: bool) -> Self {
        self.suspended = suspended;
        self
    }

    #[must_use]
    pub fn no_maximize(mut self, no_maximize: bool) -> Self {
        self.no_maximize = no_maximize;
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tint {
    Window([u32; 3]),
    None,
}

#[derive(Debug, Default)]
pub(crate) struct Told {
    configure: Option<u32>,
    size: Option<(u32, u32)>,
    closed: bool,
    pub(crate) input: Vec<(Input, Instant)>,
    pub(crate) settled: Vec<u32>,
    covered: bool,
    suspended: bool,
    resizing: bool,
    behind: Option<u32>,
    tinted: Option<Tint>,
    placed: Option<Bounds>,
    /// Its role's state was set since it last committed.
    uncommitted: bool,
    pub(crate) entered: Vec<WlOutput>,
    pub(crate) preferred_scale: Option<i32>,
    pub(crate) fractional_scale: Option<u32>,
    pub(crate) cursor: Option<Cursor>,
    window: Option<WindowState>,
    no_maximize: bool,
    tiled: bool,
    close_asked: bool,
    orphaned: bool,
    keeps_shortcuts: bool,
    shortcuts_taken_back: Option<Modifiers>,
    opened_from: Option<ObjectId>,
}

impl Told {
    /// Whether its view has what to commit without waiting for the frame
    /// callback: a configure outside interactive resizing (or while suspended),
    /// or role state set since the last commit.
    pub(crate) fn awaits_commit(&self) -> bool {
        (self.configure.is_some() && (!self.resizing || self.suspended)) || self.uncommitted
    }

    #[cfg(feature = "own-drawing")]
    pub(crate) fn suspended(&self) -> bool {
        self.suspended
    }
}

pub(crate) type Shared = Arc<Mutex<Told>>;

#[derive(Debug)]
pub(crate) struct Seen {
    asked: AtomicU64,
    shown: AtomicU64,
    awaited: AtomicBool,
}

impl Seen {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            asked: AtomicU64::new(0),
            shown: AtomicU64::new(0),
            awaited: AtomicBool::new(false),
        })
    }

    pub(crate) fn shown(&self) -> bool {
        self.shown.load(Ordering::Relaxed) >= self.asked.load(Ordering::Relaxed)
    }

    pub(crate) fn take_shown(&self) -> bool {
        let shown = self.shown();
        if shown {
            self.awaited.store(false, Ordering::Relaxed);
        }
        shown
    }

    pub(crate) fn awaited(&self) -> bool {
        self.awaited.load(Ordering::Relaxed)
    }

    pub(crate) fn ask(self: &Arc<Self>, surface: &WlSurface, handle: &QueueHandle<Heard>) {
        let generation = self.asked.fetch_add(1, Ordering::Relaxed) + 1;
        surface.frame(handle, (Arc::clone(self), generation));
    }

    pub(crate) fn await_shown(&self) {
        self.awaited.store(true, Ordering::Relaxed);
    }

    pub(crate) fn told_shown(&self, generation: u64) -> bool {
        self.shown.fetch_max(generation, Ordering::Relaxed);
        self.shown() && self.awaited()
    }
}

pub(crate) fn close_menus_beside(heard: &mut Heard, surface: &WlSurface) -> bool {
    let pressed = surface
        .data::<Shared>()
        .and_then(|told| {
            told.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .opened_from
                .clone()
        })
        .unwrap_or_else(|| surface.id());
    let mut closed = false;
    heard.menus.retain(|menu| {
        let Some(told) = menu.data::<Shared>().filter(|_| menu.is_alive()) else {
            return false;
        };
        let mut told = told.lock().unwrap_or_else(PoisonError::into_inner);
        if told.closed {
            return false;
        }
        if told.opened_from.as_ref() == Some(&pressed) {
            return true;
        }
        told.closed = true;
        closed = true;
        false
    });
    heard.changed |= closed;
    closed
}

struct Painted {
    display: Display,
    surface: WlSurface,
    canvas: Option<Canvas>,
    told: Shared,
    seen: Arc<Seen>,
    shown: bool,
}

enum Canvas {
    Compositor(MeridianCanvasV1),
    #[cfg(feature = "own-drawing")]
    Own(Rc<OwnCanvas>),
}

pub(crate) trait Showing {
    fn size(&self) -> Option<(u32, u32)>;
    fn closed(&self) -> bool;
    /// Whether it has what to commit: a configure to acknowledge, or its
    /// role's state set since it last committed.
    fn pending(&self) -> bool;
    fn take_settled(&self) -> Vec<u32>;
    fn take_input(&self) -> Vec<(Input, Instant)>;
    fn put_back(&self, input: Vec<(Input, Instant)>);
    fn edit(&self, edits: &[Edit]);
    fn take_frame(&self) -> bool;
    fn await_frame(&self);
    fn wl_surface(&self) -> &WlSurface;
    fn scale(&self) -> f32 {
        let Some(told) = self.wl_surface().data::<Shared>() else {
            return 1.0;
        };
        let told = told.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(scale) = told.fractional_scale {
            return scale.max(1) as f32 / 120.0;
        }
        let whole = told.preferred_scale.unwrap_or_else(|| {
            (told.entered.iter())
                .filter_map(crate::outputs::output_scale)
                .max()
                .unwrap_or(1)
        });
        whole.max(1) as f32
    }
    fn want_cursor(&self, cursor: Option<Cursor>);
}

macro_rules! showing {
    ($role:ty, $ack:ident) => {
        impl Showing for $role {
            fn size(&self) -> Option<(u32, u32)> {
                self.painted.told().size
            }

            fn closed(&self) -> bool {
                self.painted.told().closed
            }

            fn pending(&self) -> bool {
                let told = self.painted.told();
                told.configure.is_some() || told.uncommitted
            }

            fn take_settled(&self) -> Vec<u32> {
                std::mem::take(&mut self.painted.told().settled)
            }

            fn take_input(&self) -> Vec<(Input, Instant)> {
                std::mem::take(&mut self.painted.told().input)
            }

            fn put_back(&self, mut input: Vec<(Input, Instant)>) {
                let mut told = self.painted.told();
                input.append(&mut told.input);
                told.input = input;
            }

            fn edit(&self, edits: &[Edit]) {
                self.painted
                    .edit(edits, |serial| self.$ack.ack_configure(serial));
            }

            fn take_frame(&self) -> bool {
                self.painted.take_frame()
            }

            fn await_frame(&self) {
                self.painted.await_frame();
            }

            fn wl_surface(&self) -> &WlSurface {
                &self.painted.surface
            }

            fn want_cursor(&self, cursor: Option<Cursor>) {
                self.painted.told().cursor = cursor;
            }
        }
    };
}

/// A layer surface showing a canvas.
pub struct LayerSurface {
    layer: LayerRole,
    painted: Painted,
    reach: RefCell<Option<Vec<Bounds>>>,
}

impl fmt::Debug for LayerSurface {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LayerSurface")
            .field("size", &self.size())
            .field("closed", &self.closed())
            .finish()
    }
}

showing!(LayerSurface, layer);

struct LayerRole(Option<ZwlrLayerSurfaceV1>);

pub(crate) struct WindowSurface {
    toplevel: XdgToplevel,
    xdg: XdgSurface,
    dialog: Option<XdgDialogV1>,
    imported: Option<ZxdgImportedV2>,
    inhibitor: RefCell<Option<ZwpKeyboardShortcutsInhibitorV1>>,
    painted: Painted,
    corners: Cell<u32>,
    least: Cell<(u32, u32)>,
    content: Cell<(u32, u32)>,
    geometry: Cell<Option<(i32, i32, i32, i32)>>,
    cursor: Cell<Option<Cursor>>,
    on_frame: Cell<Option<Cursor>>,
}

pub(crate) struct LockSurface {
    object: ExtSessionLockSurfaceV1,
    painted: Painted,
}

showing!(LockSurface, object);

impl LockSurface {
    pub(crate) fn new(display: &Display, lock: &SessionLock, output: &str) -> Option<Self> {
        let object = lock.object()?;
        let output = display.output(output)?;
        let mut painted = Painted::new(display);
        let shared = display.shared();
        let object = object.get_lock_surface(
            &painted.surface,
            &output,
            &shared.handle,
            Arc::clone(&painted.told),
        );
        // Configured at once, it commits only once that is acknowledged.
        painted.paint();
        display.flush();
        Some(Self { object, painted })
    }
}

impl Drop for LockSurface {
    fn drop(&mut self) {
        self.object.destroy();
    }
}

pub(crate) struct IconSurface {
    painted: Painted,
}

impl IconSurface {
    pub(crate) fn new(display: &Display) -> Self {
        let mut painted = Painted::new(display);
        painted.paint();
        Self { painted }
    }

    pub(crate) fn hold_by(&self, (x, y): (i32, i32)) {
        let surface = &self.painted.surface;
        // Moved from where it was, by the offset its first commit gives.
        if surface.version() >= 5 {
            surface.offset(-x, -y);
        }
        self.painted.told().uncommitted = true;
    }
}

impl Showing for IconSurface {
    fn size(&self) -> Option<(u32, u32)> {
        None
    }

    fn closed(&self) -> bool {
        false
    }

    fn pending(&self) -> bool {
        self.painted.told().uncommitted
    }

    fn take_settled(&self) -> Vec<u32> {
        std::mem::take(&mut self.painted.told().settled)
    }

    fn take_input(&self) -> Vec<(Input, Instant)> {
        Vec::new()
    }

    fn put_back(&self, _: Vec<(Input, Instant)>) {}

    fn edit(&self, edits: &[Edit]) {
        self.painted.edit(edits, |_| {});
    }

    fn take_frame(&self) -> bool {
        self.painted.take_frame()
    }

    fn await_frame(&self) {
        self.painted.await_frame();
    }

    fn wl_surface(&self) -> &WlSurface {
        &self.painted.surface
    }

    fn want_cursor(&self, _: Option<Cursor>) {}
}

pub(crate) struct CopySurface {
    painted: Painted,
    size: (u32, u32),
    scale: u32,
    copying: Option<Copying>,
}

/// Why a canvas was not copied.
#[derive(Debug, Clone, thiserror::Error)]
#[non_exhaustive]
pub enum CopyError {
    #[error("{width}x{height} at {scale}/120 scale exceeds buffer limits")]
    TooLarge { width: u32, height: u32, scale: u32 },
    #[error("the compositor does not support meridian_canvas_copy_v1")]
    NotCopied,
    #[error("the compositor does not advertise wl_shm")]
    NoShm,
    #[error("no memory to copy into: {0}")]
    NoMemory(#[source] Arc<io::Error>),
    /// The compositor's own reason, as it gave it.
    #[error("{0}")]
    Refused(String),
    #[error("cannot read what was copied: {0}")]
    Unread(#[source] Arc<io::Error>),
    /// Why the toolkit could not draw it itself.
    #[error("cannot draw canvas: {0}")]
    Undrawn(#[source] ArcError),
}

type CopyTold = Arc<Mutex<Option<Result<(), CopyError>>>>;

pub(crate) type Bounds = (i32, i32, i32, i32);

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Placement {
    pub(crate) anchor: Bounds,
    pub(crate) size: (u32, u32),
    pub(crate) side: Side,
    pub(crate) align: Align,
    pub(crate) offset: (i32, i32),
    pub(crate) pointer: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Room {
    pub(crate) top: u32,
    pub(crate) right: u32,
    pub(crate) bottom: u32,
    pub(crate) left: u32,
}

#[derive(Clone, Copy)]
pub(crate) enum Parent<'a> {
    Layer(&'a LayerSurface),
    Window(&'a WindowSurface),
    Popup(&'a PopupSurface),
}

pub(crate) struct PopupSurface {
    popup: XdgPopup,
    xdg: XdgSurface,
    painted: Painted,
    grab: Option<(wayland_client::protocol::wl_seat::WlSeat, u32)>,
}

showing!(PopupSurface, xdg);

impl Dispatch<XdgSurface, Shared> for Heard {
    fn event(
        heard: &mut Self,
        _: &XdgSurface,
        event: xdg_surface::Event,
        told: &Shared,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            told.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .configure = Some(serial);
            heard.changed = true;
        }
    }
}

wayland_client::delegate_noop!(Heard: ignore XdgDialogV1);
wayland_client::delegate_noop!(Heard: ignore XdgPositioner);
wayland_client::delegate_noop!(Heard: ignore WlRegion);

impl Dispatch<ExtSessionLockSurfaceV1, Shared> for Heard {
    fn event(
        heard: &mut Self,
        _: &ExtSessionLockSurfaceV1,
        event: ext_session_lock_surface_v1::Event,
        told: &Shared,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_session_lock_surface_v1::Event::Configure {
            serial,
            width,
            height,
        } = event
        {
            let mut told = told.lock().unwrap_or_else(PoisonError::into_inner);
            told.configure = Some(serial);
            told.size = Some((width, height));
            heard.changed = true;
        }
    }
}

impl Dispatch<MeridianCanvasV1, Shared> for Heard {
    fn event(
        heard: &mut Self,
        _: &MeridianCanvasV1,
        event: meridian_canvas_v1::Event,
        told: &Shared,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let mut told = told.lock().unwrap_or_else(PoisonError::into_inner);
        match event {
            meridian_canvas_v1::Event::Settled { cookie } => told.settled.push(cookie),
            meridian_canvas_v1::Event::Covered { covered } => told.covered = covered != 0,
            meridian_canvas_v1::Event::Behind { light } => told.behind = Some(light),
            meridian_canvas_v1::Event::Tinted { red, green, blue } => {
                told.tinted = Some(Tint::Window([red, green, blue]));
            }
            meridian_canvas_v1::Event::Untinted => told.tinted = Some(Tint::None),
            _ => return,
        }
        heard.changed = true;
    }
}

impl Dispatch<WlSurface, Shared> for Heard {
    fn event(
        heard: &mut Self,
        _: &WlSurface,
        event: wl_surface::Event,
        told: &Shared,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let mut told = told.lock().unwrap_or_else(PoisonError::into_inner);
        match event {
            wl_surface::Event::Enter { output } => told.entered.push(output),
            wl_surface::Event::Leave { output } => told.entered.retain(|on| *on != output),
            wl_surface::Event::PreferredBufferScale { factor } => {
                told.preferred_scale = Some(factor);
            }
            _ => return,
        }
        heard.changed = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resizing_configure_waits_for_frame_callback_unless_suspended() {
        let mut told = Told {
            configure: Some(7),
            resizing: true,
            ..Told::default()
        };
        assert!(!told.awaits_commit());
        told.suspended = true;
        assert!(told.awaits_commit());
        told.suspended = false;
        told.resizing = false;
        assert!(told.awaits_commit());
    }

    #[test]
    fn older_frame_callback_does_not_mark_newer_commit_shown() {
        let seen = Seen::new();
        assert!(seen.shown());
        let first = seen.asked.fetch_add(1, Ordering::Relaxed) + 1;
        let second = seen.asked.fetch_add(1, Ordering::Relaxed) + 1;
        seen.await_shown();
        assert!(!seen.told_shown(first));
        assert!(!seen.shown());
        assert!(seen.told_shown(second));
        assert!(seen.shown());
    }
}
