//! The connection to Meridian, read on the thread's loop as its events
//! come.

#[cfg(feature = "own-drawing")]
use std::time::{Duration, Instant};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    fmt,
    fs::File,
    os::unix::{fs::FileExt, net::UnixStream},
    path::PathBuf,
    rc::{Rc, Weak},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    task::Poll,
};

use meridian_canvas::{FontId, ImageId};
use meridian_text::{FontData, Typesetter};
use rustix::event::{PollFd, PollFlags, Timespec};
use wayland_client::{
    Connection, Dispatch, DispatchError, EventQueue, Proxy, QueueHandle,
    backend::{ObjectId, WaylandError},
    globals::{GlobalList, GlobalListContents, registry_queue_init},
    protocol::{
        wl_callback::{self, WlCallback},
        wl_compositor::WlCompositor,
        wl_output::WlOutput,
        wl_registry::{self, WlRegistry},
        wl_seat::WlSeat,
        wl_shm::WlShm,
        wl_surface::WlSurface,
    },
};
use wayland_protocols::{
    ext::session_lock::v1::client::ext_session_lock_manager_v1::ExtSessionLockManagerV1,
    wp::cursor_shape::v1::client::{
        wp_cursor_shape_device_v1::WpCursorShapeDeviceV1,
        wp_cursor_shape_manager_v1::WpCursorShapeManagerV1,
    },
    wp::input_timestamps::zv1::client::zwp_input_timestamps_manager_v1::ZwpInputTimestampsManagerV1,
    wp::keyboard_shortcuts_inhibit::zv1::client::zwp_keyboard_shortcuts_inhibit_manager_v1::ZwpKeyboardShortcutsInhibitManagerV1,
    wp::linux_dmabuf::zv1::client::{
        zwp_linux_dmabuf_feedback_v1::{self, ZwpLinuxDmabufFeedbackV1},
        zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
    },
    wp::pointer_gestures::zv1::client::zwp_pointer_gestures_v1::ZwpPointerGesturesV1,
    wp::text_input::zv3::client::zwp_text_input_manager_v3::ZwpTextInputManagerV3,
    xdg::{
        activation::v1::client::xdg_activation_v1::XdgActivationV1,
        dialog::v1::client::xdg_wm_dialog_v1::XdgWmDialogV1,
        foreign::zv2::client::{
            zxdg_exporter_v2::ZxdgExporterV2, zxdg_importer_v2::ZxdgImporterV2,
        },
        shell::client::xdg_wm_base::{self, XdgWmBase},
        system_bell::v1::client::xdg_system_bell_v1::XdgSystemBellV1,
        toplevel_drag::v1::client::{
            xdg_toplevel_drag_manager_v1::XdgToplevelDragManagerV1,
            xdg_toplevel_drag_v1::XdgToplevelDragV1,
        },
        toplevel_tag::v1::client::xdg_toplevel_tag_manager_v1::XdgToplevelTagManagerV1,
    },
};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::ZwlrLayerShellV1;

#[cfg(feature = "own-drawing")]
use crate::drawing::{self, OwnDrawing};
use crate::{
    carry::Taking,
    clipboard::Clipboard,
    draw,
    error::ArcError,
    lock,
    outputs::{Output, Outputs},
    picture::Pictures,
    protocol::{
        haptics::meridian_haptics_v1::MeridianHapticsV1,
        meridian_canvas_font_v1::{self, MeridianCanvasFontV1},
        meridian_canvas_manager_v1::{self, MeridianCanvasManagerV1},
        meridian_canvas_timeline_v1::MeridianCanvasTimelineV1,
        meridian_canvas_v1::MeridianCanvasV1,
    },
    seat,
};

/// Hardware-preferred dmabuf formats and target device for a tranche.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct DmabufTranche {
    pub target_device: u64,
    pub formats: Vec<(u32, u64)>,
    pub scanout: bool,
}

/// Default dmabuf feedback advertised by the compositor.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct DmabufFeedback {
    pub main_device: u64,
    pub tranches: Vec<DmabufTranche>,
}

/// Shared Vulkan device used by the toolkit when drawing canvases itself.
#[cfg(feature = "own-drawing")]
#[derive(Clone)]
pub struct SharedVulkan {
    device: Arc<meridian_vulkan::Device>,
}

#[cfg(feature = "own-drawing")]
impl fmt::Debug for SharedVulkan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SharedVulkan").finish_non_exhaustive()
    }
}

#[cfg(feature = "own-drawing")]
impl SharedVulkan {
    /// Returns the shared Vulkan logical device used for in-process drawing.
    pub fn device(&self) -> &Arc<meridian_vulkan::Device> {
        &self.device
    }
}

