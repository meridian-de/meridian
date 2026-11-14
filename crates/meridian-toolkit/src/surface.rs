//! Surfaces that show a canvas: layer surfaces, along the edges of an
//! output or over everything, windows, popups beside part of them, and
//! the surfaces of a session lock, one on each output.

use std::{
    cell::{Cell, RefCell},
    fs::File,
    io,
    os::{fd::AsFd, unix::fs::FileExt},
    rc::Rc,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

use meridian_canvas::Edit;
use rustix::fs::MemfdFlags;
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle,
    backend::ObjectId,
    protocol::{
        wl_buffer::WlBuffer,
        wl_output::WlOutput,
        wl_region::WlRegion,
        wl_seat::WlSeat,
        wl_shm,
        wl_surface::{self, WlSurface},
    },
};
use wayland_protocols::wp::keyboard_shortcuts_inhibit::zv1::client::zwp_keyboard_shortcuts_inhibitor_v1::{
    self, ZwpKeyboardShortcutsInhibitorV1,
};
use wayland_protocols::ext::session_lock::v1::client::ext_session_lock_surface_v1::{
    self, ExtSessionLockSurfaceV1,
};
use wayland_protocols::xdg::{
    dialog::v1::client::xdg_dialog_v1::XdgDialogV1,
    foreign::zv2::client::zxdg_imported_v2::{self, ZxdgImportedV2},
    shell::client::{
        xdg_popup::{self, XdgPopup},
        xdg_positioner::{self as positioner, ConstraintAdjustment, XdgPositioner},
        xdg_surface::{self, XdgSurface},
        xdg_toplevel::{self, XdgToplevel},
    },
};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::{
    self, ZwlrLayerSurfaceV1,
};

pub use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::Layer, zwlr_layer_surface_v1::Anchor,
    zwlr_layer_surface_v1::KeyboardInteractivity,
};

use crate::{
    display::{Canvases, Display, Heard},
    drawing::{Frame, OwnCanvas},
    image::Pixels,
    lock::SessionLock,
    protocol::{
        meridian_canvas_copy_v1::{self, MeridianCanvasCopyV1},
        meridian_canvas_v1::{self, MeridianCanvasV1},
    },
    seat::Input,
    view::{Align, Cursor, Finger, Modifiers, Pulled, Side},
};

/// The most bytes of edits one request carries, inside Wayland's 4 KiB a
/// message.
const CHUNK: usize = 3000;

/// The room round a window the toolkit frames itself, for its shadow and
/// to be resized by, in logical pixels: as far as the shadow reaches.
const FRAME_ROOM: u32 = 24;

const CORNER_REACH: f32 = 24.0;

/// Where a layer surface goes and how it takes the keyboard.
#[derive(Debug, Clone, PartialEq)]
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
    /// For a layer the compositor pulls open with a finger, how far in from
    /// the edge it comes from what it shows ends, in logical pixels: let go
    /// past half of that, it stays open. 0 for all of it.
    pub pull_extent: u32,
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
            pull_extent: 0,
        }
    }
}

/// What a window is and how it opens.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct WindowOptions {
    pub title: String,
    /// The name of its desktop entry, without `.desktop`.
    pub app_id: String,
    /// In logical pixels, until the compositor or the person sizes it; 0
    /// along an axis for the room its view takes.
    pub size: (u32, u32),
    /// The least it can be made, in logical pixels; 0 along an axis for
    /// the least its view takes.
    pub least: (u32, u32),
    /// The window of another program it is a dialog of, by the handle that
    /// program exported it with.
    pub parent: Option<String>,
    /// Its parent cannot be used while it is open.
    pub modal: bool,
    /// How round its corners are, and its shadow, in logical pixels, for
    /// a window whose view is a card rounded so; 0 for as Meridian rounds
    /// windows.
    pub corners: u32,
}

/// How a window is, as the compositor last told.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WindowState {
    /// It has the keyboard, or is what was last used.
    pub active: bool,
    pub maximized: bool,
    pub fullscreen: bool,
    /// The compositor offers no maximizing or restoring, as when it keeps
    /// the window filling a phone's display: a button for it would do
    /// nothing.
    pub no_maximize: bool,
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
    /// Whether its view has what to commit: a configure to acknowledge, or
    /// its role's state set since it last committed.
    pub(crate) fn awaits_commit(&self) -> bool {
        self.configure.is_some() || self.uncommitted
    }

    pub(crate) fn suspended(&self) -> bool {
        self.suspended
    }
}

pub(crate) type Shared = Arc<Mutex<Told>>;

#[derive(Debug)]
pub(crate) struct Seen {
    shown: AtomicBool,
    awaited: AtomicBool,
}

impl Seen {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            shown: AtomicBool::new(true),
            awaited: AtomicBool::new(false),
        })
    }

    pub(crate) fn shown(&self) -> bool {
        self.shown.load(Ordering::Relaxed)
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
        self.shown.store(false, Ordering::Relaxed);
        surface.frame(handle, Arc::clone(self));
    }

    pub(crate) fn await_shown(&self) {
        self.awaited.store(true, Ordering::Relaxed);
    }

    pub(crate) fn told_shown(&self) -> bool {
        self.shown.store(true, Ordering::Relaxed);
        self.awaited()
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
    Own(Rc<OwnCanvas>),
}

impl Painted {
    fn output(&self) -> Option<WlOutput> {
        self.told().entered.first().cloned()
    }

