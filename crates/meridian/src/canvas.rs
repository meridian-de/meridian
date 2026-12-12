//! `meridian_canvas_v1`: surfaces whose content is a tree of nodes Meridian
//! keeps and draws, in place of buffers. A commit's edits travel with the
//! rest of the surface's state and are applied to its tree, in order, as
//! the commit is; the renderer draws the tree as the commit left it, with
//! the animations started on it where they have got to.

use std::{
    cell::RefCell,
    collections::HashMap,
    os::fd::{AsFd, BorrowedFd},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Instant,
};

use meridian_canvas::limits;
use meridian_vulkan::{Fenced, Renderer, Texture, VulkanError};
use wayland_server::{
    Client, DataInit, DisplayHandle, New, Resource, Weak,
    backend::ClientId,
    protocol::{wl_buffer::WlBuffer, wl_output::WlOutput, wl_surface::WlSurface},
};

use crate::{
    backend::{Capture, CaptureInto, Seen},
    buffers::DrawnAfter,
    compositor::{
        BufferAssignment, Cacheable, SurfaceAttributes, SurfaceData, add_destruction_hook,
        add_pre_commit_hook, with_states,
    },
    dispatch::{Binds, Requests},
    extension::{attach, attached},
    fonts::Asked,
    geometry::{Buffer, Logical, Physical, Point, Rectangle, Scale, Size, Transform},
    outputs::Output,
    protocols::canvas::{
        meridian_canvas_copy_v1::{self, MeridianCanvasCopyV1},
        meridian_canvas_font_v1::{self, MeridianCanvasFontV1},
        meridian_canvas_image_v1::{self, MeridianCanvasImageV1},
        meridian_canvas_manager_v1::{self, MeridianCanvasManagerV1},
        meridian_canvas_timeline_v1::{self, MeridianCanvasTimelineV1},
        meridian_canvas_v1::{self, MeridianCanvasV1},
    },
    scene,
    security::unsandboxed,
    settings::Animations,
    state::State,
    syncobj::{
        Release,
        timeline::{Point as SyncPoint, Syncobj, Wakeup},
    },
    user_data::ThreadBound,
};

mod icons;

pub use self::icons::Unready;
pub use crate::render::canvas::model::{Content, Image, Resources};
pub use crate::render::icon::icon_pixels;
use crate::render::{
    OutputElement,
    canvas::{
        Painting, Spot,
        model::{Marked, Model},
    },
};

const VERSION: u32 = 12;

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, MeridianCanvasManagerV1, _>(VERSION, ManagerGlobal);
}

/// What a surface's commits do to its canvas, in the order they were
/// asked for: a canvas made, edits, a canvas destroyed.
#[derive(Debug, Default)]
pub struct Edits(Vec<Step>);

#[derive(Debug)]
enum Step {
    Start {
        object: MeridianCanvasV1,
        resources: Arc<Shared>,
    },
    Bytes(Vec<u8>),
    Round(u32),
    /// What is behind this rectangle of it measured, or nothing.
    Gauge(Option<Rectangle<f64, Logical>>),
    Tint(Option<Rectangle<f64, Logical>>),
    Damage {
        slot: u32,
        rect: Rectangle<i32, Buffer>,
    },
    Present {
        slot: u32,
        source: u32,
        acquire: Option<SyncPoint>,
        release: Option<Release>,
    },
    End,
}

impl Edits {
    fn bytes(&self) -> usize {
        self.0
            .iter()
            .map(|step| match step {
                Step::Bytes(bytes) => bytes.len(),
                _ => 0,
            })
            .sum()
    }

    fn push(&mut self, bytes: Vec<u8>) {
        if let Some(Step::Bytes(last)) = self.0.last_mut() {
            last.extend(bytes);
        } else {
            self.0.push(Step::Bytes(bytes));
        }
    }

    /// Whether a commit carries any.
    pub fn any(&self) -> bool {
        !self.0.is_empty()
    }
}

impl Cacheable for Edits {
    fn commit(&mut self) -> Self {
        std::mem::take(self)
    }

    fn merge_into(self, into: &mut Self) {
        for step in self.0 {
            match step {
                Step::Bytes(bytes) => into.push(bytes),
                step => into.0.push(step),
            }
        }
    }
}

/// The fonts and images of a manager, for every canvas made from it.
pub struct Shared(ThreadBound<RefCell<Resources>>);

impl Shared {
    fn new() -> Self {
        Self(ThreadBound::new(RefCell::new(Resources::default())))
    }

    pub fn get(&self) -> &RefCell<Resources> {
        &self.0
    }
}

impl std::fmt::Debug for Shared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Shared")
    }
}