/// Why there is no connection to Meridian.
#[derive(Debug, Clone, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("cannot reach the compositor: {0}")]
    Connect(#[source] ArcError),
    #[error("cannot list the compositor's globals: {0}")]
    Globals(#[source] ArcError),
    #[error("the compositor has no {0}")]
    Missing(&'static str),
    #[error("the compositor did not answer: {0}")]
    Unanswered(#[source] ArcError),
    #[error("cannot draw: {0}")]
    Drawing(#[source] ArcError),
}

/// A connection to Meridian. Its events are read on the thread's loop,
/// which has to run for anything to show.
#[derive(Clone)]
pub struct Display(pub(crate) Rc<Shared>);

impl fmt::Debug for Display {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Display")
            .field("lost", &self.0.lost.get())
            .field("draws_itself", &self.draws_itself())
            .finish()
    }
}

pub(crate) struct Shared {
    pub(crate) connection: Connection,
    queue: RefCell<EventQueue<Heard>>,
    pub(crate) heard: RefCell<Heard>,
    pub(crate) handle: QueueHandle<Heard>,
    pub(crate) globals: Globals,
    pub(crate) fonts: RefCell<Fonts>,
    pub(crate) pictures: RefCell<Pictures>,
    pub(crate) locks: RefCell<Vec<Weak<lock::Held>>>,
    changed: RefCell<Vec<Box<dyn Fn()>>>,
    outputs_changed: RefCell<Vec<OutputsChanged>>,
    caps_lock_changed: RefCell<Vec<CapsLockChanged>>,
    touchscreen_changed: RefCell<Vec<TouchscreenChanged>>,
    pub(crate) motor_changed: RefCell<Vec<MotorChanged>>,
    clipboard_files_lost: RefCell<Vec<Box<dyn Fn()>>>,
    lost: Cell<bool>,
    lost_told: RefCell<Vec<Box<dyn Fn()>>>,
    repeat: RefCell<Option<meridian_loop::Source>>,
    #[cfg(feature = "own-drawing")]
    resting: RefCell<Option<meridian_loop::Source>>,
    reading: RefCell<Option<meridian_loop::Source>>,
    canvases: RefCell<HashMap<ObjectId, (WlSurface, MeridianCanvasV1)>>,
    dmabuf_feedback: RefCell<Option<DmabufFeedback>>,
}

pub(crate) struct Globals {
    pub(crate) compositor: WlCompositor,
    pub(crate) layer_shell: Option<ZwlrLayerShellV1>,
    pub(crate) wm_base: XdgWmBase,
    pub(crate) canvases: Canvases,
}

#[derive(Clone)]
pub(crate) enum Canvases {
    Compositor(MeridianCanvasManagerV1),
    #[cfg(feature = "own-drawing")]
    Own(Rc<OwnDrawing>),
}

pub(crate) struct Fonts {
    canvases: Canvases,
    handle: QueueHandle<Heard>,
    made: HashMap<(u64, u32), Vec<Variation>>,
    count: u32,
}

type Variation = (Vec<i16>, MadeFont);

type MadeFont = (FontId, Option<MeridianCanvasFontV1>);

impl draw::Fonts for Fonts {
    fn font(
        &mut self,
        typesetter: &mut Typesetter,
        font: &FontData,
        coords: &[i16],
    ) -> Option<FontId> {
        let faces = self.made.entry((font.data.id(), font.index)).or_default();
        if let Some((_, (id, _))) = faces.iter().find(|(made, _)| made == coords) {
            return Some(*id);
        }
        let id = FontId(self.count);
        let object = match &self.canvases {
            Canvases::Compositor(manager) => {
                let (path, index) = typesetter.source(font)?;
                let Some(name) = path.to_str() else {
                    tracing::warn!("cannot name {} to the compositor", path.display());
                    return None;
                };
                Some(
                    manager.create_font(
                        id.0,
                        name.to_owned(),
                        index,
                        coords
                            .iter()
                            .flat_map(|coord| coord.to_ne_bytes())
                            .collect(),
                        &self.handle,
                        path,
                    ),
                )
            }
            #[cfg(feature = "own-drawing")]
            Canvases::Own(drawing) => {
                if !drawing.font(id, font, coords) {
                    return None;
                }
                None
            }
        };
        self.count += 1;
        faces.push((coords.to_owned(), (id, object)));
        Some(id)
    }
}

type OutputsChanged = Box<dyn Fn(&[Output])>;
type CapsLockChanged = Box<dyn Fn(bool)>;
type TouchscreenChanged = Box<dyn Fn(bool)>;
type MotorChanged = Box<dyn Fn(bool)>;

#[derive(Default)]
pub(crate) struct Heard {
    pub(crate) changed: bool,
    pub(crate) outputs_changed: bool,
    pub(crate) caps_lock_changed: bool,
    pub(crate) touchscreen_changed: bool,
    pub(crate) motor_changed: bool,
    pub(crate) clipboard_files_lost: bool,
    pub(crate) touchscreens: HashSet<ObjectId>,
    pub(crate) pointers: HashSet<ObjectId>,
    pub(crate) compositor_touch: Option<bool>,
    pub(crate) outputs: Outputs,
    pub(crate) pressed: Option<(WlSeat, u32)>,
    pub(crate) grab_serial: Option<(WlSeat, u32)>,
    pub(crate) menus: Vec<WlSurface>,
    pub(crate) seats: Vec<WlSeat>,
    pub(crate) keys: seat::Keys,
    text_inputs: Option<ZwpTextInputManagerV3>,
    pub(crate) clipboard: Clipboard,
    pub(crate) taking: Taking,
    pub(crate) session_lock: Option<ExtSessionLockManagerV1>,
    pub(crate) cursor_shapes: Option<WpCursorShapeManagerV1>,
    pub(crate) input_timestamps: Option<ZwpInputTimestampsManagerV1>,
    pub(crate) pointer_gestures: Option<ZwpPointerGesturesV1>,
    pub(crate) activation: Option<XdgActivationV1>,
    pub(crate) system_bell: Option<XdgSystemBellV1>,
    pub(crate) importer: Option<ZxdgImporterV2>,
    pub(crate) dialogs: Option<XdgWmDialogV1>,
    pub(crate) toplevel_drags: Option<XdgToplevelDragManagerV1>,
    pub(crate) toplevel_tags: Option<XdgToplevelTagManagerV1>,
    pub(crate) exporter: Option<ZxdgExporterV2>,
    pub(crate) shortcuts_inhibit: Option<ZwpKeyboardShortcutsInhibitManagerV1>,
    pub(crate) haptics: Option<MeridianHapticsV1>,
    pub(crate) motor: bool,
    pub(crate) pictured: Vec<(ImageId, Option<(u32, u32)>)>,
    main_device: Option<u64>,
    format_table: Vec<(u32, u64)>,
    offered: Vec<(u32, u64)>,
    tranches: Vec<DmabufTranche>,
    tranche_target: Option<u64>,
    tranche_formats: Vec<(u32, u64)>,
    tranche_scanout: bool,
}

impl Display {
    /// Connects to the compositor `WAYLAND_DISPLAY` names.
    ///
    /// # Errors
    /// When there is none, or it lacks a global the toolkit needs.
    pub fn connect() -> Result<Self, Error> {
        Self::on(
            Connection::connect_to_env().map_err(|error| Error::Connect(ArcError::new(error)))?,
        )
    }

    /// Talks to the compositor over `stream`.
    ///
    /// # Errors
    /// When it lacks a global the toolkit needs.
    pub fn from_socket(stream: UnixStream) -> Result<Self, Error> {
        Self::on(
            Connection::from_socket(stream)
                .map_err(|error| Error::Connect(ArcError::new(error)))?,
        )
    }

    fn on(connection: Connection) -> Result<Self, Error> {
        #[cfg_attr(
            not(feature = "own-drawing"),
            expect(unused_mut, reason = "mut needed only by own_drawing")
        )]
        let (globals, mut queue) = registry_queue_init::<Heard>(&connection)
            .map_err(|error| Error::Globals(ArcError::new(error)))?;
        let handle = queue.handle();
        let compositor = globals
            .bind(&handle, 4..=6, ())
            .map_err(|_| Error::Missing("wl_compositor (v4..=6)"))?;
        let layer_shell = globals.bind(&handle, 1..=4, ()).ok();
        let wm_base = globals
            .bind(&handle, 3..=7, ())
            .map_err(|_| Error::Missing("xdg_wm_base (v3..=7)"))?;
        let manager: Option<MeridianCanvasManagerV1> = globals.bind(&handle, 1..=12, ()).ok();
        let shm: Option<WlShm> = globals.bind(&handle, 1..=1, ()).ok();
        let dmabuf: Option<ZwpLinuxDmabufV1> = globals.bind(&handle, 3..=5, ()).ok();
        #[cfg_attr(
            not(feature = "own-drawing"),
            expect(unused_mut, reason = "mut needed only by own_drawing")
        )]
        let mut heard = bind_heard(&globals, &handle);
        let compositor_feedback = manager.as_ref().and_then(|_| {
            dmabuf
                .as_ref()
                .filter(|dmabuf| dmabuf.version() >= 4)
                .map(|dmabuf| dmabuf.get_default_feedback(&handle, ()))
        });
        let canvases = if let Some(manager) = manager {
            Canvases::Compositor(manager)
        } else {
            #[cfg(feature = "own-drawing")]
            {
                Canvases::Own(Rc::new(own_drawing(
                    &globals,
                    &compositor,
                    &mut queue,
                    &mut heard,
                    dmabuf.as_ref(),
                    shm.as_ref(),
                )?))
            }
            #[cfg(not(feature = "own-drawing"))]
            {
                return Err(Error::Missing(
                    "meridian_canvas_manager_v1 (enable the own-drawing feature to draw on other compositors)",
                ));
            }
        };
        let bound = Globals {
            compositor,
            layer_shell,
            wm_base,
            canvases,
        };
        let fonts = Fonts {
            canvases: bound.canvases.clone(),
            handle: handle.clone(),
            made: HashMap::new(),
            count: 0,
        };
        let display = Self(Rc::new_cyclic(|shared| Shared {
            pictures: RefCell::new(Pictures::new(
                bound.canvases.clone(),
                (shm, dmabuf),
                handle.clone(),
                shared.clone(),
            )),
            connection,
            queue: RefCell::new(queue),
            heard: RefCell::new(heard),
            handle,
            globals: bound,
            fonts: RefCell::new(fonts),
            locks: RefCell::default(),
            changed: RefCell::default(),
            outputs_changed: RefCell::default(),
            caps_lock_changed: RefCell::default(),
            touchscreen_changed: RefCell::default(),
            clipboard_files_lost: RefCell::default(),
            motor_changed: RefCell::default(),
            lost: Cell::new(false),
            lost_told: RefCell::default(),
            repeat: RefCell::default(),
            #[cfg(feature = "own-drawing")]
            resting: RefCell::default(),
            reading: RefCell::default(),
            canvases: RefCell::default(),
            dmabuf_feedback: RefCell::default(),
        }));
        display.finish_init(compositor_feedback);
        Ok(display)
    }

    fn finish_init(&self, compositor_feedback: Option<ZwpLinuxDmabufFeedbackV1>) {
        #[cfg(feature = "own-drawing")]
        if let Canvases::Own(drawing) = &self.0.globals.canvases {
            let weak = Rc::downgrade(&self.0);
            drawing.wake_on_icons(move || {
                if let Some(shared) = weak.upgrade() {
                    if let Canvases::Own(drawing) = &shared.globals.canvases {
                        drawing.all_due();
                    }
                    Self(shared).tell();
                }
            });
        }
        // The outputs' names and sizes, before anything is put on them.
        self.roundtrip();
        if let Some(feedback) = compositor_feedback {
            feedback.destroy();
        }
        {
            let heard = self.0.heard.borrow();
            if let Some(main_device) = heard.main_device {
                self.0.dmabuf_feedback.replace(Some(DmabufFeedback {
                    main_device,
                    tranches: heard.tranches.clone(),
                }));
            }
        }
        self.read_as_events_come();
    }

    pub(crate) fn shared(&self) -> &Shared {
        &self.0
    }

    pub(crate) fn compositor_touch(&self) -> Option<bool> {
        self.0.heard.borrow().compositor_touch
    }

    pub(crate) fn initial_touch(&self) -> bool {
        self.0.heard.borrow().initial_touch()
    }

    #[cfg_attr(
        not(feature = "own-drawing"),
        expect(
            clippy::unused_self,
            reason = "inspects self when own-drawing is enabled"
        )
    )]
    pub(crate) fn draws_itself(&self) -> bool {
        #[cfg(feature = "own-drawing")]
        {
            matches!(self.0.globals.canvases, Canvases::Own(_))
        }
        #[cfg(not(feature = "own-drawing"))]
        {
            false
        }
    }

    /// Default dmabuf feedback advertised by the compositor, when available.
    pub fn dmabuf_feedback(&self) -> Option<DmabufFeedback> {
        self.0.dmabuf_feedback.borrow().clone()
    }

    /// Shared Vulkan device when the toolkit draws canvases itself; `None`
    /// when the compositor draws them.
    #[cfg(feature = "own-drawing")]
    pub fn shared_vulkan(&self) -> Option<SharedVulkan> {
        match &self.0.globals.canvases {
            Canvases::Own(drawing) => Some(SharedVulkan {
                device: drawing.device(),
            }),
            Canvases::Compositor(_) => None,
        }
    }

    pub(crate) fn register_canvas(&self, surface: &WlSurface, canvas: &MeridianCanvasV1) {
        self.0
            .canvases
            .borrow_mut()
            .insert(surface.id(), (surface.clone(), canvas.clone()));
    }

    pub(crate) fn unregister_canvas(&self, surface: &WlSurface) {
        self.0.canvases.borrow_mut().remove(&surface.id());
    }

    pub(crate) fn canvas_for(&self, id: &ObjectId) -> Option<(WlSurface, MeridianCanvasV1)> {
        self.0.canvases.borrow().get(id).cloned()
    }

    pub(crate) fn single_canvas(&self) -> Option<(WlSurface, MeridianCanvasV1)> {
        let canvases = self.0.canvases.borrow();
        (canvases.len() == 1)
            .then(|| canvases.values().next().cloned())
            .flatten()
    }

    #[cfg_attr(
        not(feature = "own-drawing"),
        expect(clippy::unused_self, reason = "uses self when own-drawing is enabled")
    )]
    pub(crate) fn follow_rendering(
        &self,
        #[cfg_attr(
            not(feature = "own-drawing"),
            expect(
                unused_variables,
                reason = "only own-drawing uses local rendering look"
            )
        )]
        rendering: &meridian_style::Rendering,
        #[cfg_attr(
            not(feature = "own-drawing"),
            expect(
                unused_variables,
                reason = "only own-drawing uses local rendering look"
            )
        )]
        glass: [f32; 4],
        #[cfg_attr(
            not(feature = "own-drawing"),
            expect(
                unused_variables,
                reason = "only own-drawing uses local rendering look"
            )
        )]
        choices: &meridian_style::Choices,
    ) {
        #[cfg(feature = "own-drawing")]
        if let Canvases::Own(drawing) = &self.0.globals.canvases
            && drawing.set_look(drawing::Look::of(rendering, glass, choices))
        {
            self.redraw_own(drawing);
        }
    }

    /// Calls `changed` each time events come that change what a surface
    /// was told, its size among them.
    pub fn on_change(&self, changed: impl Fn() + 'static) {
        self.0.changed.borrow_mut().push(Box::new(changed));
    }

    /// The displays Meridian has, as far as it has told.
    pub fn outputs(&self) -> Vec<Output> {
        self.0.heard.borrow().outputs.listed()
    }

    /// Calls `changed` with the outputs each time one comes, goes or
    /// changes.
    pub fn on_outputs(&self, changed: impl Fn(&[Output]) + 'static) {
        self.0.outputs_changed.borrow_mut().push(Box::new(changed));
    }

    /// Whether Caps Lock is on, as far as the seat told while a surface of
    /// the toolkit had the keyboard.
    pub fn caps_lock(&self) -> bool {
        self.0.heard.borrow().keys.caps_lock
    }

    /// Calls `changed` with whether Caps Lock is on each time it is turned
    /// on or off.
    pub fn on_caps_lock(&self, changed: impl Fn(bool) + 'static) {
        self.0
            .caps_lock_changed
            .borrow_mut()
            .push(Box::new(changed));
    }

    /// Calls `lost` each time the files this program last put on the
    /// clipboard leave it, as another program's copy takes their place.
    pub fn on_clipboard_files_lost(&self, lost: impl Fn() + 'static) {
        self.0
            .clipboard_files_lost
            .borrow_mut()
            .push(Box::new(lost));
    }

    /// Whether a seat has a touchscreen.
    pub fn touchscreen(&self) -> bool {
        !self.0.heard.borrow().touchscreens.is_empty()
    }

    /// Calls `changed` with whether there is a touchscreen each time the
    /// first comes or the last goes.
    pub fn on_touchscreen(&self, changed: impl Fn(bool) + 'static) {
        self.0
            .touchscreen_changed
            .borrow_mut()
            .push(Box::new(changed));
    }

    pub(crate) fn pressed(&self) -> Option<(WlSeat, u32)> {
        self.0.heard.borrow().pressed.clone()
    }

    pub(crate) fn last_input(&self) -> Option<(WlSeat, u32)> {
        let heard = self.0.heard.borrow();
        match (heard.pressed.clone(), heard.keys.serial) {
            // Serials wrap: the later of two is less than half the range on.
            (Some((seat, pressed)), Some(key)) => {
                let later = if key.wrapping_sub(pressed).cast_signed() > 0 {
                    key
                } else {
                    pressed
                };
                Some((seat, later))
            }
            (Some(pressed), None) => Some(pressed),
            (None, Some(key)) => heard.seats.first().map(|seat| (seat.clone(), key)),
            (None, None) => None,
        }
    }

    pub(crate) fn popup_grab(&self) -> Option<(WlSeat, u32)> {
        self.0.heard.borrow().grab_serial.clone()
    }

    /// The output named `name`, to put a surface on.
    pub fn output(&self, name: &str) -> Option<WlOutput> {
        self.0.heard.borrow().outputs.named(name)
    }

    /// The name of `output`, once the compositor told it.
    pub fn output_name(&self, output: &WlOutput) -> Option<String> {
        self.0.heard.borrow().outputs.name_of(output)
    }

    /// The current metadata of `output`, once the compositor told it.
    pub fn output_info(&self, output: &WlOutput) -> Option<Output> {
        self.0.heard.borrow().outputs.output_of(output)
    }

    /// The connection, for a program to bind what else it needs of the
    /// compositor on it, on a queue of its own.
    pub fn connection(&self) -> &Connection {
        &self.0.connection
    }

    /// The first seat, while there is one.
    pub fn seat(&self) -> Option<WlSeat> {
        self.0.heard.borrow().seats.first().cloned()
    }

    /// Calls `lost` once the compositor is gone, for a program that runs
    /// the main context itself to end.
    pub fn on_lost(&self, lost: impl Fn() + 'static) {
        self.0.lost_told.borrow_mut().push(Box::new(lost));
    }

    pub(crate) fn show_cursors(&self) {
        let seats = self.0.heard.borrow().seats.clone();
        for seat in &seats {
            seat::show_cursor(seat);
        }
        self.flush();
    }

    /// Rings the compositor's system bell for `surface` (or without a surface).
    pub fn ring_bell(&self, surface: Option<&WlSurface>) {
        let bell = self.0.heard.borrow().system_bell.clone();
        if let Some(bell) = bell {
            bell.ring(surface);
            self.flush();
        }
    }

    /// Sends what was asked for.
    pub fn flush(&self) {
        if self.0.lost.get() {
            return;
        }
        if let Err(error) = self.0.connection.flush() {
            tracing::warn!("cannot reach the compositor: {error}");
            if connection_lost(&error) {
                self.lose();
            }
        }
    }

    fn lose(&self) {
        if self.0.lost.replace(true) {
            return;
        }
        tracing::error!("lost the compositor");
        self.0.reading.take();
        tell_each(&self.0.lost_told, |lost| lost());
    }

    /// Runs the thread's loop for as long as the compositor is there.
    pub fn run(&self, running: &mut meridian_loop::Loop) {
        while !self.0.lost.get() {
            if let Err(error) = running.turn(None) {
                tracing::error!("the loop stopped: {error}");
                return;
            }
        }
    }

    pub(crate) fn dispatch_until(&self, done: impl Fn(&Heard) -> bool) -> bool {
        if self.0.lost.get() {
            return false;
        }
        let result = {
            let mut heard = self.0.heard.borrow_mut();
            let mut queue = self.0.queue.borrow_mut();
            dispatch_until(&self.0.connection, &mut queue, &mut heard, done)
        };
        if let Err(error) = result {
            tracing::warn!("cannot take the compositor's events: {error}");
            if matches!(&error, DispatchError::Backend(backend) if connection_lost(backend)) {
                self.lose();
            }
            return false;
        }
        self.tell();
        true
    }

    /// Waits for the compositor to answer all asked so far, taking its
    /// events on the way.
    pub fn roundtrip(&self) {
        if self.0.lost.get() {
            return;
        }
        let answered = Arc::new(AtomicBool::new(false));
        self.0
            .connection
            .display()
            .sync(&self.0.handle, Arc::clone(&answered));
        if !self.dispatch_until(|_| answered.load(Ordering::Relaxed)) {
            tracing::warn!("the compositor did not answer");
        }
    }

    fn read_as_events_come(&self) {
        let fd = match self.0.connection.backend().poll_fd().try_clone_to_owned() {
            Ok(fd) => fd,
            Err(error) => {
                tracing::error!("cannot wait for the compositor: {error}");
                return;
            }
        };
        let weak = Rc::downgrade(&self.0);
        let reading = meridian_loop::readable(fd, move || {
            let Some(shared) = weak.upgrade() else {
                return false;
            };
            if shared.lost.get() {
                return false;
            }
            let display = Self(shared);
            if hung_up(&display.0.connection) {
                display.lose();
                return false;
            }
            display.read();
            if display.0.lost.get() {
                return false;
            }
            // Taken at once, before the loop's idle callbacks run: a
            // component drawing now draws with what was read.
            display.take_events();
            !display.0.lost.get()
        });
        match reading {
            Ok(reading) => {
                self.0.reading.replace(Some(reading));
            }
            Err(error) => tracing::error!("cannot wait for the compositor: {error}"),
        }
        let weak = Rc::downgrade(&self.0);
        meridian_loop::spawn(std::future::poll_fn(move |context| {
            let Some(shared) = weak.upgrade() else {
                return Poll::Ready(());
            };
            let polled = {
                let mut heard = shared.heard.borrow_mut();
                shared
                    .queue
                    .borrow_mut()
                    .poll_dispatch_pending(context, &mut heard)
            };
            Self(shared).answer_events();
            if let Poll::Ready(Err(error)) = polled {
                tracing::warn!("cannot take the compositor's events: {error}");
                return Poll::Ready(());
            }
            Poll::Pending
        }));
    }

    fn take_events(&self) {
        let taken = {
            let mut heard = self.0.heard.borrow_mut();
            self.0.queue.borrow_mut().dispatch_pending(&mut heard)
        };
        if let Err(error) = taken {
            tracing::warn!("cannot take the compositor's events: {error}");
        }
        self.answer_events();
    }

    fn answer_events(&self) {
        self.flush();
        self.repeat();
        self.tell();
    }

    fn read(&self) {
        let connection = &self.0.connection;
        let read = match connection.prepare_read() {
            // Another reader sharing the connection may have read what woke
            // this up before it got ready: reading then waits for more to
            // come, which an idle compositor never sends. Once ready, what
            // is there stays until this reads along.
            Some(guard) => {
                let fd = guard.connection_fd();
                let mut fds = [PollFd::new(&fd, PollFlags::IN)];
                if rustix::event::poll(&mut fds, Some(&Timespec::default()))
                    .is_ok_and(|ready| ready > 0)
                {
                    guard.read().map(drop)
                } else {
                    Ok(())
                }
            }
            None => connection.backend().dispatch_inner_queue().map(drop),
        };
        if let Err(error) = read
            && !matches!(&error, WaylandError::Io(io)
                if io.kind() == std::io::ErrorKind::WouldBlock)
        {
            tracing::warn!("cannot read from the compositor: {error}");
            if connection_lost(&error) {
                self.lose();
            }
        }
    }

    fn repeat(&self) {
        let repeating = {
            let mut heard = self.0.heard.borrow_mut();
            if !std::mem::take(&mut heard.keys.rearm) {
                return;
            }
            heard.keys.repeating.clone()
        };
        self.0.repeat.take();
        let Some(repeating) = repeating else {
            return;
        };
        let weak = Rc::downgrade(&self.0);
        let delay = repeating.delay;
        let source = meridian_loop::after(delay, move || {
            if let Some(shared) = weak.upgrade() {
                Self(shared).repeat_again(&repeating);
            }
        });
        self.0.repeat.replace(Some(source));
    }

    fn repeat_again(&self, repeating: &seat::Repeating) {
        let weak = Rc::downgrade(&self.0);
        let held = repeating.clone();
        let source = meridian_loop::every(repeating.every, move || {
            if let Some(shared) = weak.upgrade() {
                Self(shared).press_again(&held);
            }
        });
        // The delay's own source ends as it returns.
        self.0.repeat.replace(Some(source));
        self.press_again(repeating);
    }

    fn press_again(&self, repeating: &seat::Repeating) {
        seat::repeat(&mut self.0.heard.borrow_mut(), repeating);
        self.tell();
    }

    #[cfg_attr(
        not(feature = "own-drawing"),
        expect(clippy::unused_self, reason = "uses self when own-drawing is enabled")
    )]
    pub(crate) fn redraw_due(&self) {
        #[cfg(feature = "own-drawing")]
        if let Canvases::Own(drawing) = &self.0.globals.canvases {
            self.redraw_own(drawing);
        }
    }

    #[cfg(feature = "own-drawing")]
    fn redraw_own(&self, drawing: &OwnDrawing) {
        let settled = drawing.redraw(Instant::now());
        self.flush();
        if settled {
            self.0.heard.borrow_mut().changed = true;
        }
        self.wake_at_rest(drawing.rests_at());
    }

    #[cfg(feature = "own-drawing")]
    fn wake_at_rest(&self, at: Option<Instant>) {
        self.0.resting.take();
        let Some(at) = at else {
            return;
        };
        // Whole milliseconds, rounded up, so that it never wakes before.
        let wait = at.saturating_duration_since(Instant::now());
        let wait = Duration::from_millis(
            u64::try_from(wait.as_micros().div_ceil(1000)).unwrap_or(u64::MAX),
        );
        let weak = Rc::downgrade(&self.0);
        let source = meridian_loop::after(wait, move || {
            if let Some(shared) = weak.upgrade() {
                Self(shared).tell();
            }
        });
        self.0.resting.replace(Some(source));
    }

    pub(crate) fn tell(&self) {
        self.read_dropped();
        #[cfg(feature = "own-drawing")]
        if let Canvases::Own(drawing) = &self.0.globals.canvases {
            self.redraw_own(drawing);
        }
        self.hand_out_pictured();
        let locks: Vec<Rc<lock::Held>> = {
            let mut locks = self.0.locks.borrow_mut();
            locks.retain(|held| held.strong_count() > 0);
            locks.iter().filter_map(Weak::upgrade).collect()
        };
        for held in locks {
            held.tell();
        }
        let (changed, outputs, caps_lock, touchscreen, motor, files_lost) = {
            let mut heard = self.0.heard.borrow_mut();
            let files_lost = std::mem::take(&mut heard.clipboard_files_lost);
            let outputs = std::mem::take(&mut heard.outputs_changed);
            let caps_lock = std::mem::take(&mut heard.caps_lock_changed);
            let touchscreen = std::mem::take(&mut heard.touchscreen_changed);
            let motor = std::mem::take(&mut heard.motor_changed);
            (
                std::mem::take(&mut heard.changed),
                outputs.then(|| heard.outputs.listed()),
                caps_lock.then_some(heard.keys.caps_lock),
                touchscreen.then(|| !heard.touchscreens.is_empty()),
                motor.then_some(heard.motor),
                files_lost,
            )
        };
        if files_lost {
            tell_each(&self.0.clipboard_files_lost, |lost| lost());
        }
        if let Some(on) = caps_lock {
            tell_each(&self.0.caps_lock_changed, |changed| changed(on));
        }
        if let Some(there) = touchscreen {
            tell_each(&self.0.touchscreen_changed, |changed| changed(there));
        }
        if let Some(there) = motor {
            tell_each(&self.0.motor_changed, |changed| changed(there));
        }
        if let Some(outputs) = outputs {
            tell_each(&self.0.outputs_changed, |changed| changed(&outputs));
        }
        if changed {
            tell_each(&self.0.changed, |changed| changed());
        }
    }
}

