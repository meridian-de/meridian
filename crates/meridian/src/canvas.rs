//! `meridian_canvas_v1`: surfaces whose content is a tree of nodes Meridian
//! keeps and draws, in place of buffers. A commit's edits travel with the
//! rest of the surface's state and are applied to its tree, in order, as
//! the commit is; the renderer draws the tree as the commit left it, with
//! the animations started on it where they have got to.

use std::{borrow::Cow, cell::RefCell, path::PathBuf, sync::Arc, time::Duration, time::Instant};

use foldhash::{HashMap, HashMapExt, HashSet};
use meridian_canvas::{
    Animation, Channel, Curve, Decoder, Drives, Edit, Effect, FontId, ImageId, Motion, NodeData,
    NodeId, Tree, limits,
};
use meridian_vulkan::{Texture, VulkanError};
use wayland_server::{
    Client, DataInit, DisplayHandle, New, Resource, WEnum,
    backend::ClientId,
    protocol::{wl_buffer::WlBuffer, wl_output::WlOutput, wl_surface::WlSurface},
};

use crate::{
    backend::{Capture, CaptureInto, Seen},
    compositor::{
        BufferAssignment, Cacheable, SurfaceAttributes, SurfaceData, add_destruction_hook,
        add_pre_commit_hook, with_states,
    },
    dispatch::{Binds, Requests},
    extension::{attach, attached},
    fonts::{Asked, Face},
    geometry::{Logical, Physical, Point, Rectangle, Scale, Size, Transform},
    layer_pull::Pulled,
    outputs::Output,
    protocols::canvas::{
        meridian_canvas_copy_v1::{self, MeridianCanvasCopyV1},
        meridian_canvas_font_v1::{self, MeridianCanvasFontV1},
        meridian_canvas_image_v1::{self, MeridianCanvasImageV1},
        meridian_canvas_manager_v1::{self, MeridianCanvasManagerV1},
        meridian_canvas_v1::{self, MeridianCanvasV1},
    },
    scene::{self, Id},
    security::unsandboxed,
    serial::Serial,
    settings::Animations,
    state::State,
    user_data::ThreadBound,
};

mod icons;

pub use icons::{Unready, icon_pixels};

const VERSION: u32 = 7;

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

#[derive(Debug, Default)]
pub struct Resources {
    fonts: HashMap<u32, Option<Arc<Face>>>,
    images: HashMap<u32, Image>,
    capturing: HashSet<u32>,
}

impl Resources {
    fn image_handle_used(&self, handle: u32) -> bool {
        self.images.contains_key(&handle) || self.capturing.contains(&handle)
    }
}

impl Resources {
    pub fn font(&self, id: FontId) -> Option<&Arc<Face>> {
        self.fonts.get(&id.0)?.as_ref()
    }

    pub fn image(&self, id: ImageId) -> Option<&Image> {
        self.images.get(&id.0)
    }
}

/// A picture on the GPU, and what its buffer is kept for while it is read.
#[derive(Debug, Clone)]
pub struct Image {
    pub texture: Texture,
    pub held: Option<scene::Held>,
}

/// What a surface shows of its canvas once a commit is applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Content {
    /// It has none: it shows its buffer, if any.
    None,
    /// It has one, which shows nothing.
    Hidden,
    /// It has one this large.
    Shown(Size<i32, Logical>),
}

/// A rectangle of a canvas what is behind is measured under: in its
/// surface's coordinates, and in its output's pixels as last drawn.
#[derive(Debug, Clone, Copy)]
pub struct Gauged {
    pub rect: Rectangle<f64, Logical>,
    pub placed: Option<Rectangle<f64, Physical>>,
}

/// A rectangle of a canvas the color of the window shown at is told: in
/// its surface's coordinates, and in its output's pixels as last drawn.
#[derive(Debug, Clone, Copy)]
pub struct Tinted {
    pub rect: Rectangle<f64, Logical>,
    pub placed: Option<Rectangle<f64, Physical>>,
    untinted: bool,
}