/// Tells the canvas of `surface` the color along the top of the window at
/// its tint, or that none is there, once.
pub fn tell_tint(surface: &WlSurface, tint: Option<[u8; 3]>) {
    with_states(surface, |states| {
        with_canvas(states, |canvas| {
            if canvas.model.tint.is_none() {
                return;
            }
            match tint {
                Some([red, green, blue]) => {
                    canvas.untinted = false;
                    canvas
                        .object
                        .tinted(u32::from(red), u32::from(green), u32::from(blue));
                }
                None if !canvas.untinted => {
                    canvas.untinted = true;
                    canvas.object.untinted();
                }
                None => {}
            }
        });
    });
}

/// Tells the canvas of `surface` how light what is behind its gauge is.
pub fn tell_behind(surface: &WlSurface, light: u8) {
    with_states(surface, |states| {
        with_canvas(states, |canvas| {
            if canvas.object.version() >= 6 {
                canvas.object.behind(u32::from(light));
            }
        });
    });
}

/// A surface's canvas: what is kept to draw it, and what its client was
/// told.
#[derive(Debug)]
pub struct Canvas {
    object: MeridianCanvasV1,
    pub resources: Arc<Shared>,
    pub model: Model,
    /// How round the window it shows is, in logical pixels, when it said.
    pub round: Option<i32>,
    covered: bool,
    untinted: bool,
}

impl Canvas {
    fn settle(&mut self, now: Instant) {
        let object = &self.object;
        self.model.settle(now, |cookie| {
            if object.is_alive() {
                object.settled(cookie);
            }
        });
    }

    fn apply(&mut self, bytes: &[u8], now: Instant, animations: Animations) -> bool {
        let (started, refused) = self.model.apply(bytes, now, animations.canvas_pace());
        if let Some(refused) = refused {
            self.object
                .post_error(meridian_canvas_v1::Error::InvalidEdit, refused.to_string());
        }
        started
    }

    /// Its elements, topmost first, as [`crate::render::canvas::elements`]
    /// draws them.
    pub fn elements(
        &mut self,
        renderer: &mut Renderer,
        spot: Spot,
        painting: Painting<'_>,
    ) -> Vec<OutputElement> {
        let resources = self.resources.get().borrow();
        crate::render::canvas::elements(&mut self.model, &resources, renderer, spot, painting)
    }
}

type Kept = ThreadBound<RefCell<Option<Canvas>>>;

fn kept(states: &SurfaceData) -> &Kept {
    states
        .data_map
        .get_or_insert(|| Kept::new(RefCell::new(None)))
}

/// Drops cached GPU pictures and images kept on `states`'s canvas, if any.
pub fn drop_gpu_caches(states: &SurfaceData) {
    with_canvas(states, |canvas| {
        canvas.model.clear_pictures();
        canvas.resources.get().borrow_mut().drop_gpu_images();
    });
}

/// Applies the canvas edits of a surface's commit, at `now`, its
/// animations moving as `animations` say: what it shows of its canvas from
/// then on.
pub fn committed(states: &SurfaceData, now: Instant, animations: Animations) -> Content {
    let steps = std::mem::take(&mut states.cached_state.get::<Edits>().current().0);
    let mut canvas = kept(states).borrow_mut();
    let mut started = false;
    let mut damage_by_slot: HashMap<u32, Vec<Rectangle<i32, Buffer>>> = HashMap::new();
    for step in steps {
        match step {
            Step::Start { object, resources } => {
                *canvas = Some(Canvas {
                    object,
                    resources,
                    model: Model::default(),
                    round: None,
                    covered: false,
                    untinted: false,
                });
            }
            Step::Bytes(bytes) => {
                if let Some(canvas) = canvas.as_mut() {
                    started |= canvas.apply(&bytes, now, animations);
                }
            }
            Step::Round(radius) => {
                if let Some(canvas) = canvas.as_mut() {
                    canvas.round = i32::try_from(radius).ok().filter(|&radius| radius > 0);
                }
            }
            Step::Gauge(rect) => {
                if let Some(canvas) = canvas.as_mut() {
                    canvas.model.gauge = rect.map(Marked::new);
                }
            }
            Step::Tint(rect) => {
                if let Some(canvas) = canvas.as_mut() {
                    canvas.model.tint = rect.map(Marked::new);
                    canvas.untinted = false;
                }
            }
            Step::Damage { slot, rect } => {
                damage_by_slot.entry(slot).or_default().push(rect);
            }
            Step::Present {
                slot,
                source,
                acquire: _,
                release,
            } => {
                let damage = damage_by_slot.remove(&slot).unwrap_or_default();
                if let Some(canvas) = canvas.as_mut() {
                    let held =
                        release.map(|r| scene::Held::new(SlotRelease(RefCell::new(Some(r)))));
                    canvas
                        .resources
                        .get()
                        .borrow_mut()
                        .present_slot(slot, source, held, damage);
                }
            }
            Step::End => *canvas = None,
        }
    }
    if started && let Some(canvas) = canvas.as_ref() {
        tell_started(&canvas.object, now);
    }
    canvas
        .as_ref()
        .map_or(Content::None, |canvas| canvas.model.content())
}