/// Calls each of `listeners` through `tell`, the list taken out while it
/// is told so that a listener may add another; those added go after it.
fn tell_each<F: ?Sized>(listeners: &RefCell<Vec<Box<F>>>, tell: impl Fn(&F)) {
    let told = listeners.take();
    for listener in &told {
        tell(listener);
    }
    let mut listeners = listeners.borrow_mut();
    let added = std::mem::replace(&mut *listeners, told);
    listeners.extend(added);
}

fn hung_up(connection: &Connection) -> bool {
    let backend = connection.backend();
    let fd = backend.poll_fd();
    let mut fds = [PollFd::new(&fd, PollFlags::IN)];
    rustix::event::poll(&mut fds, Some(&Timespec::default())).is_ok_and(|ready| ready > 0)
        && fds[0].revents().intersects(PollFlags::HUP | PollFlags::ERR)
}

fn connection_lost(error: &WaylandError) -> bool {
    match error {
        WaylandError::Protocol(_) => true,
        WaylandError::Io(io) => matches!(
            io.kind(),
            std::io::ErrorKind::BrokenPipe
                | std::io::ErrorKind::ConnectionReset
                | std::io::ErrorKind::ConnectionAborted
                | std::io::ErrorKind::UnexpectedEof
                | std::io::ErrorKind::NotConnected
        ),
    }
}