    fn new(display: &Display) -> Self {
        let shared = display.shared();
        let told = Shared::default();
        let surface = shared
            .globals
            .compositor
            .create_surface(&shared.handle, Arc::clone(&told));
        Self {
            display: display.clone(),
            surface,
            canvas: None,
            told,
            seen: Seen::new(),
            shown: true,
        }
    }

    /// Whether the compositor showed what it last committed, so that what
    /// is drawn now is not held behind that: the frame then taken for the
    /// component to draw.
    fn take_frame(&self) -> bool {
        match &self.canvas {
            Some(Canvas::Own(canvas)) => canvas.take_frame(),
            _ => self.seen.take_shown(),
        }
    }

    fn await_frame(&self) {
        match &self.canvas {
            Some(Canvas::Own(canvas)) => canvas.await_frame(),
            _ => self.seen.await_shown(),
        }
    }

    fn show(&mut self) {
        self.paint();
        self.surface.commit();
        self.display.flush();
    }

    fn paint(&mut self) {
        self.paint_shown(true);
    }

    fn paint_shown(&mut self, shown: bool) {
        self.shown = shown;
        let shared = self.display.shared();
        self.canvas = Some(match &shared.globals.canvases {
            Canvases::Compositor(manager) => Canvas::Compositor(manager.get_canvas(
                &self.surface,
                &shared.handle,
                Arc::clone(&self.told),
            )),
            Canvases::Own(drawing) => {
                Canvas::Own(drawing.canvas(&self.surface, Arc::clone(&self.told), shown))
            }
        });
    }

    fn compositor(&self, version: u32) -> Option<&MeridianCanvasV1> {
        match &self.canvas {
            Some(Canvas::Compositor(canvas)) if canvas.version() >= version => Some(canvas),
            _ => None,
        }
    }

    fn round(&self, radius: u32) {
        if let Some(canvas) = self.compositor(3) {
            canvas.round(radius);
        }
    }

    fn pull_shut(&self, seat: &WlSeat, serial: u32) {
        if let Some(canvas) = self.compositor(5) {
            canvas.pull_shut(seat, serial);
        }
    }

    fn pull_open(&self, seat: &WlSeat, serial: u32, pulled: Pulled) {
        if let Some(canvas) = self.compositor(7) {
            let pulled = match pulled {
                Pulled::Search => meridian_canvas_v1::Pulled::Search,
                Pulled::ControlCenter => meridian_canvas_v1::Pulled::ControlCenter,
            };
            canvas.pull_open(seat, serial, pulled);
        }
    }

    fn pull_extent(&self, extent: u32) {
        if let Some(canvas) = self.compositor(8) {
            canvas.pull_extent(extent);
        }
    }

    fn launch_from(&self, serial: u32, [x, y, width, height]: [f32; 4]) {
        if let Some(canvas) = self.compositor(6) {
            canvas.launch_from(
                serial,
                f64::from(x),
                f64::from(y),
                f64::from(width),
                f64::from(height),
            );
        }
    }

    /// Has what is behind all of it, `size` large, measured from now on,
    /// or no longer with none; committed at once, there being nothing else
    /// to commit with it.
    fn gauge(&self, size: Option<(u32, u32)>) {
        let Some(canvas) = self.compositor(6) else {
            return;
        };
        let (width, height) = size.unwrap_or_default();
        canvas.gauge(0.0, 0.0, f64::from(width), f64::from(height));
        self.surface.commit();
        self.display.flush();
    }

    fn tint(&self, asked: Option<(u32, u32, u32)>) {
        let Some(canvas) = self.compositor(6) else {
            return;
        };
        let (width, height, below) = asked.unwrap_or_default();
        canvas.tint(0.0, f64::from(height), f64::from(width), f64::from(below));
        self.surface.commit();
        self.display.flush();
    }

    fn told(&self) -> std::sync::MutexGuard<'_, Told> {
        self.told.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn edit(&self, edits: &[Edit], ack: impl FnOnce(u32)) {
        let mut bytes = Vec::new();
        for edit in edits {
            edit.write_within_limits(&mut bytes);
        }
        match &self.canvas {
            Some(Canvas::Compositor(canvas)) => {
                for chunk in bytes.chunks(CHUNK) {
                    canvas.edit(chunk.to_vec());
                }
                // One never shown never hears of a frame.
                if self.shown {
                    self.seen.ask(&self.surface, &self.display.shared().handle);
                }
            }
            Some(Canvas::Own(canvas)) => {
                let now = Instant::now();
                canvas.apply(&bytes, now);
                if !canvas.framed() && !self.told().awaits_commit() {
                    return;
                }
                canvas.draw(now);
            }
            None => {}
        }
        let configure = {
            let mut told = self.told();
            told.uncommitted = false;
            told.configure.take()
        };
        if let Some(serial) = configure {
            ack(serial);
        }
        self.surface.commit();
        self.display.flush();
    }
}

impl Drop for Painted {
    fn drop(&mut self) {
        if let Some(Canvas::Compositor(canvas)) = &self.canvas {
            canvas.destroy();
        }
        self.canvas = None;
        self.surface.destroy();
        self.display.flush();
    }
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
    fn want_cursor(&self, cursor: Option<Cursor>);
    fn launch_from(&self, _serial: u32, _icon: [f32; 4]) {}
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