fn tell_started(object: &MeridianCanvasV1, now: Instant) {
    let clock = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    let since = Instant::now().saturating_duration_since(now);
    let nanos = i128::from(clock.tv_sec) * 1_000_000_000 + i128::from(clock.tv_nsec)
        - i128::try_from(since.as_nanos()).unwrap_or(0);
    let seconds = u64::try_from(nanos / 1_000_000_000).unwrap_or(0);
    let rest = u32::try_from(nanos % 1_000_000_000).unwrap_or(0);
    object.started((seconds >> 32) as u32, seconds as u32, rest);
}

/// Tells a surface's client whether something in front covers it, when
/// that changed since it was last told and its canvas hears of it.
pub fn tell_covered(surface: &WlSurface, covered: bool) {
    with_states(surface, |states| {
        with_canvas(states, |canvas| {
            if canvas.covered != covered
                && canvas.object.version() >= meridian_canvas_v1::EVT_COVERED_SINCE
            {
                canvas.covered = covered;
                canvas.object.covered(u32::from(covered));
            }
        });
    });
}

fn let_go_of_canvas(_state: &mut State, surface: &WlSurface) {
    with_states(surface, |states| *kept(states).borrow_mut() = None);
}

/// Calls `f` with a surface's canvas, from its states, if it has one.
pub fn with_canvas<T>(states: &SurfaceData, f: impl FnOnce(&mut Canvas) -> T) -> Option<T> {
    let kept = states.data_map.get::<Kept>()?;
    let mut canvas = kept.borrow_mut();
    canvas.as_mut().map(f)
}

/// Whether a surface's pending commit gives its canvas content, edits, or
/// takes it away, the canvas destroyed; none when it does neither. A canvas
/// counts as content from the first commit of edits on, as a buffer does,
/// whatever its tree shows.
pub fn pending_content(states: &SurfaceData) -> Option<bool> {
    states
        .cached_state
        .get::<Edits>()
        .pending()
        .0
        .iter()
        .fold(None, |was, step| match step {
            Step::Bytes(_) => Some(true),
            Step::End => Some(false),
            Step::Start { .. }
            | Step::Round(_)
            | Step::Gauge(_)
            | Step::Tint(_)
            | Step::Damage { .. }
            | Step::Present { .. } => was,
        })
}

/// Whether a surface's commit carries canvas edits, before they are
/// applied.
pub fn brings_edits(states: &SurfaceData) -> bool {
    states.cached_state.get::<Edits>().current().any()
}

/// Whether a surface's pending commit carries canvas edits.
pub fn pending_edits(states: &SurfaceData) -> bool {
    states.cached_state.get::<Edits>().pending().any()
}

/// How round a surface's canvas says the window it shows is.
pub fn round(states: &SurfaceData) -> Option<i32> {
    with_canvas(states, |canvas| canvas.round).flatten()
}

/// The size a surface's canvas shows at, as its applied commits leave it.
pub fn shown_size(states: &SurfaceData) -> Option<Size<i32, Logical>> {
    with_canvas(states, |canvas| match canvas.model.content() {
        Content::Shown(size) => Some(size),
        Content::Hidden | Content::None => None,
    })
    .flatten()
}

impl State {
    pub(crate) fn settle_canvases(&mut self, now: Instant) {
        let pace = self.shell.desktop.animations.canvas_pace();
        self.shell.canvases.retain(Resource::is_alive);
        for surface in &self.shell.canvases {
            with_states(surface, |states| {
                with_canvas(states, |canvas| {
                    canvas.model.set_pace(pace, now);
                    canvas.settle(now);
                })
            });
        }
    }

    pub(crate) fn set_canvas_pace(&mut self, now: Instant) {
        let pace = self.shell.desktop.animations.canvas_pace();
        self.shell.canvases.retain(Resource::is_alive);
        for surface in &self.shell.canvases {
            with_states(surface, |states| {
                with_canvas(states, |canvas| canvas.model.set_pace(pace, now))
            });
        }
    }
}

impl crate::state::Shell {
    /// When the first canvas lets go of a picture not drawn through lately.
    pub fn canvas_pictures_until(&self) -> Option<Instant> {
        self.canvases
            .iter()
            .filter(|surface| surface.is_alive())
            .filter_map(|surface| {
                with_states(surface, |states| {
                    with_canvas(states, |canvas| canvas.model.pictures_until())
                })
                .flatten()
            })
            .min()
    }