fn bind_heard(globals: &GlobalList, handle: &QueueHandle<Heard>) -> Heard {
    let mut heard = Heard::with_globals(globals, handle);
    globals.contents().with_list(|listed| {
        for global in listed {
            if global.interface == WlSeat::interface().name {
                heard.bind_seat(globals.registry(), global.name, global.version, handle);
            } else if global.interface == WlOutput::interface().name {
                heard
                    .outputs
                    .bind(globals.registry(), global.name, global.version, handle);
            }
        }
    });
    heard
}

#[cfg(feature = "own-drawing")]
fn own_drawing(
    globals: &GlobalList,
    compositor: &WlCompositor,
    queue: &mut EventQueue<Heard>,
    heard: &mut Heard,
    dmabuf: Option<&ZwpLinuxDmabufV1>,
    shm: Option<&WlShm>,
) -> Result<OwnDrawing, Error> {
    let handle = queue.handle();
    let feedback = dmabuf
        .filter(|dmabuf| dmabuf.version() >= 4)
        .map(|dmabuf| dmabuf.get_default_feedback(&handle, ()));
    let bound = drawing::Bound {
        compositor: compositor.clone(),
        shm: shm.cloned(),
        dmabuf: dmabuf.cloned(),
        fractional: globals.bind(&handle, 1..=1, ()).ok(),
        viewporter: globals.bind(&handle, 1..=1, ()).ok(),
        effects: {
            let blurs = Arc::new(AtomicBool::new(false));
            globals
                .bind(&handle, 1..=1, Arc::clone(&blurs))
                .ok()
                .map(|manager| (manager, blurs))
        },
        syncobj: globals.bind(&handle, 1..=1, ()).ok(),
        presentation: {
            let clock = Arc::default();
            globals
                .bind(&handle, 1..=2, Arc::clone(&clock))
                .ok()
                .map(|presentation| (presentation, clock))
        },
    };
    // The device and what blurs, as the compositor tells them.
    queue
        .roundtrip(heard)
        .map_err(|error| Error::Unanswered(ArcError::new(error)))?;
    if let Some(feedback) = feedback {
        feedback.destroy();
    }
    let offered: Vec<u64> = heard
        .offered
        .iter()
        .filter(|(fourcc, _)| *fourcc == drm_fourcc::DrmFourcc::Argb8888 as u32)
        .map(|&(_, modifier)| modifier)
        .collect();
    OwnDrawing::open(heard.main_device, bound, &offered, handle)
        .map_err(|error| Error::Drawing(ArcError::new(error)))
}