/// Tells the canvas of `surface` the color along the top of the window at
/// its tint, or that none is there, once.
pub fn tell_tint(surface: &WlSurface, tint: Option<[u8; 3]>) {
    with_states(surface, |states| {
        with_canvas(states, |canvas| {
            let Some(tinted) = canvas.tint.as_mut() else {
                return;
            };
            match tint {
                Some([red, green, blue]) => {
                    tinted.untinted = false;
                    canvas
                        .object
                        .tinted(u32::from(red), u32::from(green), u32::from(blue));
                }
                None if !tinted.untinted => {
                    tinted.untinted = true;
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

/// A surface's canvas: its tree, and the animations running on it.
#[derive(Debug)]
pub struct Canvas {
    object: MeridianCanvasV1,
    pub resources: Arc<Shared>,
    pub tree: Tree<Drawn>,
    motions: HashMap<(NodeId, Channel), Motion>,
    /// The pictures of groups drawn on their own.
    pub layers: crate::render::canvas::Layers,
    /// The coverage of its paths, and of glyphs too large for a page.
    pub shapes: crate::render::canvas::Shapes,
    /// Its panes of glass as last drawn, and the element under all it
    /// draws, which what is behind it starts under and its panes go over.
    pub glass: Vec<crate::render::canvas::GlassPane>,
    /// What is behind part of it is measured, how light it is told.
    pub gauge: Option<Gauged>,
    /// The color of the window shown at part of it is told.
    pub tint: Option<Tinted>,
    pub floor: Id,
    /// When each spinner was made, which its arc goes round from.
    pub spinners: HashMap<NodeId, Instant>,
    /// Whether a spinner was drawn last time, which goes on moving.
    pub spinning: bool,
    /// How round the window it shows is, in logical pixels, when it said.
    pub round: Option<i32>,
    /// What it draws in the window's corners, each corner a picture cut to
    /// the window's rounded shape; or all it draws as the first, when the
    /// shape does not lie on whole pixels.
    pub shaped: [crate::render::canvas::Layer; 4],
    /// All it draws but its glass in one picture, while it fades as one,
    /// and when it last did.
    pub faded: crate::render::canvas::Layer,
    pub faded_used: Option<Instant>,
    /// All it draws but its glass in one picture at its own scale, while it
    /// is drawn stretched, and when it last was.
    pub stretched: crate::render::canvas::Layer,
    pub stretched_used: Option<Instant>,
    /// When it was last drawn, while it keeps pictures from then.
    pub drawn: Option<Instant>,
    covered: bool,
}

/// What Meridian keeps with each node to draw it from frame to frame.
#[derive(Debug, Default)]
pub struct Drawn {
    /// Of its elements: the shape, and its border.
    pub ids: [Id; 2],
    /// Of a text's elements, one for each run of glyphs it is drawn in.
    pub runs: RefCell<Vec<Id>>,
}

impl Canvas {
    /// A node's values as shown at `now`, its animations where they are,
    /// those driven as far along as `drives` has them.
    pub fn shown<'a>(
        &self,
        id: NodeId,
        data: &'a NodeData,
        now: Instant,
        drives: Drives,
    ) -> Cow<'a, NodeData> {
        let mut shown = Cow::Borrowed(data);
        if self.motions.is_empty() {
            return shown;
        }
        for channel in Channel::ALL {
            if let Some(motion) = self.motions.get(&(id, channel)) {
                let value = motion.driven(drives).unwrap_or_else(|| motion.value(now));
                shown.to_mut().set_channel(channel, value);
            }
        }
        shown
    }

    /// Where a node's `channel` on its way somewhere started from.
    pub fn started_from(&self, id: NodeId, channel: Channel) -> Option<[f32; 4]> {
        self.motions.get(&(id, channel)).map(Motion::started_from)
    }

    /// Where a node's driven `channel` is once its driver is all the way in.
    pub fn driven_to(&self, id: NodeId, channel: Channel) -> Option<[f32; 4]> {
        self.motions
            .get(&(id, channel))
            .filter(|motion| motion.is_driven())
            .map(Motion::target)
    }

    /// Whether any node is on its way somewhere, or a spinner shows; one
    /// that is driven moves only as its driver does, which asks for frames
    /// itself.
    pub fn animating(&self) -> bool {
        self.motions.values().any(|motion| !motion.is_driven()) || self.spinning
    }

    fn settle(&mut self, now: Instant) {
        let object = &self.object;
        self.motions.retain(|_, motion| {
            if !motion.done(now) {
                return true;
            }
            if motion.cookie() != 0 && object.is_alive() {
                object.settled(motion.cookie());
            }
            false
        });
    }

    fn apply(&mut self, bytes: &[u8], now: Instant, animations: Animations) -> bool {
        let mut effects = Vec::new();
        let mut started = false;
        for edit in Decoder::new(bytes) {
            let applied = edit
                .map_err(|malformed| malformed.to_string())
                .and_then(|edit| {
                    effects.clear();
                    if let Edit::Node { id, node } = &edit {
                        if matches!(node, NodeData::Spinner(_)) {
                            self.spinners.entry(*id).or_insert(now);
                        } else {
                            self.spinners.remove(id);
                        }
                    }
                    self.tree
                        .apply(edit, &mut effects)
                        .map_err(|invalid| invalid.to_string())
                });
            if let Err(error) = applied {
                self.object
                    .post_error(meridian_canvas_v1::Error::InvalidEdit, error);
                return started;
            }
            for effect in effects.drain(..) {
                started |= self.take(&effect, now, animations);
            }
        }
        started
    }

    fn take(&mut self, effect: &Effect, now: Instant, animations: Animations) -> bool {
        match *effect {
            Effect::Animate { animation, from } => {
                let key = (animation.node, animation.channel);
                if self
                    .motions
                    .get_mut(&key)
                    .is_some_and(|running| running.amend(&animation, now))
                {
                    return true;
                }
                let driven = matches!(animation.curve, Curve::Driven { .. });
                let (value, velocity) = match self.motions.get(&key) {
                    Some(running) if !driven => (running.value(now), running.velocity(now)),
                    _ => (from, [0.0; 4]),
                };
                let pace = pace(&animation, animations);
                self.motions
                    .insert(key, Motion::new(&animation, value, velocity, now, pace));
                true
            }
            Effect::Set { node, channel } => {
                self.motions.remove(&(node, channel));
                false
            }
            Effect::Destroyed(node) => {
                self.motions.retain(|(of, _), _| *of != node);
                self.spinners.remove(&node);
                false
            }
        }
    }

    fn content(&self) -> Content {
        let (width, height) = self.tree.size();
        let size = Size::from((
            i32::try_from(width).unwrap_or(i32::MAX),
            i32::try_from(height).unwrap_or(i32::MAX),
        ));
        if self.tree.root().is_some() && size.w > 0 && size.h > 0 {
            Content::Shown(size)
        } else {
            Content::Hidden
        }
    }
}

fn pace(animation: &Animation, animations: Animations) -> f64 {
    let moves = matches!(
        animation.channel,
        Channel::Translation | Channel::Scale | Channel::Bounds
    ) || matches!(
        animation.curve,
        Curve::Leap { .. } | Curve::Sweep { .. } | Curve::Wave { .. }
    );
    if animations.reduced && moves {
        f64::INFINITY
    } else {
        animations.pace()
    }
}

type Kept = ThreadBound<RefCell<Option<Canvas>>>;

fn kept(states: &SurfaceData) -> &Kept {
    states
        .data_map
        .get_or_insert(|| Kept::new(RefCell::new(None)))
}

/// Applies the canvas edits of a surface's commit, at `now`, its
/// animations moving as `animations` say: what it shows of its canvas from
/// then on.
pub fn committed(states: &SurfaceData, now: Instant, animations: Animations) -> Content {
    let steps = std::mem::take(&mut states.cached_state.get::<Edits>().current().0);
    let mut canvas = kept(states).borrow_mut();
    let mut started = false;
    for step in steps {
        match step {
            Step::Start { object, resources } => {
                *canvas = Some(Canvas {
                    object,
                    resources,
                    tree: Tree::default(),
                    motions: HashMap::new(),
                    layers: crate::render::canvas::Layers::default(),
                    shapes: crate::render::canvas::Shapes::default(),
                    glass: Vec::new(),
                    gauge: None,
                    tint: None,
                    floor: Id::new(),
                    spinners: HashMap::new(),
                    spinning: false,
                    round: None,
                    shaped: Default::default(),
                    faded: crate::render::canvas::Layer::default(),
                    faded_used: None,
                    stretched: crate::render::canvas::Layer::default(),
                    stretched_used: None,
                    drawn: None,
                    covered: false,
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
                    canvas.gauge = rect.map(|rect| Gauged { rect, placed: None });
                }
            }
            Step::Tint(rect) => {
                if let Some(canvas) = canvas.as_mut() {
                    canvas.tint = rect.map(|rect| Tinted {
                        rect,
                        placed: None,
                        untinted: false,
                    });
                }
            }
            Step::End => *canvas = None,
        }
    }
    if started && let Some(canvas) = canvas.as_ref() {
        tell_started(&canvas.object, now);
    }
    canvas.as_ref().map_or(Content::None, Canvas::content)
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

/// Lets go of a surface's canvas and its pictures as the surface goes.
/// The canvas object it holds holds the surface, so they would otherwise
/// keep each other.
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
            Step::Start { .. } | Step::Round(_) | Step::Gauge(_) | Step::Tint(_) => was,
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
    with_canvas(states, |canvas| match canvas.content() {
        Content::Shown(size) => Some(size),
        Content::Hidden | Content::None => None,
    })
    .flatten()
}

impl State {
    pub(crate) fn settle_canvases(&mut self, now: Instant) {
        self.shell.canvases.retain(Resource::is_alive);
        for surface in &self.shell.canvases {
            with_states(surface, |states| {
                with_canvas(states, |canvas| canvas.settle(now))
            });
        }
    }
}

/// How long a picture a canvas was drawn through is kept once it is not,
/// for what draws through it again soon, as a card opened again, to take
/// it up from cache without redrawing the whole group.
pub const PICTURES_KEPT_FOR: Duration = Duration::from_secs(10);

impl Canvas {
    fn pictures_until(&self) -> Option<Instant> {
        [self.drawn, self.faded_used, self.stretched_used]
            .into_iter()
            .flatten()
            .map(|used| used + PICTURES_KEPT_FOR)
            .chain(self.layers.until(PICTURES_KEPT_FOR))
            .min()
    }

    fn let_go_of_pictures(&mut self, now: Instant) {
        let gone = |used: Option<Instant>| {
            used.is_some_and(|used| now.saturating_duration_since(used) >= PICTURES_KEPT_FOR)
        };
        if gone(self.drawn) {
            self.layers = crate::render::canvas::Layers::default();
            self.shapes = crate::render::canvas::Shapes::default();
            self.shaped = Default::default();
            self.drawn = None;
        }
        if self.drawn.is_none() || gone(self.faded_used) {
            self.faded = crate::render::canvas::Layer::default();
            self.faded_used = None;
        }
        if self.drawn.is_none() || gone(self.stretched_used) {
            self.stretched = crate::render::canvas::Layer::default();
            self.stretched_used = None;
        }
        self.layers.let_go(now, PICTURES_KEPT_FOR);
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
                    with_canvas(states, |canvas| canvas.pictures_until())
                })
                .flatten()
            })
            .min()
    }

    /// Has the canvases let go of the pictures not drawn through lately.
    pub fn let_go_of_canvas_pictures(&self, now: Instant) {
        for surface in self.canvases.iter().filter(|surface| surface.is_alive()) {
            with_states(surface, |states| {
                with_canvas(states, |canvas| canvas.let_go_of_pictures(now))
            });
        }
    }

    /// Whether a node on any canvas is on its way somewhere.
    pub fn canvases_animating(&self) -> bool {
        self.canvases.iter().any(|surface| {
            surface.is_alive()
                && with_states(surface, |states| {
                    with_canvas(states, |canvas| canvas.animating())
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
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<MeridianCanvasManagerV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Manager(Arc::new(Shared::new())));
    }

    fn can_view(&self, client: &Client) -> bool {
        unsandboxed(client)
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
                let object = data_init.init(id, Object(surface.clone()));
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
                    add_pre_commit_hook(&surface, icons::ask_for_icons);
                    add_destruction_hook(&surface, let_go_of_canvas);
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
            meridian_canvas_manager_v1::Request::CreateFont {
                id,
                handle,
                path,
                index,
                coords,
            } => {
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
                if self.0.get().borrow().fonts.contains_key(&handle) {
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
            meridian_canvas_manager_v1::Request::CreateImage { id, handle, buffer } => {
                self.create_image(state, resource, (id, handle), &buffer, data_init);
            }
            meridian_canvas_manager_v1::Request::CaptureOutput {
                id,
                handle,
                output,
                paint_cursors,
            } => {
                if self.0.get().borrow().image_handle_used(handle) {
                    resource.post_error(
                        meridian_canvas_manager_v1::Error::HandleInUse,
                        format!("image {handle} exists"),
                    );
                    return;
                }
                let object = data_init.init(
                    id,
                    ImageObject {
                        handle,
                        resources: Arc::clone(&self.0),
                    },
                );
                self.picture_output(state, object, handle, &output, paint_cursors != 0);
            }
            meridian_canvas_manager_v1::Request::Destroy => {}
        }
    }
}

impl Manager {
    fn create_image(
        &self,
        state: &mut State,
        resource: &MeridianCanvasManagerV1,
        (id, handle): (New<MeridianCanvasImageV1>, u32),
        buffer: &WlBuffer,
        data_init: &mut DataInit<'_, State>,
    ) {
        if self.0.get().borrow().image_handle_used(handle) {
            resource.post_error(
                meridian_canvas_manager_v1::Error::HandleInUse,
                format!("image {handle} exists"),
            );
            return;
        }
        let image = match picture(state, buffer) {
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
                self.0.get().borrow_mut().images.insert(handle, image);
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
        self.0.get().borrow_mut().capturing.insert(handle);
        let resources = Arc::clone(&self.0);
        let made = Box::new(move |made: Result<Texture, &'static str>| {
            let mut kept = resources.get().borrow_mut();
            if !kept.capturing.remove(&handle) || !object.is_alive() {
                return;
            }
            match made {
                Ok(texture) => {
                    let (width, height) = texture.size();
                    kept.images.insert(
                        handle,
                        Image {
                            texture,
                            held: None,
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
        let face = state.fonts.open(&asked);
        let reading = face.is_none();
        self.0.get().borrow_mut().fonts.insert(handle, face);
        if !reading {
            return;
        }
        let resources = Arc::clone(&self.0);
        let told = object.clone();
        let read = state.fonts.read(
            asked,
            Box::new(move |state, opened| {
                if !told.is_alive() {
                    return;
                }
                match opened {
                    Ok(face) => {
                        resources
                            .get()
                            .borrow_mut()
                            .fonts
                            .insert(handle, Some(face));
                        state.queue_frame();
                    }
                    Err(reason) => told.failed(reason.to_string()),
                }
            }),
        );
        if let Err(error) = read {
            object.failed(format!("no thread reads it: {error}"));
        }
    }
}

fn picture(state: &mut State, buffer: &WlBuffer) -> Result<Option<Image>, VulkanError> {
    let renderer = &mut state.backend.gpu_mut().renderer;
    if let Some(dmabuf) = crate::dmabuf::dmabuf_of(buffer) {
        let texture = crate::renderer::import_dmabuf(renderer, dmabuf, false)?;
        let held = scene::Held::of(buffer.clone(), dmabuf.clone());
        return Ok(Some(Image {
            texture,
            held: Some(held),
        }));
    }
    let Some(texture) = scene::upload(renderer, buffer)? else {
        return Ok(None);
    };
    buffer.release();
    Ok(Some(Image {
        texture,
        held: None,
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
struct Object(WlSurface);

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
        match request {
            meridian_canvas_v1::Request::Copy {
                id,
                buffer,
                x,
                y,
                scale,
            } => {
                let copy = data_init.init(id, CopyObject);
                if scale == 0 {
                    resource.post_error(meridian_canvas_v1::Error::InvalidScale, "a scale of 0");
                    return;
                }
                let size = crate::shm::buffer_of(&buffer)
                    .map(crate::shm::ShmBuffer::size)
                    .or_else(|| crate::dmabuf::dmabuf_of(&buffer).map(crate::dmabuf::Dmabuf::size));
                let Some(size) = size.filter(|size| size.w > 0 && size.h > 0) else {
                    resource.post_error(
                        meridian_canvas_v1::Error::InvalidBuffer,
                        "the buffer is neither in shared memory nor on the GPU",
                    );
                    return;
                };
                let size = Size::<i32, Physical>::from((size.w, size.h));
                state.copy_canvas(&self.0, &copy, &buffer, Point::from((x, y)), scale, size);
            }
            meridian_canvas_v1::Request::Edit { edits } => {
                let mut too_large = false;
                pending(&self.0, |pending| {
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
                pending(&self.0, |pending| pending.0.push(Step::Round(radius)));
            }
            meridian_canvas_v1::Request::PullShut { serial, .. } => {
                state.pull_shut_asked(&self.0, Serial::from(serial));
            }
            meridian_canvas_v1::Request::PullOpen { serial, pulled, .. } => {
                let pulled = match pulled {
                    WEnum::Value(meridian_canvas_v1::Pulled::Search) => Pulled::Search,
                    WEnum::Value(meridian_canvas_v1::Pulled::ControlCenter) => Pulled::Center,
                    _ => return,
                };
                state.pull_open_asked(&self.0, Serial::from(serial), pulled);
            }
            meridian_canvas_v1::Request::Gauge {
                x,
                y,
                width,
                height,
            } => {
                let rect = (width > 0.0 && height > 0.0)
                    .then(|| Rectangle::new((x, y).into(), (width, height).into()));
                pending(&self.0, |pending| pending.0.push(Step::Gauge(rect)));
            }
            meridian_canvas_v1::Request::Tint {
                x,
                y,
                width,
                height,
            } => {
                let rect = (width > 0.0 && height > 0.0)
                    .then(|| Rectangle::new((x, y).into(), (width, height).into()));
                pending(&self.0, |pending| pending.0.push(Step::Tint(rect)));
            }
            meridian_canvas_v1::Request::LaunchFrom {
                serial,
                x,
                y,
                width,
                height,
            } => {
                let icon = Rectangle::new((x, y).into(), (width, height).into());
                state.launch_from(&self.0, Serial::from(serial), icon);
            }
            meridian_canvas_v1::Request::Destroy => {}
        }
    }

    fn destroyed(&self, _state: &mut State, _client: ClientId, _resource: &MeridianCanvasV1) {
        pending(&self.0, |pending| pending.0.push(Step::End));
    }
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
            assets: &gpu.assets,
            shape: None,
            stretch: Scale::from(1.0),
            drives: meridian_canvas::Drives::default(),
        };
        let renderer = &mut gpu.renderer;
        let elements = surface
            .is_alive()
            .then(|| {
                with_states(surface, |states| {
                    with_canvas(states, |canvas| {
                        crate::render::canvas::elements(canvas, renderer, spot, painting)
                    })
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
        self.resources.get().borrow_mut().fonts.remove(&self.handle);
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
        let mut resources = self.resources.get().borrow_mut();
        resources.images.remove(&self.handle);
        resources.capturing.remove(&self.handle);
    }
}

/// Keeps an image's texture alive with what draws it.
pub fn image_of(canvas: &Canvas, id: ImageId) -> Option<Image> {
    canvas.resources.get().borrow().image(id).cloned()
}

#[cfg(test)]
mod tests {
    use meridian_canvas::{Animation, Channel, Curve, NodeId};

    use super::pace;
    use crate::settings::Animations;

    #[test]
    fn asked_for_less_motion_a_fade_plays_and_a_pulse_or_a_move_rests() {
        let animation = |channel, curve| Animation {
            node: NodeId(std::num::NonZeroU32::MIN),
            channel,
            target: [1.0, 0.0, 0.0, 0.0],
            velocity: None,
            curve,
            cookie: 0,
        };
        let fade = animation(Channel::Opacity, Curve::Spring { response: 0.3 });
        let pulse = animation(
            Channel::Opacity,
            Curve::Sweep {
                span: [-0.7, 0.0, 0.0, 0.0],
                travel: 0.7,
                wait: 0.0,
            },
        );
        let slide = animation(Channel::Translation, Curve::Spring { response: 0.3 });
        let reduced = Animations {
            reduced: true,
            ..Animations::default()
        };
        assert!(pace(&fade, reduced).is_finite());
        assert!(pace(&pulse, reduced).is_infinite());
        assert!(pace(&slide, reduced).is_infinite());
        assert!(pace(&pulse, Animations::default()).is_finite());
    }
}