    /// Has the canvases let go of the pictures not drawn through lately.
    pub fn let_go_of_canvas_pictures(&self, now: Instant) {
        for surface in self.canvases.iter().filter(|surface| surface.is_alive()) {
            with_states(surface, |states| {
                with_canvas(states, |canvas| canvas.model.let_go_of_pictures(now))
            });
        }
    }

    /// Whether a node on any canvas is on its way somewhere.
    pub fn canvases_animating(&self) -> bool {
        self.any_canvas(Model::animating)
    }

    /// Whether a node on any canvas is on its way to rest.
    pub fn canvases_settling(&self) -> bool {
        self.any_canvas(Model::settling)
    }

    fn any_canvas(&self, moving: fn(&Model) -> bool) -> bool {
        self.canvases.iter().any(|surface| {
            surface.is_alive()
                && with_states(surface, |states| {
                    with_canvas(states, |canvas| moving(&canvas.model))
                })
                .unwrap_or(false)
        })
    }
}

#[derive(Debug)]
struct ManagerGlobal;

impl Binds<MeridianCanvasManagerV1> for ManagerGlobal {
    fn bind(
        &self,
        state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<MeridianCanvasManagerV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        let manager = data_init.init(resource, Manager(Arc::new(Shared::new())));
        if manager.version() >= meridian_canvas_manager_v1::EVT_INPUT_MODE_SINCE {
            manager.input_mode(u32::from(state.touch_input));
            state.canvas_managers.retain(Resource::is_alive);
            state.canvas_managers.push(manager);
        }
    }

    fn can_view(&self, client: &Client) -> bool {
        unsandboxed(client)
    }
}

impl State {
    pub(crate) fn tell_input_mode(&mut self, touch: bool) {
        self.canvas_managers.retain(Resource::is_alive);
        for manager in &self.canvas_managers {
            manager.input_mode(u32::from(touch));
        }
    }
}

#[derive(Debug)]
struct Manager(Arc<Shared>);

fn pending(surface: &WlSurface, change: impl FnOnce(&mut Edits)) {
    if surface.is_alive() {
        with_states(surface, |states| {
            change(states.cached_state.get::<Edits>().pending());
        });
    }
}

struct Checked;

impl Requests<MeridianCanvasManagerV1> for Manager {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &MeridianCanvasManagerV1,
        request: meridian_canvas_manager_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        match request {
            meridian_canvas_manager_v1::Request::GetCanvas { id, surface } => {
                self.get_canvas(state, resource, id, surface, data_init);
            }
            meridian_canvas_manager_v1::Request::CreateFont {
                id,
                handle,
                path,
                index,
                coords,
            } => {
                self.create_font(
                    state,
                    resource,
                    (id, handle),
                    (path, index, coords),
                    data_init,
                );
            }
            meridian_canvas_manager_v1::Request::CreateImage { id, handle, buffer } => {
                self.create_image(
                    state,
                    resource,
                    (id, handle),
                    &buffer,
                    meridian_vulkan::Encoding::default(),
                    data_init,
                );
            }
            meridian_canvas_manager_v1::Request::CreateEncodedImage {
                id,
                handle,
                buffer,
                matrix,
                full_range,
            } => {
                let matrix = match matrix {
                    1 => meridian_vulkan::Matrix::Bt601,
                    2 => meridian_vulkan::Matrix::Bt2020,
                    _ => meridian_vulkan::Matrix::Bt709,
                };
                let encoding = meridian_vulkan::Encoding {
                    matrix,
                    full_range: full_range != 0,
                };
                self.create_image(state, resource, (id, handle), &buffer, encoding, data_init);
            }
            meridian_canvas_manager_v1::Request::CaptureOutput {
                id,
                handle,
                output,
                paint_cursors,
            } => {
                if let Some(object) = self.init_image_object(resource, id, handle, data_init) {
                    self.picture_output(state, object, handle, &output, paint_cursors != 0);
                }
            }
            meridian_canvas_manager_v1::Request::ImportTimeline { id, fd } => {
                let timeline = state
                    .backend
                    .syncobj_device()
                    .and_then(|dev| Syncobj::import(&Arc::new(dev), fd.as_fd()).ok())
                    .map(Arc::new);
                data_init.init(id, TimelineObject(timeline));
            }
            meridian_canvas_manager_v1::Request::CreateImageSlot { id, handle } => {
                if self
                    .init_image_object(resource, id, handle, data_init)
                    .is_some()
                {
                    self.0.get().borrow_mut().create_image_slot(handle);
                }
            }
            _ => {}
        }
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &MeridianCanvasManagerV1) {
        state.canvas_managers.retain(|manager| manager != resource);
    }
}