impl Heard {
    pub(crate) fn initial_touch(&self) -> bool {
        self.compositor_touch
            .unwrap_or(!self.touchscreens.is_empty() && self.pointers.is_empty())
    }

    fn with_globals(globals: &GlobalList, handle: &QueueHandle<Self>) -> Self {
        let mut heard = Self::default();
        heard.outputs.manager = globals.bind(handle, 3..=3, ()).ok();
        heard.text_inputs = globals.bind(handle, 1..=2, ()).ok();
        heard.clipboard.manager = globals.bind(handle, 3..=3, ()).ok();
        heard.clipboard.primary_manager = globals.bind(handle, 1..=1, ()).ok();
        heard.session_lock = globals.bind(handle, 1..=1, ()).ok();
        heard.cursor_shapes = globals.bind(handle, 1..=1, ()).ok();
        heard.input_timestamps = globals.bind(handle, 1..=1, ()).ok();
        heard.pointer_gestures = globals.bind(handle, 1..=1, ()).ok();
        heard.activation = globals.bind(handle, 1..=1, ()).ok();
        heard.system_bell = globals.bind(handle, 1..=1, ()).ok();
        heard.importer = globals.bind(handle, 1..=1, ()).ok();
        heard.exporter = globals.bind(handle, 1..=1, ()).ok();
        heard.dialogs = globals.bind(handle, 1..=1, ()).ok();
        heard.toplevel_drags = globals.bind(handle, 1..=1, ()).ok();
        heard.toplevel_tags = globals.bind(handle, 1..=1, ()).ok();
        heard.shortcuts_inhibit = globals.bind(handle, 1..=1, ()).ok();
        heard.haptics = globals.bind(handle, 1..=1, ()).ok();
        heard
    }