            fn launch_from(&self, serial: u32, icon: [f32; 4]) {
                self.painted.launch_from(serial, icon);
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

showing!(LayerSurface, layer);

struct LayerRole(Option<ZwlrLayerSurfaceV1>);

impl LayerRole {
    fn ack_configure(&self, serial: u32) {
        if let Some(layer) = &self.0 {
            layer.ack_configure(serial);
        }
    }
}

impl LayerSurface {
    pub(crate) fn pull_shut(&self, seat: &WlSeat, serial: u32) {
        self.painted.pull_shut(seat, serial);
    }

    pub(crate) fn pull_open(&self, seat: &WlSeat, serial: u32, pulled: Pulled) {
        self.painted.pull_open(seat, serial, pulled);
    }

    /// Whether something in front covers it whole, as a fullscreen window
    /// covers the top layer, so that it is not shown.
    pub(crate) fn covered(&self) -> bool {
        self.painted.told().covered
    }

    pub(crate) fn gauge(&self, size: Option<(u32, u32)>) {
        self.painted.gauge(size);
    }

    pub(crate) fn behind(&self) -> Option<u32> {
        self.painted.told().behind
    }

    pub(crate) fn tint(&self, asked: Option<(u32, u32, u32)>) {
        self.painted.tint(asked);
    }

    pub(crate) fn tinted(&self) -> Option<Tint> {
        self.painted.told().tinted
    }

    pub(crate) fn output(&self) -> Option<WlOutput> {
        self.painted.output()
    }

    /// The surface, its first commit sent: it has a size once the
    /// compositor configures it.
    pub fn new(display: &Display, options: &LayerOptions) -> Self {
        let painted = Painted::new(display);
        let shared = display.shared();
        let output = options
            .output
            .as_deref()
            .and_then(|name| display.output(name));
        let Some(layer_shell) = &shared.globals.layer_shell else {
            tracing::warn!(
                "the compositor has no layer shell for {:?}",
                options.namespace
            );
            painted.told().closed = true;
            return Self {
                layer: LayerRole(None),
                painted,
                reach: RefCell::new(None),
            };
        };
        let layer = layer_shell.get_layer_surface(
            &painted.surface,
            output.as_ref(),
            options.layer,
            options.namespace.clone(),
            &shared.handle,
            Arc::clone(&painted.told),
        );
        layer.set_size(options.size.0, options.size.1);
        layer.set_anchor(options.anchor);
        layer.set_exclusive_zone(options.exclusive_zone);
        let [top, right, bottom, left] = options.margins;
        layer.set_margin(top, right, bottom, left);
        layer.set_keyboard_interactivity(options.keyboard);
        let mut surface = Self {
            layer: LayerRole(Some(layer)),
            painted,
            reach: RefCell::new(None),
        };
        if options.passive {
            surface.reach(Some(Vec::new()));
        }
        surface.painted.show();
        if options.pull_extent > 0 {
            surface.painted.pull_extent(options.pull_extent);
            surface.painted.told().uncommitted = true;
        }
        surface
    }

    /// The size the compositor gave it, in logical pixels, once it did.
    pub fn size(&self) -> Option<(u32, u32)> {
        Showing::size(self)
    }

    /// Whether the compositor took it away for good.
    pub fn closed(&self) -> bool {
        Showing::closed(self)
    }

    /// Sends `edits` and commits them, with the size last configured.
    pub fn edit(&self, edits: &[Edit]) {
        Showing::edit(self, edits);
    }

    pub(crate) fn reconfigure(&self, was: &LayerOptions, now: &LayerOptions) {
        let Some(layer) = &self.layer.0 else {
            return;
        };
        if was.layer != now.layer && self.moves_between_layers() {
            layer.set_layer(now.layer);
        }
        if was.size != now.size {
            layer.set_size(now.size.0, now.size.1);
        }
        if was.anchor != now.anchor {
            layer.set_anchor(now.anchor);
        }
        if was.exclusive_zone != now.exclusive_zone {
            layer.set_exclusive_zone(now.exclusive_zone);
        }
        if was.margins != now.margins {
            let [top, right, bottom, left] = now.margins;
            layer.set_margin(top, right, bottom, left);
        }
        if was.keyboard != now.keyboard {
            layer.set_keyboard_interactivity(now.keyboard);
        }
        if was.passive != now.passive {
            self.reach(now.passive.then(Vec::new));
        }
        if was.pull_extent != now.pull_extent {
            self.painted.pull_extent(now.pull_extent);
        }
        self.painted.told().uncommitted = true;
    }

    pub(crate) fn moves_between_layers(&self) -> bool {
        self.layer
            .0
            .as_ref()
            .is_some_and(|layer| layer.version() >= 2)
    }

    pub(crate) fn let_go(&self) {
        self.reach(Some(Vec::new()));
    }

    pub(crate) fn take_back(&self, passive: bool) {
        self.reach(passive.then(Vec::new));
    }

    pub(crate) fn reach_solid(&self, solid: Vec<Bounds>) {
        if self.reach.borrow().as_ref() != Some(&solid) {
            self.reach(Some(solid));
        }
    }

    fn reach(&self, region: Option<Vec<Bounds>>) {
        let painted = &self.painted;
        match &region {
            None => painted.surface.set_input_region(None),
            Some(parts) => {
                let shared = painted.display.shared();
                let made = shared.globals.compositor.create_region(&shared.handle, ());
                for &(x, y, width, height) in parts {
                    made.add(x, y, width, height);
                }
                painted.surface.set_input_region(Some(&made));
                made.destroy();
            }
        }
        self.reach.replace(region);
        painted.told().uncommitted = true;
    }
}

impl Drop for LayerSurface {
    fn drop(&mut self) {
        if let Some(layer) = &self.layer.0 {
            layer.destroy();
        }
    }
}

pub(crate) struct WindowSurface {
    toplevel: XdgToplevel,
    xdg: XdgSurface,
    dialog: Option<XdgDialogV1>,
    imported: Option<ZxdgImportedV2>,
    inhibitor: RefCell<Option<ZwpKeyboardShortcutsInhibitorV1>>,
    painted: Painted,
    corners: Cell<u32>,
    content: Cell<(u32, u32)>,
    geometry: Cell<Option<(i32, i32, i32, i32)>>,
    cursor: Cell<Option<Cursor>>,
    on_frame: Cell<Option<Cursor>>,
}

impl Showing for WindowSurface {
    fn size(&self) -> Option<(u32, u32)> {
        self.painted.told().size
    }

    fn closed(&self) -> bool {
        self.painted.told().closed
    }

    fn pending(&self) -> bool {
        self.painted.told().awaits_commit()
    }

    fn take_settled(&self) -> Vec<u32> {
        std::mem::take(&mut self.painted.told().settled)
    }

    fn take_input(&self) -> Vec<(Input, Instant)> {
        let input = std::mem::take(&mut self.painted.told().input);
        let before = self.on_frame.get();
        let input = input
            .into_iter()
            .filter(|(input, _)| match *input {
                Input::Down { x, y, .. } => {
                    let Some(edge) = self.edge_at((x, y)) else {
                        return true;
                    };
                    if let Some((seat, serial)) = self.painted.display.pressed() {
                        self.toplevel.resize(&seat, serial, edge);
                    }
                    false
                }
                Input::Moved {
                    by: Finger::Pointer,
                    x,
                    y,
                } => {
                    self.on_frame.set(self.edge_at((x, y)).map(edge_cursor));
                    true
                }
                Input::Left => {
                    self.on_frame.set(None);
                    true
                }
                _ => true,
            })
            .collect();
        if self.on_frame.get() != before {
            self.want_cursor(self.cursor.get());
            self.painted.display.show_cursors();
        }
        input
    }

    fn put_back(&self, mut input: Vec<(Input, Instant)>) {
        let mut told = self.painted.told();
        input.append(&mut told.input);
        told.input = input;
    }

    fn edit(&self, edits: &[Edit]) {
        if let Some(Canvas::Own(canvas)) = &self.painted.canvas {
            canvas.set_frame(self.frame());
            self.set_geometry(self.content.get());
        }
        self.painted
            .edit(edits, |serial| self.xdg.ack_configure(serial));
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
        self.cursor.set(cursor);
        self.painted.told().cursor = self.on_frame.get().or(cursor);
    }

    fn launch_from(&self, serial: u32, icon: [f32; 4]) {
        self.painted.launch_from(serial, icon);
    }
}

impl WindowSurface {
    pub(crate) fn output(&self) -> Option<WlOutput> {
        self.painted.output()
    }

    pub(crate) fn new(display: &Display, options: &WindowOptions, least: (u32, u32)) -> Self {
        let mut painted = Painted::new(display);
        let shared = display.shared();
        let handle = &shared.handle;
        let xdg = shared.globals.wm_base.get_xdg_surface(
            &painted.surface,
            handle,
            Arc::clone(&painted.told),
        );
        let toplevel = xdg.get_toplevel(handle, Arc::clone(&painted.told));
        toplevel.set_title(options.title.clone());
        toplevel.set_app_id(options.app_id.clone());
        let pixels = |length: u32| i32::try_from(length).unwrap_or(i32::MAX);
        toplevel.set_min_size(pixels(least.0), pixels(least.1));
        let heard = shared.heard.borrow();
        let imported =
            options
                .parent
                .as_ref()
                .zip(heard.importer.as_ref())
                .map(|(parent, importer)| {
                    let imported =
                        importer.import_toplevel(parent.clone(), handle, Arc::clone(&painted.told));
                    imported.set_parent_of(&painted.surface);
                    imported
                });
        let dialog = heard
            .dialogs
            .as_ref()
            .filter(|_| options.modal)
            .map(|dialogs| {
                let dialog = dialogs.get_xdg_dialog(&toplevel, handle, ());
                dialog.set_modal();
                dialog
            });
        drop(heard);
        painted.paint();
        painted.round(options.corners);
        painted.surface.commit();
        display.flush();
        Self {
            toplevel,
            xdg,
            dialog,
            imported,
            inhibitor: RefCell::default(),
            painted,
            corners: Cell::new(options.corners),
            content: Cell::default(),
            geometry: Cell::default(),
            cursor: Cell::default(),
            on_frame: Cell::default(),
        }
    }

    pub(crate) fn frame_room(&self) -> u32 {
        let own = matches!(self.painted.canvas, Some(Canvas::Own(_)));
        let told = self.painted.told();
        let state = told.window.unwrap_or_default();
        if own && !told.tiled && !state.maximized && !state.fullscreen {
            FRAME_ROOM
        } else {
            0
        }
    }

    fn frame(&self) -> Option<Frame> {
        let room = self.frame_room();
        (room > 0).then(|| Frame {
            room,
            radius: match self.corners.get() {
                0 => meridian_style::WINDOW_RADIUS,
                corners => corners as f32,
            },
            active: self.state().active,
        })
    }

    fn edge_at(&self, (x, y): (f32, f32)) -> Option<xdg_toplevel::ResizeEdge> {
        use xdg_toplevel::ResizeEdge;
        let room = self.frame_room() as f32;
        if room == 0.0 {
            return None;
        }
        let (width, height) = self.content.get();
        let (width, height) = (width as f32, height as f32);
        let (x, y) = (x - room, y - room);
        let (left, right, top, bottom) = (x < 0.0, x >= width, y < 0.0, y >= height);
        let near = |at: f32, length: f32| (at < CORNER_REACH, at >= length - CORNER_REACH);
        let ((near_left, near_right), (near_top, near_bottom)) = (near(x, width), near(y, height));
        Some(if (top && near_left) || (left && near_top) {
            ResizeEdge::TopLeft
        } else if (top && near_right) || (right && near_top) {
            ResizeEdge::TopRight
        } else if (bottom && near_left) || (left && near_bottom) {
            ResizeEdge::BottomLeft
        } else if (bottom && near_right) || (right && near_bottom) {
            ResizeEdge::BottomRight
        } else if top {
            ResizeEdge::Top
        } else if bottom {
            ResizeEdge::Bottom
        } else if left {
            ResizeEdge::Left
        } else if right {
            ResizeEdge::Right
        } else {
            return None;
        })
    }

    pub(crate) fn keep_shortcuts(&self, keep: bool) {
        let mut inhibitor = self.inhibitor.borrow_mut();
        if keep == inhibitor.is_some() {
            return;
        }
        if let Some(inhibitor) = inhibitor.take() {
            inhibitor.destroy();
            let mut told = self.painted.told();
            told.keeps_shortcuts = false;
            told.shortcuts_taken_back = None;
            return;
        }
        let shared = self.painted.display.shared();
        let made = shared
            .heard
            .borrow()
            .shortcuts_inhibit
            .clone()
            .zip(self.painted.display.seat())
            .map(|(manager, seat)| {
                manager.inhibit_shortcuts(
                    &self.painted.surface,
                    &seat,
                    &shared.handle,
                    Arc::clone(&self.painted.told),
                )
            });
        *inhibitor = made;
    }

    pub(crate) fn take_shortcuts_taken_back(&self) -> Option<Modifiers> {
        self.painted.told().shortcuts_taken_back.take()
    }

    pub(crate) fn configured(&self) -> Option<(u32, u32)> {
        self.painted.told().size
    }

    pub(crate) fn state(&self) -> WindowState {
        self.painted.told().window.unwrap_or_default()
    }

    pub(crate) fn take_close_asked(&self) -> bool {
        let mut told = self.painted.told();
        std::mem::take(&mut told.close_asked) | std::mem::take(&mut told.orphaned)
    }

    pub(crate) fn reconfigure(&self, was: &WindowOptions, now: &WindowOptions, least: (u32, u32)) {
        if was.title != now.title {
            self.toplevel.set_title(now.title.clone());
        }
        if was.corners != now.corners {
            self.painted.round(now.corners);
            self.corners.set(now.corners);
        }
        let pixels = |length: u32| i32::try_from(length).unwrap_or(i32::MAX);
        self.toplevel.set_min_size(pixels(least.0), pixels(least.1));
        self.painted.told().uncommitted = true;
    }

    pub(crate) fn set_geometry(&self, size: (u32, u32)) {
        self.content.set(size);
        let pixels = |length: u32| i32::try_from(length).unwrap_or(i32::MAX);
        let room = pixels(self.frame_room());
        let geometry = (room, room, pixels(size.0), pixels(size.1));
        if self.geometry.replace(Some(geometry)) != Some(geometry) {
            self.xdg
                .set_window_geometry(geometry.0, geometry.1, geometry.2, geometry.3);
        }
    }

    pub(crate) fn start_move(&self, seat: &WlSeat, serial: u32) {
        self.toplevel._move(seat, serial);
    }

    pub(crate) fn toggle_maximized(&self) {
        if self.state().maximized {
            self.toplevel.unset_maximized();
        } else {
            self.toplevel.set_maximized();
        }
    }

    pub(crate) fn minimize(&self) {
        self.toplevel.set_minimized();
    }

    pub(crate) fn show_menu(&self, seat: &WlSeat, serial: u32, at: (f32, f32)) {
        #[expect(clippy::cast_possible_truncation, reason = "a point on a window")]
        self.toplevel
            .show_window_menu(seat, serial, at.0.round() as i32, at.1.round() as i32);
    }
}

impl Drop for WindowSurface {
    fn drop(&mut self) {
        if let Some(dialog) = &self.dialog {
            dialog.destroy();
        }
        if let Some(imported) = &self.imported {
            imported.destroy();
        }
        if let Some(inhibitor) = self.inhibitor.take() {
            inhibitor.destroy();
        }
        self.toplevel.destroy();
        self.xdg.destroy();
    }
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
pub enum CopyError {
    #[error("{width}x{height} at {scale}/120 is too large")]
    TooLarge { width: u32, height: u32, scale: u32 },
    #[error("the compositor copies no canvases")]
    NotCopied,
    #[error("the compositor has no wl_shm")]
    NoShm,
    #[error("no memory to copy into: {0}")]
    NoMemory(#[source] Arc<io::Error>),
    /// The compositor's own reason, as it gave it.
    #[error("{0}")]
    Refused(String),
    #[error("cannot read what was copied: {0}")]
    Unread(#[source] Arc<io::Error>),
    /// Why the toolkit could not draw it itself.
    #[error("cannot draw it: {0}")]
    Undrawn(String),
}

type CopyTold = Arc<Mutex<Option<Result<(), CopyError>>>>;

enum Copying {
    Asked {
        object: MeridianCanvasCopyV1,
        buffer: WlBuffer,
        file: File,
        pixels: (u32, u32, u32),
        told: CopyTold,
    },
    Drawn(Option<Result<Pixels, CopyError>>),
}

impl CopySurface {
    pub(crate) fn new(display: &Display, size: (u32, u32), scale: u32) -> Self {
        let mut painted = Painted::new(display);
        painted.paint_shown(false);
        Self {
            painted,
            size,
            scale,
            copying: None,
        }
    }

    pub(crate) fn sized(&self) -> ((u32, u32), u32) {
        (self.size, self.scale)
    }

    pub(crate) fn asked(&self) -> bool {
        self.copying.is_some()
    }

    pub(crate) fn copy(&mut self) -> Result<(), CopyError> {
        let (width, height) = self.size;
        let too_large = || CopyError::TooLarge {
            width,
            height,
            scale: self.scale,
        };
        let pixels = |side: u32| {
            u32::try_from(
                (u64::from(side) * u64::from(self.scale))
                    .div_ceil(120)
                    .max(1),
            )
            .map_err(|_| too_large())
        };
        let (shown_width, shown_height) = (pixels(width)?, pixels(height)?);
        let stride = shown_width.checked_mul(4).ok_or_else(too_large)?;
        let (Ok(pool_length), Ok(buffer_width), Ok(buffer_height), Ok(row)) = (
            i32::try_from(u64::from(stride) * u64::from(shown_height)),
            i32::try_from(shown_width),
            i32::try_from(shown_height),
            i32::try_from(stride),
        ) else {
            return Err(too_large());
        };
        if let Some(Canvas::Own(canvas)) = &self.painted.canvas {
            let drawn = canvas
                .pixels(self.scale, self.size)
                .map_err(|error| CopyError::Undrawn(error.to_string()));
            self.copying = Some(Copying::Drawn(Some(drawn)));
            self.painted.display.shared().heard.borrow_mut().changed = true;
            return Ok(());
        }
        let display = &self.painted.display;
        let shared = display.shared();
        let canvas = self.painted.compositor(2).ok_or(CopyError::NotCopied)?;
        let pictures = shared.pictures.borrow();
        let shm = pictures.shm.as_ref().ok_or(CopyError::NoShm)?;
        let file = rustix::fs::memfd_create("copy", MemfdFlags::CLOEXEC)
            .map(File::from)
            .map_err(io::Error::from)
            .and_then(|file| {
                file.set_len(pool_length.unsigned_abs().into())
                    .map(|()| file)
            })
            .map_err(|error| CopyError::NoMemory(Arc::new(error)))?;
        let pool = shm.create_pool(file.as_fd(), pool_length, &pictures.handle, ());
        let buffer = pool.create_buffer(
            0,
            buffer_width,
            buffer_height,
            row,
            wl_shm::Format::Argb8888,
            &pictures.handle,
            (),
        );
        pool.destroy();
        let told = Arc::default();
        let object = canvas.copy(&buffer, 0, 0, self.scale, &shared.handle, Arc::clone(&told));
        display.flush();
        self.copying = Some(Copying::Asked {
            object,
            buffer,
            file,
            pixels: (shown_width, shown_height, stride),
            told,
        });
        Ok(())
    }

    pub(crate) fn take_copied(&mut self) -> Option<Result<Pixels, CopyError>> {
        let (file, (width, height, stride), told) = match self.copying.as_mut()? {
            Copying::Asked {
                file, pixels, told, ..
            } => (file, *pixels, told),
            Copying::Drawn(drawn) => return drawn.take(),
        };
        let told = told.lock().unwrap_or_else(PoisonError::into_inner).take()?;
        Some(told.and_then(|()| {
            let mut bytes = vec![0; stride as usize * height as usize];
            file.read_exact_at(&mut bytes, 0)
                .map_err(|error| CopyError::Unread(Arc::new(error)))?;
            Ok(Pixels {
                width,
                height,
                stride,
                bytes,
            })
        }))
    }
}

impl Drop for Copying {
    fn drop(&mut self) {
        if let Self::Asked { object, buffer, .. } = self {
            object.destroy();
            buffer.destroy();
        }
    }
}

impl Showing for CopySurface {
    fn size(&self) -> Option<(u32, u32)> {
        Some(self.size)
    }

    fn closed(&self) -> bool {
        false
    }

    fn pending(&self) -> bool {
        false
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

pub(crate) type Bounds = (i32, i32, i32, i32);

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Placement {
    pub(crate) anchor: Bounds,
    pub(crate) size: (u32, u32),
    pub(crate) side: Side,
    pub(crate) align: Align,
    pub(crate) offset: (i32, i32),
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
}

showing!(PopupSurface, xdg);

impl PopupSurface {
    pub(crate) fn new(
        display: &Display,
        parent: Parent<'_>,
        placement: Placement,
        grabbing: Option<(WlSeat, u32)>,
    ) -> Self {
        let mut painted = Painted::new(display);
        let shared = display.shared();
        let handle = &shared.handle;
        let xdg = shared.globals.wm_base.get_xdg_surface(
            &painted.surface,
            handle,
            Arc::clone(&painted.told),
        );
        let positioner = positioner(display, placement);
        let popup = match parent {
            Parent::Layer(layer) => {
                let popup = xdg.get_popup(None, &positioner, handle, Arc::clone(&painted.told));
                if let Some(role) = &layer.layer.0 {
                    role.get_popup(&popup);
                }
                popup
            }
            Parent::Window(window) => xdg.get_popup(
                Some(&window.xdg),
                &positioner,
                handle,
                Arc::clone(&painted.told),
            ),
            Parent::Popup(parent) => xdg.get_popup(
                Some(&parent.xdg),
                &positioner,
                handle,
                Arc::clone(&painted.told),
            ),
        };
        positioner.destroy();
        painted.told().opened_from = match parent {
            Parent::Layer(layer) => Some(layer.wl_surface().id()),
            Parent::Window(window) => Some(window.wl_surface().id()),
            Parent::Popup(parent) => parent.painted.told().opened_from.clone(),
        };
        if let Some((seat, serial)) = grabbing {
            popup.grab(&seat, serial);
            shared
                .heard
                .borrow_mut()
                .menus
                .push(painted.surface.clone());
        }
        painted.show();
        Self {
            popup,
            xdg,
            painted,
        }
    }

    pub(crate) fn reposition(&self, placement: Placement) {
        let positioner = positioner(&self.painted.display, placement);
        self.popup.reposition(&positioner, 0);
        positioner.destroy();
    }

    pub(crate) fn placed(&self) -> Option<Bounds> {
        self.painted.told().placed
    }

    pub(crate) fn shape(&self, room: Room, size: (u32, u32), passive: bool) {
        let painted = &self.painted;
        let pixels = |length: u32| i32::try_from(length).unwrap_or(i32::MAX);
        let (x, y, width, height) = (
            pixels(room.left),
            pixels(room.top),
            pixels(size.0),
            pixels(size.1),
        );
        self.xdg.set_window_geometry(x, y, width, height);
        let shared = painted.display.shared();
        let region = shared.globals.compositor.create_region(&shared.handle, ());
        if !passive {
            region.add(x, y, width, height);
        }
        painted.surface.set_input_region(Some(&region));
        region.destroy();
        painted.told().uncommitted = true;
    }
}

impl Drop for PopupSurface {
    fn drop(&mut self) {
        self.popup.destroy();
        self.xdg.destroy();
    }
}

fn edge_cursor(edge: xdg_toplevel::ResizeEdge) -> Cursor {
    use xdg_toplevel::ResizeEdge;
    match edge {
        ResizeEdge::Top => Cursor::NorthResize,
        ResizeEdge::TopRight => Cursor::NorthEastResize,
        ResizeEdge::Right => Cursor::EastResize,
        ResizeEdge::BottomRight => Cursor::SouthEastResize,
        ResizeEdge::Bottom => Cursor::SouthResize,
        ResizeEdge::BottomLeft => Cursor::SouthWestResize,
        ResizeEdge::Left => Cursor::WestResize,
        _ => Cursor::NorthWestResize,
    }
}

fn positioner(display: &Display, placement: Placement) -> XdgPositioner {
    let shared = display.shared();
    let positioner = shared.globals.wm_base.create_positioner(&shared.handle, ());
    let (x, y, width, height) = placement.anchor;
    positioner.set_anchor_rect(x, y, width.max(1), height.max(1));
    let size = |side: u32| i32::try_from(side.max(1)).unwrap_or(i32::MAX);
    positioner.set_size(size(placement.size.0), size(placement.size.1));
    let (anchor, gravity, adjustment) = match placement.side {
        Side::Top => (
            positioner::Anchor::Top,
            positioner::Gravity::Top,
            ConstraintAdjustment::FlipY | ConstraintAdjustment::SlideX,
        ),
        Side::Bottom => (
            positioner::Anchor::Bottom,
            positioner::Gravity::Bottom,
            ConstraintAdjustment::FlipY | ConstraintAdjustment::SlideX,
        ),
        Side::Left => (
            positioner::Anchor::Left,
            positioner::Gravity::Left,
            ConstraintAdjustment::FlipX | ConstraintAdjustment::SlideY,
        ),
        Side::Right => (
            positioner::Anchor::Right,
            positioner::Gravity::Right,
            ConstraintAdjustment::FlipX | ConstraintAdjustment::SlideY,
        ),
    };
    let (anchor, gravity) = aligned(anchor, gravity, placement.align);
    positioner.set_anchor(anchor);
    positioner.set_gravity(gravity);
    positioner.set_offset(placement.offset.0, placement.offset.1);
    positioner.set_constraint_adjustment(adjustment);
    positioner
}

fn aligned(
    anchor: positioner::Anchor,
    gravity: positioner::Gravity,
    align: Align,
) -> (positioner::Anchor, positioner::Gravity) {
    use positioner::{Anchor as A, Gravity as G};
    match (anchor, align) {
        (A::Top, Align::Start) => (A::TopLeft, G::TopRight),
        (A::Top, Align::End) => (A::TopRight, G::TopLeft),
        (A::Bottom, Align::Start) => (A::BottomLeft, G::BottomRight),
        (A::Bottom, Align::End) => (A::BottomRight, G::BottomLeft),
        (A::Left, Align::Start) => (A::TopLeft, G::BottomLeft),
        (A::Left, Align::End) => (A::BottomLeft, G::TopLeft),
        (A::Right, Align::Start) => (A::TopRight, G::BottomRight),
        (A::Right, Align::End) => (A::BottomRight, G::TopRight),
        // The middle, or a corner already.
        _ => (anchor, gravity),
    }
}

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

impl Dispatch<XdgPopup, Shared> for Heard {
    fn event(
        heard: &mut Self,
        _: &XdgPopup,
        event: xdg_popup::Event,
        told: &Shared,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let mut told = told.lock().unwrap_or_else(PoisonError::into_inner);
        match event {
            xdg_popup::Event::Configure {
                x,
                y,
                width,
                height,
            } => {
                let side = |side: i32| u32::try_from(side).unwrap_or(0);
                told.size = Some((side(width), side(height)));
                told.placed = Some((x, y, width, height));
            }
            xdg_popup::Event::PopupDone => told.closed = true,
            _ => return,
        }
        heard.changed = true;
    }
}

impl Dispatch<ZwpKeyboardShortcutsInhibitorV1, Shared> for Heard {
    fn event(
        heard: &mut Self,
        _: &ZwpKeyboardShortcutsInhibitorV1,
        event: zwp_keyboard_shortcuts_inhibitor_v1::Event,
        told: &Shared,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let mut told = told.lock().unwrap_or_else(PoisonError::into_inner);
        match event {
            zwp_keyboard_shortcuts_inhibitor_v1::Event::Active => told.keeps_shortcuts = true,
            zwp_keyboard_shortcuts_inhibitor_v1::Event::Inactive => {
                if std::mem::take(&mut told.keeps_shortcuts) {
                    told.shortcuts_taken_back = Some(heard.keys.modifiers());
                }
            }
            _ => return,
        }
        heard.changed = true;
    }
}

impl Dispatch<XdgToplevel, Shared> for Heard {
    fn event(
        heard: &mut Self,
        _: &XdgToplevel,
        event: xdg_toplevel::Event,
        told: &Shared,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let mut told = told.lock().unwrap_or_else(PoisonError::into_inner);
        match event {
            xdg_toplevel::Event::Configure {
                width,
                height,
                states,
            } => {
                let side = |side: i32| u32::try_from(side).unwrap_or(0);
                told.size = Some((side(width), side(height)));
                let mut state = WindowState {
                    no_maximize: told.no_maximize,
                    ..WindowState::default()
                };
                told.tiled = false;
                told.suspended = false;
                for named in states
                    .chunks_exact(4)
                    .filter_map(|bytes| bytes.try_into().ok())
                    .map(u32::from_ne_bytes)
                    .filter_map(|named| xdg_toplevel::State::try_from(named).ok())
                {
                    match named {
                        xdg_toplevel::State::Activated => state.active = true,
                        xdg_toplevel::State::Maximized => state.maximized = true,
                        xdg_toplevel::State::Fullscreen => state.fullscreen = true,
                        xdg_toplevel::State::TiledLeft
                        | xdg_toplevel::State::TiledRight
                        | xdg_toplevel::State::TiledTop
                        | xdg_toplevel::State::TiledBottom => told.tiled = true,
                        xdg_toplevel::State::Suspended => told.suspended = true,
                        _ => {}
                    }
                }
                told.window = Some(state);
            }
            xdg_toplevel::Event::WmCapabilities { capabilities } => {
                let maximize = u32::from(xdg_toplevel::WmCapabilities::Maximize);
                told.no_maximize = !capabilities
                    .chunks_exact(4)
                    .filter_map(|bytes| bytes.try_into().ok())
                    .any(|bytes| u32::from_ne_bytes(bytes) == maximize);
            }
            xdg_toplevel::Event::Close => told.close_asked = true,
            _ => return,
        }
        heard.changed = true;
    }
}

impl Dispatch<ZxdgImportedV2, Shared> for Heard {
    fn event(
        heard: &mut Self,
        _: &ZxdgImportedV2,
        event: zxdg_imported_v2::Event,
        told: &Shared,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zxdg_imported_v2::Event::Destroyed = event {
            told.lock().unwrap_or_else(PoisonError::into_inner).orphaned = true;
            heard.changed = true;
        }
    }
}

wayland_client::delegate_noop!(Heard: ignore XdgDialogV1);
wayland_client::delegate_noop!(Heard: ignore XdgPositioner);
wayland_client::delegate_noop!(Heard: ignore WlRegion);

impl Dispatch<ZwlrLayerSurfaceV1, Shared> for Heard {
    fn event(
        heard: &mut Self,
        _: &ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        told: &Shared,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let mut told = told.lock().unwrap_or_else(PoisonError::into_inner);
        match event {
            zwlr_layer_surface_v1::Event::Configure {
                serial,
                width,
                height,
            } => {
                told.configure = Some(serial);
                told.size = Some((width, height));
            }
            zwlr_layer_surface_v1::Event::Closed => told.closed = true,
            _ => return,
        }
        heard.changed = true;
    }
}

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

impl Dispatch<MeridianCanvasCopyV1, CopyTold> for Heard {
    fn event(
        heard: &mut Self,
        _: &MeridianCanvasCopyV1,
        event: meridian_canvas_copy_v1::Event,
        told: &CopyTold,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let copied = match event {
            meridian_canvas_copy_v1::Event::Done => Ok(()),
            meridian_canvas_copy_v1::Event::Failed { reason } => Err(CopyError::Refused(reason)),
            _ => return,
        };
        *told.lock().unwrap_or_else(PoisonError::into_inner) = Some(copied);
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