impl Manager {
    fn get_canvas(
        &self,
        state: &mut State,
        resource: &MeridianCanvasManagerV1,
        id: New<MeridianCanvasV1>,
        surface: WlSurface,
        data_init: &mut DataInit<'_, State>,
    ) {
        let object = data_init.init(id, Object(surface.downgrade()));
        if !attach(&surface, &object) {
            resource.post_error(
                meridian_canvas_manager_v1::Error::CanvasExists,
                "the surface already has a canvas",
            );
            return;
        }
        let first = with_states(&surface, |states| {
            states.data_map.insert_if_missing(|| Checked)
        });
        if first {
            add_pre_commit_hook(&surface, refuse_buffers);
            add_pre_commit_hook(&surface, icons::ask_for_icons_and_fonts);
            add_pre_commit_hook(&surface, wait_for_slots);
            add_destruction_hook(&surface, let_go_of_canvas);
            add_destruction_hook(&surface, end_slot_waits);
        }
        pending(&surface, |edits| {
            edits.0.push(Step::Start {
                object,
                resources: Arc::clone(&self.0),
            });
        });
        state.shell.canvases.retain(Resource::is_alive);
        if !state.shell.canvases.contains(&surface) {
            state.shell.canvases.push(surface);
        }
    }

    fn create_font(
        &self,
        state: &mut State,
        resource: &MeridianCanvasManagerV1,
        (id, handle): (New<MeridianCanvasFontV1>, u32),
        (path, index, coords): (String, u32, Vec<u8>),
        data_init: &mut DataInit<'_, State>,
    ) {
        let object = data_init.init(
            id,
            FontObject {
                handle,
                resources: Arc::clone(&self.0),
            },
        );
        let (pairs, []) = coords.as_chunks::<2>() else {
            resource.post_error(
                meridian_canvas_manager_v1::Error::InvalidCoords,
                format!("{} bytes of coordinates", coords.len()),
            );
            return;
        };
        if self.0.get().borrow().has_font(handle) {
            resource.post_error(
                meridian_canvas_manager_v1::Error::HandleInUse,
                format!("font {handle} exists"),
            );
            return;
        }
        let asked = Asked {
            path: PathBuf::from(path),
            index,
            coords: pairs.iter().map(|&pair| i16::from_ne_bytes(pair)).collect(),
        };
        self.open_font(state, &object, handle, asked);
    }

    fn init_image_object(
        &self,
        resource: &MeridianCanvasManagerV1,
        id: New<MeridianCanvasImageV1>,
        handle: u32,
        data_init: &mut DataInit<'_, State>,
    ) -> Option<MeridianCanvasImageV1> {
        if self.0.get().borrow().image_handle_used(handle) {
            resource.post_error(
                meridian_canvas_manager_v1::Error::HandleInUse,
                format!("image {handle} exists"),
            );
            return None;
        }
        Some(data_init.init(
            id,
            ImageObject {
                handle,
                resources: Arc::clone(&self.0),
            },
        ))
    }
    fn create_image(
        &self,
        state: &mut State,
        resource: &MeridianCanvasManagerV1,
        (id, handle): (New<MeridianCanvasImageV1>, u32),
        buffer: &WlBuffer,
        encoding: meridian_vulkan::Encoding,
        data_init: &mut DataInit<'_, State>,
    ) {
        if self.0.get().borrow().image_handle_used(handle) {
            resource.post_error(
                meridian_canvas_manager_v1::Error::HandleInUse,
                format!("image {handle} exists"),
            );
            return;
        }
        let image = match picture(state, buffer, encoding) {
            Ok(Some(image)) => Ok(image),
            Ok(None) => {
                resource.post_error(
                    meridian_canvas_manager_v1::Error::InvalidBuffer,
                    "the buffer cannot be read as a picture",
                );
                return;
            }
            Err(error) => Err(error),
        };
        let object = data_init.init(
            id,
            ImageObject {
                handle,
                resources: Arc::clone(&self.0),
            },
        );
        match image {
            Ok(image) => {
                self.0.get().borrow_mut().set_image(handle, image);
            }
            Err(error) => object.failed(error.to_string()),
        }
    }