    fn bind_seat(
        &mut self,
        registry: &WlRegistry,
        name: u32,
        version: u32,
        handle: &QueueHandle<Self>,
    ) {
        if version < *seat::VERSIONS.start() {
            return;
        }
        let seat = registry.bind::<WlSeat, _, _>(
            name,
            version.min(*seat::VERSIONS.end()),
            handle,
            Mutex::new(seat::Devices::for_global(name)),
        );
        if let Some(manager) = &self.text_inputs {
            seat::add_text_input(&seat, manager, handle);
        }
        self.clipboard.add_seat(&seat, handle);
        self.seats.push(seat);
    }

    fn remove_seat(&mut self, name: u32) {
        let Some(index) = self
            .seats
            .iter()
            .position(|seat| seat::global_name(seat) == Some(name))
        else {
            return;
        };
        let seat = self.seats.remove(index);
        self.clipboard.remove_seat(&seat.id());
        seat::release_seat(self, &seat);
        self.changed = true;
    }
}

/// Dispatches `queue` into `state` until `done`, waiting for the compositor
/// while there is nothing to dispatch.
///
/// Another thread reading the same connection can move events into the
/// queue between a look at it and a wait on the socket, and the wait would
/// then outlast them, for good while the compositor has nothing more to
/// say. So the queue is looked at again once a read is prepared: until
/// this read is done or let go of, no other completes.
pub(crate) fn dispatch_until<S>(
    connection: &Connection,
    queue: &mut EventQueue<S>,
    state: &mut S,
    done: impl Fn(&S) -> bool,
) -> Result<(), DispatchError> {
    loop {
        queue.dispatch_pending(state)?;
        if done(state) {
            return Ok(());
        }
        connection.flush()?;
        let Some(guard) = connection.prepare_read() else {
            continue;
        };
        if queue.dispatch_pending(state)? > 0 || done(state) {
            continue;
        }
        let fd = guard.connection_fd();
        let mut fds = [PollFd::new(&fd, PollFlags::IN)];
        match rustix::event::poll(&mut fds, None) {
            Ok(_) | Err(rustix::io::Errno::INTR) => {}
            Err(error) => return Err(WaylandError::Io(error.into()).into()),
        }
        match guard.read() {
            Ok(_) => {}
            Err(WaylandError::Io(error)) if error.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(error) => return Err(error.into()),
        }
    }
}