    fn picture_output(
        &self,
        state: &mut State,
        object: MeridianCanvasImageV1,
        handle: u32,
        output: &WlOutput,
        cursor: bool,
    ) {
        let Some(output) = Output::from_resource(output)
            .filter(|output| state.lit(output) && state.backend.showing())
        else {
            object.failed("the output shows nothing".to_owned());
            return;
        };
        self.0.get().borrow_mut().capture(handle);
        let resources = Arc::clone(&self.0);
        let made = Box::new(move |made: Result<Texture, &'static str>| {
            let mut kept = resources.get().borrow_mut();
            if !kept.captured(handle) || !object.is_alive() {
                return;
            }
            match made {
                Ok(texture) => {
                    let (width, height) = texture.size();
                    kept.set_image(
                        handle,
                        Image {
                            texture,
                            held: None,
                            content: None,
                        },
                    );
                    object.ready(width, height);
                }
                Err(why) => object.failed(why.to_owned()),
            }
        });
        state.capture_output(
            &output,
            Capture {
                cursor,
                as_shown: false,
                into: CaptureInto::Texture(made),
            },
        );
    }

    /// Gives font `handle` the face asked for: at once when it is open,
    /// once read otherwise, or tells why it cannot be read.
    fn open_font(
        &self,
        state: &mut State,
        object: &MeridianCanvasFontV1,
        handle: u32,
        asked: Asked,
    ) {
        if let Some(face) = state.fonts.open(&asked) {
            self.0.get().borrow_mut().set_font(handle, face);
            return;
        }
        self.0.get().borrow_mut().read_font(handle);
        let resources = Arc::clone(&self.0);
        let told = object.clone();
        let read = state.fonts.read(
            asked,
            Box::new(move |state, opened| {
                if told.is_alive() {
                    let mut kept = resources.get().borrow_mut();
                    match opened {
                        Ok(face) => kept.set_font(handle, face),
                        Err(reason) => {
                            kept.unreadable_font(handle);
                            told.failed(reason.to_string());
                        }
                    }
                }
                // A canvas held for it, the font given up or not, shows now.
                state.show_canvases_drawn();
                state.queue_frame();
            }),
        );
        if let Err(error) = read {
            self.0.get().borrow_mut().unreadable_font(handle);
            object.failed(format!("no thread reads it: {error}"));
        }
    }
}

fn picture(
    state: &mut State,
    buffer: &WlBuffer,
    encoding: meridian_vulkan::Encoding,
) -> Result<Option<Image>, VulkanError> {
    let renderer = &mut state.backend.gpu_mut().renderer;
    if let Some(dmabuf) = crate::dmabuf::dmabuf_of(buffer) {
        let texture = match dmabuf.take_imported().filter(|texture| {
            encoding == meridian_vulkan::Encoding::default() && texture.on(renderer.device())
        }) {
            Some(texture) => texture,
            None => crate::renderer::import_encoded(renderer, dmabuf, false, encoding)?,
        };
        let held = scene::Held::new(scene::ClientBuffer::of(buffer.clone(), dmabuf.clone()));
        return Ok(Some(Image {
            texture,
            held: Some(held),
            content: None,
        }));
    }
    let Some(texture) = scene::upload(renderer, buffer)? else {
        return Ok(None);
    };
    buffer.release();
    Ok(Some(Image {
        texture,
        held: None,
        content: None,
    }))
}

fn refuse_buffers(_state: &mut State, surface: &WlSurface) {
    with_states(surface, |states| {
        let Some(canvas) = attached::<MeridianCanvasV1>(states) else {
            return;
        };
        let attached = matches!(
            states
                .cached_state
                .get::<SurfaceAttributes>()
                .pending()
                .buffer,
            Some(BufferAssignment::NewBuffer(_))
        );
        if attached {
            canvas.post_error(
                meridian_canvas_v1::Error::BufferAttached,
                "a surface with a canvas was given a buffer",
            );
        }
    });
}

#[derive(Debug)]
struct Object(Weak<WlSurface>);

impl Requests<MeridianCanvasV1> for Object {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &MeridianCanvasV1,
        request: meridian_canvas_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        let Ok(surface) = self.0.upgrade() else {
            if let meridian_canvas_v1::Request::Copy { id, .. } = request {
                data_init.init(id, CopyObject);
            }
            return;
        };
        match request {
            meridian_canvas_v1::Request::Copy {
                id,
                buffer,
                x,
                y,
                scale,
            } => {
                copy_surface(
                    state,
                    resource,
                    &surface,
                    (id, &buffer),
                    (x, y, scale),
                    data_init,
                );
            }
            meridian_canvas_v1::Request::Edit { edits } => {
                let mut too_large = false;
                pending(&surface, |pending| {
                    too_large = pending.bytes() + edits.len() > limits::EDIT_BYTES;
                    if !too_large {
                        pending.push(edits);
                    }
                });
                if too_large {
                    resource.post_error(
                        meridian_canvas_v1::Error::TooLarge,
                        format!(
                            "a commit's edits are longer than {} bytes",
                            limits::EDIT_BYTES
                        ),
                    );
                }
            }
            meridian_canvas_v1::Request::Round { radius } => {
                pending(&surface, |pending| pending.0.push(Step::Round(radius)));
            }
            meridian_canvas_v1::Request::Gauge {
                x,
                y,
                width,
                height,
            } => {
                let rect = positive_rect(x, y, width, height);
                pending(&surface, |pending| pending.0.push(Step::Gauge(rect)));
            }
            meridian_canvas_v1::Request::Tint {
                x,
                y,
                width,
                height,
            } => {
                let rect = positive_rect(x, y, width, height);
                pending(&surface, |pending| pending.0.push(Step::Tint(rect)));
            }
            meridian_canvas_v1::Request::DamageImage {
                slot,
                x,
                y,
                width,
                height,
            } => {
                if width > 0 && height > 0 {
                    let rect = Rectangle::new((x, y).into(), (width, height).into());
                    pending(&surface, |pending| {
                        pending.0.push(Step::Damage { slot, rect });
                    });
                }
            }
            meridian_canvas_v1::Request::PresentImage {
                slot,
                source,
                acquire_timeline,
                acquire_point_hi,
                acquire_point_lo,
                release_timeline,
                release_point_hi,
                release_point_lo,
            } => {
                let acquire = sync_point(acquire_timeline, acquire_point_hi, acquire_point_lo);
                let release = sync_point(release_timeline, release_point_hi, release_point_lo);
                present_image(&surface, slot, source, acquire, release);
            }
            _ => {}
        }
    }

    fn destroyed(&self, _state: &mut State, _client: ClientId, _resource: &MeridianCanvasV1) {
        if let Ok(surface) = self.0.upgrade() {
            pending(&surface, |pending| pending.0.push(Step::End));
        }
    }
}

fn positive_rect(x: f64, y: f64, width: f64, height: f64) -> Option<Rectangle<f64, Logical>> {
    (width > 0.0 && height > 0.0).then(|| Rectangle::new((x, y).into(), (width, height).into()))
}

fn copy_surface(
    state: &mut State,
    resource: &MeridianCanvasV1,
    surface: &WlSurface,
    (id, buffer): (New<MeridianCanvasCopyV1>, &WlBuffer),
    (x, y, scale): (i32, i32, u32),
    data_init: &mut DataInit<'_, State>,
) {
    let copy = data_init.init(id, CopyObject);
    if scale == 0 {
        resource.post_error(meridian_canvas_v1::Error::InvalidScale, "a scale of 0");
        return;
    }
    let size = crate::shm::buffer_of(buffer)
        .map(crate::shm::ShmBuffer::size)
        .or_else(|| crate::dmabuf::dmabuf_of(buffer).map(crate::dmabuf::Dmabuf::size));
    let Some(size) = size.filter(|size| size.w > 0 && size.h > 0) else {
        resource.post_error(
            meridian_canvas_v1::Error::InvalidBuffer,
            "the buffer is neither in shared memory nor on the GPU",
        );
        return;
    };
    let size = Size::<i32, Physical>::from((size.w, size.h));
    state.copy_canvas(surface, &copy, buffer, Point::from((x, y)), scale, size);
}

fn sync_point(timeline: Option<MeridianCanvasTimelineV1>, hi: u32, lo: u32) -> Option<SyncPoint> {
    let timeline =
        timeline.and_then(|t| t.data::<TimelineObject>().and_then(|obj| obj.0.clone()))?;
    Some(SyncPoint::new(
        timeline,
        (u64::from(hi) << 32) | u64::from(lo),
    ))
}

fn present_image(
    surface: &WlSurface,
    slot: u32,
    source: u32,
    acquire: Option<SyncPoint>,
    mut release: Option<SyncPoint>,
) {
    if let (Some(acq), Some(rel)) = (&acquire, &release)
        && acq.conflicts_with(rel)
    {
        tracing::warn!("canvas slot release point is not later than acquire point");
        release = None;
    }
    let release = release.map(Release::new);
    pending(surface, |pending| {
        pending.0.push(Step::Present {
            slot,
            source,
            acquire,
            release,
        });
    });
}

#[derive(Debug)]
struct CopyObject;

impl Requests<MeridianCanvasCopyV1> for CopyObject {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &MeridianCanvasCopyV1,
        _request: meridian_canvas_copy_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
    }
}