impl Dispatch<WlCallback, Arc<AtomicBool>> for Heard {
    fn event(
        _: &mut Self,
        _: &WlCallback,
        event: wl_callback::Event,
        answered: &Arc<AtomicBool>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event {
            answered.store(true, Ordering::Relaxed);
        }
    }
}

impl Dispatch<WlCallback, (Arc<crate::surface::Seen>, u64)> for Heard {
    fn event(
        heard: &mut Self,
        _: &WlCallback,
        event: wl_callback::Event,
        (seen, generation): &(Arc<crate::surface::Seen>, u64),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event
            && seen.told_shown(*generation)
        {
            heard.changed = true;
        }
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for Heard {
    fn event(
        heard: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } => {
                if interface == WlSeat::interface().name {
                    heard.bind_seat(registry, name, version, handle);
                } else if interface == WlOutput::interface().name {
                    heard.outputs.bind(registry, name, version, handle);
                }
            }
            wl_registry::Event::GlobalRemove { name } => {
                heard.outputs_changed |= heard.outputs.remove(name);
                heard.remove_seat(name);
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwpLinuxDmabufFeedbackV1, ()> for Heard {
    fn event(
        heard: &mut Self,
        _: &ZwpLinuxDmabufFeedbackV1,
        event: zwp_linux_dmabuf_feedback_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_linux_dmabuf_feedback_v1::Event::MainDevice { device } => {
                heard.main_device = device.try_into().ok().map(u64::from_ne_bytes);
            }
            zwp_linux_dmabuf_feedback_v1::Event::FormatTable { fd, size } => {
                // Each entry: the format, four bytes of padding, the
                // modifier.
                let mut table = vec![0; size as usize];
                heard.format_table = match File::from(fd).read_exact_at(&mut table, 0) {
                    Ok(()) => table
                        .as_chunks::<16>()
                        .0
                        .iter()
                        .map(|entry| {
                            let (format, modifier) = entry.split_at(8);
                            (
                                u32::from_ne_bytes([format[0], format[1], format[2], format[3]]),
                                u64::from_ne_bytes(modifier.try_into().unwrap_or_default()),
                            )
                        })
                        .collect(),
                    Err(error) => {
                        tracing::warn!("cannot read the dmabuf format table: {error}");
                        Vec::new()
                    }
                };
            }
            zwp_linux_dmabuf_feedback_v1::Event::TrancheTargetDevice { device } => {
                heard.tranche_target = device.try_into().ok().map(u64::from_ne_bytes);
            }
            zwp_linux_dmabuf_feedback_v1::Event::TrancheFlags {
                flags: wayland_client::WEnum::Value(flags),
            } => {
                heard.tranche_scanout =
                    flags.contains(zwp_linux_dmabuf_feedback_v1::TrancheFlags::Scanout);
            }
            zwp_linux_dmabuf_feedback_v1::Event::TrancheFormats { indices } => {
                for index in indices.as_chunks::<2>().0 {
                    let index = usize::from(u16::from_ne_bytes([index[0], index[1]]));
                    if let Some(&format) = heard.format_table.get(index) {
                        if !heard.offered.contains(&format) {
                            heard.offered.push(format);
                        }
                        if !heard.tranche_formats.contains(&format) {
                            heard.tranche_formats.push(format);
                        }
                    }
                }
            }
            zwp_linux_dmabuf_feedback_v1::Event::TrancheDone => {
                let target_device = heard
                    .tranche_target
                    .take()
                    .or(heard.main_device)
                    .unwrap_or(0);
                let formats = std::mem::take(&mut heard.tranche_formats);
                let scanout = std::mem::take(&mut heard.tranche_scanout);
                heard.tranches.push(DmabufTranche {
                    target_device,
                    formats,
                    scanout,
                });
            }
            _ => {}
        }
    }
}

impl Dispatch<MeridianCanvasFontV1, PathBuf> for Heard {
    fn event(
        _: &mut Self,
        _: &MeridianCanvasFontV1,
        event: meridian_canvas_font_v1::Event,
        path: &PathBuf,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let meridian_canvas_font_v1::Event::Failed { reason } = event else {
            return;
        };
        tracing::warn!("the compositor cannot read {}: {reason}", path.display());
    }
}

impl Dispatch<MeridianCanvasManagerV1, ()> for Heard {
    fn event(
        heard: &mut Self,
        _: &MeridianCanvasManagerV1,
        event: meridian_canvas_manager_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let meridian_canvas_manager_v1::Event::InputMode { touch } = event {
            let mode = touch != 0;
            if heard.compositor_touch != Some(mode) {
                heard.compositor_touch = Some(mode);
                heard.changed = true;
            }
        }
    }
}

wayland_client::delegate_noop!(Heard: ignore WlCompositor);
wayland_client::delegate_noop!(Heard: ignore ZwlrLayerShellV1);
wayland_client::delegate_noop!(Heard: ignore MeridianCanvasTimelineV1);
wayland_client::delegate_noop!(Heard: ignore ZwpTextInputManagerV3);
wayland_client::delegate_noop!(Heard: ignore WpCursorShapeManagerV1);
wayland_client::delegate_noop!(Heard: ignore ZwpPointerGesturesV1);
wayland_client::delegate_noop!(Heard: ignore ZwpInputTimestampsManagerV1);
wayland_client::delegate_noop!(Heard: ignore WpCursorShapeDeviceV1);
wayland_client::delegate_noop!(Heard: ignore XdgActivationV1);
wayland_client::delegate_noop!(Heard: ignore XdgSystemBellV1);
wayland_client::delegate_noop!(Heard: ignore ZxdgImporterV2);
wayland_client::delegate_noop!(Heard: ignore ZxdgExporterV2);
wayland_client::delegate_noop!(Heard: ignore XdgWmDialogV1);
wayland_client::delegate_noop!(Heard: ignore XdgToplevelDragManagerV1);
wayland_client::delegate_noop!(Heard: ignore XdgToplevelDragV1);
wayland_client::delegate_noop!(Heard: ignore XdgToplevelTagManagerV1);
wayland_client::delegate_noop!(Heard: ignore ZwpKeyboardShortcutsInhibitManagerV1);

impl Dispatch<XdgWmBase, ()> for Heard {
    fn event(
        _: &mut Self,
        wm_base: &XdgWmBase,
        event: xdg_wm_base::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm_base.pong(serial);
        }
    }
}