impl State {
    fn copy_canvas(
        &mut self,
        surface: &WlSurface,
        copy: &MeridianCanvasCopyV1,
        buffer: &WlBuffer,
        at: Point<i32, Physical>,
        scale: u32,
        size: Size<i32, Physical>,
    ) {
        let now = Instant::now();
        let gpu = self.backend.gpu_mut();
        let spot = crate::render::canvas::Spot {
            origin: Point::from((-f64::from(at.x), -f64::from(at.y))),
            scale: Scale::from(f64::from(scale) / 120.0),
            alpha: 1.0,
        };
        let painting = crate::render::canvas::Painting {
            now,
            target: &crate::render::target::Target::SDR,
            area: Some(Rectangle::from_size(size)),
            glyphs: &gpu.assets.glyphs,
            icons: &gpu.assets.theme_icons,
            raster: &gpu.assets.raster,
            shape: None,
            stretch: Scale::from(1.0),
            display: false,
        };
        let renderer = &mut gpu.renderer;
        let elements = surface
            .is_alive()
            .then(|| {
                with_states(surface, |states| {
                    with_canvas(states, |canvas| canvas.elements(renderer, spot, painting))
                })
            })
            .flatten();
        let Some(elements) = elements else {
            copy.failed("the surface has no canvas".to_owned());
            return;
        };
        let seen = Seen::new(size, Transform::Normal);
        match gpu.copy(buffer, &seen, elements, [0.0; 4]) {
            Ok(Some(drawn)) => {
                let copy = copy.clone();
                crate::capture::when_reached(drawn.end, &self.loop_handle, move || {
                    if copy.is_alive() {
                        copy.done();
                    }
                });
            }
            // Nothing drawn over a buffer left clear.
            Ok(None) => copy.done(),
            Err(why) => copy.failed(why.to_owned()),
        }
    }
}

#[derive(Debug)]
struct FontObject {
    handle: u32,
    resources: Arc<Shared>,
}

impl Requests<MeridianCanvasFontV1> for FontObject {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &MeridianCanvasFontV1,
        _request: meridian_canvas_font_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
    }

    fn destroyed(&self, _state: &mut State, _client: ClientId, _resource: &MeridianCanvasFontV1) {
        self.resources.get().borrow_mut().remove_font(self.handle);
    }
}

#[derive(Debug)]
struct ImageObject {
    handle: u32,
    resources: Arc<Shared>,
}

impl Requests<MeridianCanvasImageV1> for ImageObject {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &MeridianCanvasImageV1,
        _request: meridian_canvas_image_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
    }

    fn destroyed(&self, _state: &mut State, _client: ClientId, _resource: &MeridianCanvasImageV1) {
        self.resources.get().borrow_mut().remove_image(self.handle);
    }
}

#[derive(Debug)]
struct TimelineObject(Option<Arc<Syncobj>>);

impl Requests<MeridianCanvasTimelineV1> for TimelineObject {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &MeridianCanvasTimelineV1,
        _request: meridian_canvas_timeline_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
    }
}

#[derive(Debug)]
struct SlotRelease(RefCell<Option<Release>>);

impl Fenced for SlotRelease {
    fn fenced(&self, sync_file: BorrowedFd<'_>) -> bool {
        let mut release = self.0.borrow_mut();
        let Some(release) = release.as_mut() else {
            return true;
        };
        match sync_file.try_clone_to_owned() {
            Ok(fence) => {
                release.after(fence);
                true
            }
            Err(error) => {
                tracing::warn!("a canvas slot waits for the GPU without its fence: {error}");
                false
            }
        }
    }
}

#[derive(Default)]
struct SlotWaits(Vec<Wakeup>);

fn wait_for_slots(state: &mut State, surface: &WlSurface) {
    let Some(client) = surface.client() else {
        return;
    };
    let acquires: Vec<SyncPoint> = with_states(surface, |states| {
        states
            .cached_state
            .get::<Edits>()
            .pending()
            .0
            .iter()
            .filter_map(|step| match step {
                Step::Present {
                    acquire: Some(point),
                    ..
                } => Some(point.clone()),
                _ => None,
            })
            .collect()
    });
    for acquire in acquires {
        let Ok(signalled) = acquire.wait() else {
            continue;
        };
        let wakeup = signalled.wakeup();
        let drawn_after = DrawnAfter::of(surface);
        let blocker = signalled.slot_blocker();
        if state.block_until(surface, client.clone(), signalled, blocker, drawn_after) {
            with_states(surface, |states| {
                let waits = &mut states
                    .data_map
                    .get_or_insert(Mutex::<SlotWaits>::default)
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .0;
                waits.retain(Wakeup::is_waiting);
                waits.push(wakeup);
            });
        }
    }
}

fn end_slot_waits(_state: &mut State, surface: &WlSurface) {
    with_states(surface, |states| {
        if let Some(waits) = states.data_map.get::<Mutex<SlotWaits>>() {
            for wakeup in waits
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0
                .drain(..)
            {
                wakeup.wake();
            }
        }
    });
}
