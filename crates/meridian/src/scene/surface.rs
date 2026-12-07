//! What a client's surface shows, taken from its commits, and its
//! elements in the scene.
//!
//! A buffer is let go of, and its release point signaled, only once the
//! GPU is done reading it: a buffer in shared memory as soon as it is
//! copied onto the GPU, a buffer on the GPU once the surface moved on and
//! the last run drawing it was submitted, the run's fence going with it:
//! put on the dmabuf and into the release point. Shared memory is copied only where a
//! commit changed it; a buffer on the GPU is taken in once and kept while
//! its client cycles through it.

use std::{
    cell::RefCell,
    collections::VecDeque,
    os::fd::BorrowedFd,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use meridian_vulkan::{self as vulkan, Encoding, Region, Renderer, Texture, VulkanError};
use tracing::warn;
use wayland_server::{
    Resource,
    protocol::{wl_buffer::WlBuffer, wl_surface::WlSurface},
};

use super::{Content, Draw, Element, Held, History, Id, Sampled};
use crate::render::canvas::{Painting, Spot};
use crate::{
    alpha_modifier::multiplier_of,
    color::representation::{self, encoding_of},
    compositor::{
        BufferAssignment, Damage, Role, SurfaceAttributes, SurfaceData, TraversalAction,
        is_sync_subsurface, with_states, with_surface_tree_downward, with_surface_tree_upward,
    },
    dmabuf::{Dmabuf, WeakDmabuf, dmabuf_of},
    geometry::{Buffer, Logical, Physical, Point, Rectangle, Scale, Size, Transform},
    outputs::Output,
    shm,
    single_pixel::pixel_of,
    syncobj::{self, Release},
    user_data::ThreadBound,
    viewporter::{self, viewport_of},
};

/// Buffers on the GPU a surface keeps taken in, for a client cycling through
/// a few: a video decoder goes through as many as it holds references, and
/// taking one in again each time it comes round would be work for the GPU on
/// every frame.
const KEPT_IMPORTS: usize = 12;
/// The most pieces a surface's opaque area is kept in; the rest of its
/// region is drawn as translucent. Every piece is cut out of each frame's
/// damage, and a region may hold any number of rectangles, but it is only
/// a hint: less of it opaque is never drawn wrong.
const MAX_OPAQUE: usize = 32;

#[derive(Debug)]
struct Attached {
    buffer: WlBuffer,
    release: RefCell<Option<Release>>,
}

impl Drop for Attached {
    fn drop(&mut self) {
        self.buffer.release();
    }
}

#[derive(Debug)]
enum Kind {
    Memory,
    Gpu(Dmabuf),
    Pixel([f32; 4]),
    Canvas,
}

/// How a surface's buffer is shown: the part of it, in surface
/// coordinates, the size it is shown at, and, for a subsurface, where.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct View {
    pub src: Rectangle<f64, Logical>,
    pub dst: Size<i32, Logical>,
    pub offset: Point<i32, Logical>,
}

impl View {
    fn of(states: &SurfaceData, surface: Size<i32, Logical>, client_scale: f64) -> Self {
        let viewport = viewport_of(states);
        let src = viewport
            .src
            .unwrap_or_else(|| Rectangle::from_size(surface.to_f64()));
        // An X11 client scaled by Xwayland draws in its own pixels, which
        // its scale turns into the compositor's.
        let dst = viewport.size().unwrap_or_else(|| {
            Size::<f64, Logical>::from((
                f64::from(surface.w) / client_scale,
                f64::from(surface.h) / client_scale,
            ))
            .to_i32_round()
        });
        let offset = if states.role == Some(Role::Subsurface) {
            states.location
        } else {
            Point::default()
        };
        Self { src, dst, offset }
    }

    fn shown(&self, rect: Rectangle<i32, Logical>) -> Rectangle<f64, Logical> {
        let scale = Scale::from((
            f64::from(self.dst.w) / self.src.size.w,
            f64::from(self.dst.h) / self.src.size.h,
        ));
        let rect = rect.to_f64().downscale(scale);
        Rectangle::new(rect.loc + self.src.loc.to_size().to_point(), rect.size)
    }
}

type Kept = ThreadBound<RefCell<State>>;

#[derive(Debug)]
struct State {
    id: Id,
    attached: Option<Rc<Attached>>,
    kind: Option<Kind>,
    size: Size<i32, Buffer>,
    alpha: bool,
    scale: i32,
    transform: Transform,
    view: Option<View>,
    opaque: Vec<Rectangle<i32, Logical>>,
    history: Rc<History>,
    memory: Option<(Texture, u64)>,
    ahead: Option<Arc<shm::Ahead>>,
    drawn: Option<Instant>,
    imported: VecDeque<(WeakDmabuf, Encoding, Texture)>,
    encoding: Encoding,
}

impl State {
    fn new() -> Self {
        Self {
            id: Id::new(),
            attached: None,
            kind: None,
            size: Size::default(),
            alpha: true,
            scale: 1,
            transform: Transform::Normal,
            view: None,
            opaque: Vec::new(),
            history: Rc::new(History::default()),
            memory: None,
            ahead: None,
            drawn: None,
            imported: VecDeque::new(),
            encoding: Encoding::default(),
        }
    }

    fn unmap(&mut self) {
        self.attached = None;
        self.kind = None;
        self.view = None;
        self.opaque.clear();
        self.memory = None;
        self.ahead = None;
        self.imported.clear();
    }

    fn show_canvas(&mut self, states: &SurfaceData, size: Size<i32, Logical>, client_scale: f64) {
        self.attached = None;
        self.memory = None;
        self.ahead = None;
        self.imported.clear();
        self.kind = Some(Kind::Canvas);
        self.size = Size::from((size.w, size.h));
        self.alpha = true;
        self.scale = 1;
        self.transform = Transform::Normal;
        let mut attributes = states.cached_state.get::<SurfaceAttributes>();
        let attributes = attributes.current();
        attributes.damage.clear();
        let view = View::of(states, size, client_scale);
        self.view = Some(view);
        self.opaque = opaque_of(true, attributes, view.dst);
    }

    fn yuv(&self) -> Option<bool> {
        match &self.kind {
            Some(Kind::Gpu(dmabuf)) => {
                Some(vulkan::format_of(dmabuf.format().fourcc).is_some_and(|format| format.yuv))
            }
            Some(Kind::Memory | Kind::Pixel(_)) => Some(false),
            Some(Kind::Canvas) | None => None,
        }
    }

    fn surface_size(&self) -> Size<i32, Logical> {
        self.size.to_logical(self.scale, self.transform)
    }

    fn update(&mut self, states: &SurfaceData, client_scale: f64) {
        let mut attributes = states.cached_state.get::<SurfaceAttributes>();
        let attributes = attributes.current();
        let new_buffer = match attributes.buffer.take() {
            Some(BufferAssignment::NewBuffer(buffer)) => {
                let release = syncobj::take_release(states);
                self.ahead = shm::take_read_ahead(states);
                let Some((kind, size, alpha)) = kind_of(&buffer) else {
                    warn!("a client attached a buffer that cannot be shown");
                    self.unmap();
                    return;
                };
                self.kind = Some(kind);
                self.size = size;
                self.alpha = alpha;
                self.scale = attributes.buffer_scale.max(1);
                self.transform = attributes.buffer_transform;
                self.encoding = encoding_of(states);
                self.attached = Some(Rc::new(Attached {
                    buffer,
                    release: RefCell::new(release),
                }));
                true
            }
            Some(BufferAssignment::Removed) => {
                self.unmap();
                return;
            }
            None => false,
        };
        if self.kind.is_none() {
            return;
        }
        let surface = self.surface_size();
        let view = View::of(states, surface, client_scale);
        let view_changed = self.view.replace(view) != Some(view);
        if new_buffer {
            let whole = Rectangle::from_size(self.size);
            let damage = attributes
                .damage
                .drain(..)
                .filter_map(|damage| {
                    match damage {
                        Damage::Buffer(rect) => rect,
                        Damage::Surface(rect) => view.shown(rect).to_i32_up().to_buffer(
                            self.scale,
                            self.transform,
                            &surface,
                        ),
                    }
                    .intersection(whole)
                })
                .collect();
            self.history.changed(damage);
        }
        if new_buffer || view_changed {
            self.opaque = opaque_of(self.alpha, attributes, view.dst);
        }
    }

    fn texture(&mut self, renderer: &mut Renderer) -> Result<Option<Texture>, VulkanError> {
        self.drawn = Some(Instant::now());
        match &self.kind {
            Some(Kind::Memory) => {
                if let Some((texture, _)) = &self.memory
                    && !texture.on(renderer.device())
                {
                    self.memory = None;
                }
                let count = self.history.count();
                if let Some((texture, uploaded)) = &self.memory
                    && *uploaded == count
                    && self.attached.is_none()
                {
                    return Ok(Some(texture.clone()));
                }
                let Some(attached) = self.attached.take() else {
                    return Ok(self.memory.as_ref().map(|(texture, _)| texture.clone()));
                };
                let changed = self
                    .memory
                    .as_ref()
                    .and_then(|(_, uploaded)| self.history.since(*uploaded));
                let reused = self.memory.take().map(|(texture, _)| texture);
                let read = self
                    .ahead
                    .take()
                    .and_then(|ahead| ahead.take(&attached.buffer))
                    .filter(|read| {
                        read.staged.on(renderer.device())
                            && read.makes(reused.as_ref(), changed.as_deref())
                    });
                let texture = match read {
                    Some(read) => copy_read(renderer, read, reused)?,
                    None => copy_memory(renderer, &attached.buffer, reused, changed)?,
                };
                // Copied: the client may draw into it again.
                drop(attached);
                self.memory = texture.clone().map(|texture| (texture, count));
                Ok(texture)
            }
            Some(Kind::Gpu(dmabuf)) => {
                self.imported
                    .retain(|(_, _, texture)| texture.on(renderer.device()));
                let weak = dmabuf.weak();
                if let Some((_, _, texture)) = self
                    .imported
                    .iter()
                    .find(|(kept, encoding, _)| *kept == weak && *encoding == self.encoding)
                {
                    return Ok(Some(texture.clone()));
                }
                let preimported = self
                    .attached
                    .as_ref()
                    .and_then(|attached| crate::dmabuf::take_imported(&attached.buffer))
                    .filter(|texture| {
                        self.encoding == vulkan::Encoding::default()
                            && texture.on(renderer.device())
                    });
                let texture = match preimported {
                    Some(texture) => texture,
                    None => {
                        crate::renderer::import_encoded(renderer, dmabuf, false, self.encoding)?
                    }
                };
                self.imported.retain(|(kept, _, _)| !kept.is_gone());
                if self.imported.len() >= KEPT_IMPORTS {
                    self.imported.pop_front();
                }
                self.imported
                    .push_back((weak, self.encoding, texture.clone()));
                Ok(Some(texture))
            }
            Some(Kind::Pixel(_) | Kind::Canvas) | None => Ok(None),
        }
    }
}

fn kind_of(buffer: &WlBuffer) -> Option<(Kind, Size<i32, Buffer>, bool)> {
    if let Some(rgba) = pixel_of(buffer) {
        return Some((Kind::Pixel(rgba), Size::from((1, 1)), rgba[3] < 1.0));
    }
    if let Some(dmabuf) = dmabuf_of(buffer) {
        let alpha = vulkan::format_of(dmabuf.format().fourcc).is_none_or(|format| format.alpha);
        let size = dmabuf.size();
        return Some((Kind::Gpu(dmabuf.clone()), size, alpha));
    }
    let shm = shm::buffer_of(buffer)?;
    let alpha = vulkan::format_of(shm.fourcc()).is_none_or(|format| format.alpha);
    Some((Kind::Memory, shm.size(), alpha))
}

fn opaque_of(
    alpha: bool,
    attributes: &SurfaceAttributes,
    dst: Size<i32, Logical>,
) -> Vec<Rectangle<i32, Logical>> {
    let whole = Rectangle::from_size(dst);
    if !alpha {
        return vec![whole];
    }
    let Some(region) = &attributes.opaque_region else {
        return Vec::new();
    };
    region
        .rects()
        .filter_map(|rect| rect.intersection(whole))
        .filter(|rect| !rect.is_empty())
        .take(MAX_OPAQUE)
        .collect()
}

fn copy_memory(
    renderer: &mut Renderer,
    buffer: &WlBuffer,
    reused: Option<Texture>,
    changed: Option<Vec<Rectangle<i32, Buffer>>>,
) -> Result<Option<Texture>, VulkanError> {
    let Some(shm) = shm::buffer_of(buffer) else {
        return Ok(None);
    };
    let size = shm.size();
    let (width, height) = (size.w.unsigned_abs(), size.h.unsigned_abs());
    let fits = reused.filter(|texture| {
        texture.size() == (width, height) && texture.format().fourcc == shm.fourcc()
    });
    let copied = match (fits, changed) {
        (Some(texture), Some(changed)) => {
            let regions: Vec<Region> = changed
                .iter()
                .map(|rect| Region {
                    x: rect.loc.x.max(0) as u32,
                    y: rect.loc.y.max(0) as u32,
                    width: rect.size.w.max(0) as u32,
                    height: rect.size.h.max(0) as u32,
                })
                .collect();
            renderer
                .upload_pixels(&texture, &mut shm.pixels(), shm.stride(), &regions)
                .map(|()| texture)
        }
        _ => renderer.import_pixels(
            &mut shm.pixels(),
            shm.fourcc(),
            (width, height),
            shm.stride(),
            false,
        ),
    };
    match copied {
        Ok(texture) => Ok(Some(texture)),
        Err(error @ VulkanError::Unreadable(_)) => {
            shm::refuse(buffer, &error);
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

fn copy_read(
    renderer: &mut Renderer,
    read: shm::Read,
    reused: Option<Texture>,
) -> Result<Option<Texture>, VulkanError> {
    match reused.filter(|texture| read.staged.fits(texture)) {
        Some(texture) => renderer
            .upload_staged(&texture, read.staged)
            .map(|()| Some(texture)),
        None => renderer.import_staged(read.staged, false).map(Some),
    }
}

fn state_of(states: &SurfaceData) -> &RefCell<State> {
    states
        .data_map
        .get_or_insert(|| Kept::new(RefCell::new(State::new())))
}

/// Takes in a surface's commit and those of the synced subsurfaces under
/// it, which apply with it; `client_scale` is its client's, as Xwayland
/// scales X11 clients. Canvas animations move as `animations` say.
pub fn committed(surface: &WlSurface, client_scale: f64, animations: crate::settings::Animations) {
    if is_sync_subsurface(surface) {
        return;
    }
    let now = Instant::now();
    with_surface_tree_upward(
        surface,
        &(),
        |_, _, ()| TraversalAction::DoChildren(()),
        |_, states, ()| {
            let content = crate::canvas::committed(states, now, animations);
            let mut state = state_of(states).borrow_mut();
            match content {
                crate::canvas::Content::None => {
                    // A canvas gone leaves the surface showing nothing,
                    // unless the same commit gives it a buffer.
                    if matches!(state.kind, Some(Kind::Canvas)) {
                        state.unmap();
                    }
                    state.update(states, client_scale);
                }
                crate::canvas::Content::Hidden => state.unmap(),
                crate::canvas::Content::Shown(size) => {
                    state.show_canvas(states, size, client_scale);
                }
            }
            let buffer = state.kind.is_some().then(|| state.surface_size());
            viewporter::check(states, buffer);
            let yuv = state.yuv();
            representation::check(states, yuv);
        },
        |_, _, ()| true,
    );
}

/// The id a surface's element is drawn by.
pub fn id(surface: &WlSurface) -> Id {
    with_states(surface, id_of)
}

/// The same, from the surface's states, as a walk of its tree has them.
pub fn id_of(states: &SurfaceData) -> Id {
    state_of(states).borrow().id
}

/// Whether a surface shows a buffer.
pub fn is_mapped(surface: &WlSurface) -> bool {
    with_states(surface, |states| {
        states
            .data_map
            .get::<Kept>()
            .is_some_and(|state| state.borrow().kind.is_some())
    })
}

/// How a surface shows its buffer; none while it shows none.
pub fn view(surface: &WlSurface) -> Option<View> {
    with_states(surface, view_of)
}

/// The same, from the surface's states, as a walk of its tree has them.
pub fn view_of(states: &SurfaceData) -> Option<View> {
    states
        .data_map
        .get::<Kept>()
        .and_then(|state| state.borrow().view)
}

/// What a surface and the subsurfaces it shows cover, its origin at
/// `location`.
pub fn bbox(surface: &WlSurface, location: Point<i32, Logical>) -> Rectangle<i32, Logical> {
    let mut covered = Rectangle::new(location, Size::default());
    with_surface_tree_downward(
        surface,
        &location,
        |_, states, location| match view_of(states) {
            Some(view) => {
                let at = *location + view.offset;
                covered = covered.merge(Rectangle::new(at, view.dst));
                TraversalAction::DoChildren(at)
            }
            None => TraversalAction::SkipChildren,
        },
        |_, _, _| {},
        |_, _, _| true,
    );
    covered
}

/// The topmost surface of a tree, its origin at `location`, whose input
/// region holds `point`, and where that surface's origin is.
pub fn under(
    surface: &WlSurface,
    point: Point<f64, Logical>,
    location: Point<i32, Logical>,
) -> Option<(WlSurface, Point<i32, Logical>)> {
    let found = RefCell::new(None);
    // Topmost first: the walk ends at the first surface holding the point.
    with_surface_tree_downward(
        surface,
        &location,
        |_, states, location| match view_of(states) {
            Some(view) => TraversalAction::DoChildren(*location + view.offset),
            None => TraversalAction::SkipChildren,
        },
        |surface, states, location| {
            let Some(view) = view_of(states) else {
                return;
            };
            let at = *location + view.offset;
            let within = point - at.to_f64();
            if !Rectangle::from_size(view.dst).to_f64().contains(within) {
                return;
            }
            let mut attributes = states.cached_state.get::<SurfaceAttributes>();
            let takes = attributes
                .current()
                .input_region
                .as_ref()
                .is_none_or(|region| region.contains(within.to_i32_floor()));
            if takes {
                *found.borrow_mut() = Some((surface.clone(), at));
            }
        },
        |_, _, _| found.borrow().is_none(),
    );
    found.into_inner()
}

/// Tells the surfaces of a tree whether they show on `output`, of which
/// `overlap` is what shows, from the tree's origin: entered where a
/// surface overlaps it, left where none does or the surface shows nothing.
pub fn shown_on(output: &Output, overlap: Option<Rectangle<i32, Logical>>, surface: &WlSurface) {
    with_surface_tree_downward(
        surface,
        &Some(Point::default()),
        // Surfaces under one that shows nothing show nothing either, but
        // are still walked to be told they left.
        |_, states, location| {
            TraversalAction::DoChildren(
                location.and_then(|location| Some(location + view_of(states)?.offset)),
            )
        },
        |surface, states, location| {
            let shown = location.zip(view_of(states)).zip(overlap).is_some_and(
                |((location, view), overlap)| {
                    overlap.overlaps(Rectangle::new(location + view.offset, view.dst))
                },
            );
            if shown {
                output.enter(surface);
            } else {
                output.leave(surface);
            }
        },
        |_, _, _| true,
    );
}

/// Drops all cached GPU textures and canvas pictures held by `surface` and its
/// subsurface tree so an old logical device can be released cleanly.
pub fn drop_gpu_caches(surface: &WlSurface) {
    with_surface_tree_downward(
        surface,
        &(),
        |_, _, ()| TraversalAction::DoChildren(()),
        |_, states, ()| {
            if let Some(kept) = states.data_map.get::<Kept>() {
                let mut state = kept.borrow_mut();
                if let Some(attached) = &state.attached {
                    drop(crate::dmabuf::take_imported(&attached.buffer));
                }
                state.memory = None;
                state.imported.clear();
                state.ahead = None;
            }
            crate::canvas::drop_gpu_caches(states);
        },
        |_, _, ()| true,
    );
}

/// Lets every surface of a tree draw its next frame: the frame callbacks
/// they committed are done, at `time` as Wayland's wrapping milliseconds.
pub fn frame_done(surface: &WlSurface, time: Duration) {
    let time = time.as_millis() as u32;
    with_surface_tree_downward(
        surface,
        &(),
        |_, _, ()| TraversalAction::DoChildren(()),
        |_, states, ()| {
            let mut attributes = states.cached_state.get::<SurfaceAttributes>();
            for callback in attributes.current().frame_callbacks.drain(..) {
                callback.done(time);
            }
        },
        |_, _, ()| true,
    );
}

/// Whether a frame drew what a surface shows since `since`; from its
/// states.
pub fn drawn_since(states: &SurfaceData, since: Instant) -> bool {
    states
        .data_map
        .get::<Kept>()
        .and_then(|state| state.borrow().drawn)
        .is_some_and(|drawn| drawn >= since)
}

/// Whether what a surface shows hides all of `rect`, in its own
/// coordinates; from its states, as a walk of its tree has them.
pub fn hides(states: &SurfaceData, rect: Rectangle<i32, Logical>) -> bool {
    states.data_map.get::<Kept>().is_some_and(|state| {
        state
            .borrow()
            .opaque
            .iter()
            .any(|opaque| opaque.contains_rect(rect))
    })
}

/// Keeps a client's buffer from it until the frame drawing the element
/// that holds it is fenced.
#[derive(Clone)]
pub struct ClientBuffer {
    keep: Rc<Attached>,
    /// The client's dmabuf backing the element, eligible for direct plane
    /// scanout without GPU compositing.
    pub dmabuf: Dmabuf,
    /// How it holds its colors, if it is YUV.
    pub encoding: Encoding,
}

impl ClientBuffer {
    /// Keeps `buffer`, of `dmabuf`, from its client until every holder is
    /// gone, the frames drawing it fenced.
    pub fn of(buffer: WlBuffer, dmabuf: Dmabuf) -> Self {
        Self {
            keep: Rc::new(Attached {
                buffer,
                release: RefCell::new(None),
            }),
            dmabuf,
            encoding: Encoding::default(),
        }
    }
}

/// The client's buffer `element` shows, which a plane may show as it is.
pub fn client_buffer<T>(element: &Element<T>) -> Option<&ClientBuffer> {
    element.held.as_ref()?.downcast_ref()
}

/// A buffer in shared memory copied onto the GPU anew; none when it is not
/// one, or its file cannot be read, which ends its client.
///
/// # Errors
/// When the GPU refuses the texture.
pub fn upload(renderer: &mut Renderer, buffer: &WlBuffer) -> Result<Option<Texture>, VulkanError> {
    copy_memory(renderer, buffer, None, None)
}

impl vulkan::Fenced for ClientBuffer {
    fn fenced(&self, sync_file: BorrowedFd<'_>) -> bool {
        let mut release = self.keep.release.borrow_mut();
        let Some(release) = release.as_mut() else {
            return true;
        };
        match sync_file.try_clone_to_owned() {
            Ok(fence) => {
                release.after(fence);
                true
            }
            Err(error) => {
                warn!("a buffer waits for the GPU to end without its fence: {error}");
                false
            }
        }
    }
}

impl std::fmt::Debug for ClientBuffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ClientBuffer")
    }
}

/// The elements of a surface and its subsurfaces at `location`, topmost
/// first, at `scale`, faded to `alpha`. Once the surface is destroyed, as
/// its client quits, its subsurfaces are forgotten, and only what it shows
/// itself is left to draw its way out with.
pub fn elements(
    renderer: &mut Renderer,
    surface: &WlSurface,
    location: Point<f64, Physical>,
    scale: Scale<f64>,
    alpha: f32,
    painting: Painting<'_>,
) -> Vec<Element<Texture>> {
    let mut elements = Vec::new();
    if !surface.is_alive() {
        with_states(surface, |states| {
            if let Some(state) = states.data_map.get::<Kept>() {
                let drawn = (location, scale, alpha, painting);
                elements_of(
                    &mut state.borrow_mut(),
                    states,
                    renderer,
                    drawn,
                    &mut elements,
                );
            }
        });
        return elements;
    }
    with_surface_tree_downward(
        surface,
        &location,
        |_, states, location| match states
            .data_map
            .get::<Kept>()
            .and_then(|state| state.borrow().view)
        {
            Some(view) => {
                TraversalAction::DoChildren(*location + view.offset.to_f64().to_physical(scale))
            }
            None => TraversalAction::SkipChildren,
        },
        |_, states, location| {
            let Some(state) = states.data_map.get::<Kept>() else {
                return;
            };
            let multiplier = multiplier_of(states);
            let drawn = (*location, scale, alpha * multiplier, painting);
            elements_of(
                &mut state.borrow_mut(),
                states,
                renderer,
                drawn,
                &mut elements,
            );
        },
        |_, _, _| true,
    );
    elements
}

fn elements_of(
    state: &mut State,
    states: &SurfaceData,
    renderer: &mut Renderer,
    (location, scale, alpha, painting): (Point<f64, Physical>, Scale<f64>, f32, Painting<'_>),
    elements: &mut Vec<Element<Texture>>,
) {
    if matches!(state.kind, Some(Kind::Canvas)) {
        let Some(view) = state.view else {
            return;
        };
        let spot = Spot {
            origin: location + view.offset.to_f64().to_physical(scale),
            scale,
            alpha,
        };
        if let Some(drawn) =
            crate::canvas::with_canvas(states, |canvas| canvas.elements(renderer, spot, painting))
        {
            state.drawn = Some(Instant::now());
            elements.extend(drawn);
        }
        return;
    }
    match element_of(state, renderer, location, scale, alpha, painting.area) {
        Ok(Some(element)) => elements.push(element),
        Err(error) if !error.is_device_lost() => warn!("a surface cannot be drawn: {error}"),
        Ok(None) | Err(_) => {}
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Snapped {
    geometry: Rectangle<i32, Physical>,
    shown: Size<f64, Physical>,
    src: Option<Rectangle<f64, Buffer>>,
}

fn snap_output_overshoot(
    location: Point<f64, Physical>,
    geometry: Rectangle<i32, Physical>,
    shown: Size<f64, Physical>,
    area: Option<Rectangle<i32, Physical>>,
    src: Option<(Rectangle<f64, Buffer>, Transform)>,
) -> Snapped {
    let unchanged = Snapped {
        geometry,
        shown,
        src: src.map(|(rect, _)| rect),
    };
    let Some(area) = area else {
        return unchanged;
    };
    let at_origin = (location.x - f64::from(area.loc.x)).abs() <= f64::EPSILON
        && (location.y - f64::from(area.loc.y)).abs() <= f64::EPSILON;
    let within_one = at_origin
        && geometry.loc == area.loc
        && shown.w >= f64::from(area.size.w)
        && shown.h >= f64::from(area.size.h)
        && (area.size.w..=area.size.w + 1).contains(&geometry.size.w)
        && (area.size.h..=area.size.h + 1).contains(&geometry.size.h);
    if !within_one {
        return unchanged;
    }
    let cropped = src.map(|(rect, transform)| {
        let turned = transform.transform_size(rect.size);
        let matches_overshoot = geometry.size != area.size
            && (turned.w - f64::from(geometry.size.w)).abs() <= f64::EPSILON
            && (turned.h - f64::from(geometry.size.h)).abs() <= f64::EPSILON;
        if !matches_overshoot {
            return rect;
        }
        let visible = transform
            .invert()
            .transform_rect_in(Rectangle::from_size(area.size), &geometry.size);
        Rectangle::new(
            rect.loc
                + Point::<f64, Buffer>::from((f64::from(visible.loc.x), f64::from(visible.loc.y))),
            Size::<f64, Buffer>::from((f64::from(visible.size.w), f64::from(visible.size.h))),
        )
    });
    Snapped {
        geometry: area,
        shown: area.size.to_f64(),
        src: cropped,
    }
}

fn element_of(
    state: &mut State,
    renderer: &mut Renderer,
    location: Point<f64, Physical>,
    scale: Scale<f64>,
    alpha: f32,
    area: Option<Rectangle<i32, Physical>>,
) -> Result<Option<Element<Texture>>, VulkanError> {
    let Some(view) = state.view else {
        return Ok(None);
    };
    let location = location + view.offset.to_f64().to_physical(scale);
    let shown = view.dst.to_f64().to_physical(scale);
    let origin = location.to_i32_round();
    let size = ((shown.to_point() + location).to_i32_round() - origin).to_size();
    let raw_geometry = Rectangle::new(origin, size);
    let raw_src = (!matches!(state.kind, Some(Kind::Pixel(_)))).then(|| {
        view.src.to_buffer(
            f64::from(state.scale),
            state.transform,
            &state.surface_size().to_f64(),
        )
    });
    let Snapped {
        geometry,
        shown,
        src: snapped_src,
    } = snap_output_overshoot(
        location,
        raw_geometry,
        shown,
        area,
        raw_src.map(|rect| (rect, state.transform)),
    );
    let draw = if let Some(Kind::Pixel(color)) = state.kind {
        Draw::Solid(color)
    } else {
        let Some(image) = state.texture(renderer)? else {
            return Ok(None);
        };
        let src = snapped_src.expect("texture surface carries a source rectangle");
        Draw::Texture(Sampled {
            image,
            src,
            transform: state.transform,
            content: Some(Content::of_surface(&state.history)),
        })
    };
    let mut element = Element::new(state.id, geometry, draw);
    element.alpha = alpha;
    if alpha >= 1.0 {
        let margin = match &element.draw {
            Draw::Texture(sampled) => {
                let texels = state.transform.transform_size(sampled.src.size);
                super::texel_margin((shown.w / texels.w, shown.h / texels.h))
            }
            _ => (0.0, 0.0),
        };
        element.opaque = state
            .opaque
            .iter()
            .filter_map(|rect| {
                let rect = rect.to_f64();
                let loc = rect.loc.to_physical(scale) + location;
                super::opaque_within(Rectangle::new(loc, rect.size.to_physical(scale)), margin)
            })
            .filter_map(|rect| rect.intersection(geometry))
            .collect();
    }
    if let Some(Kind::Gpu(dmabuf)) = &state.kind
        && let Some(attached) = &state.attached
    {
        element.held = Some(Held::new(ClientBuffer {
            keep: Rc::clone(attached),
            dmabuf: dmabuf.clone(),
            encoding: state.encoding,
        }));
    }
    Ok(Some(element))
}

#[cfg(test)]
mod tests {
    use crate::compositor::{RectangleKind, RegionAttributes};

    use super::*;

    fn logical(x: i32, y: i32, w: i32, h: i32) -> Rectangle<i32, Logical> {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    #[test]
    fn a_buffer_without_alpha_is_opaque_whole_whatever_its_region_says() {
        let attributes = SurfaceAttributes::default();
        assert_eq!(
            opaque_of(false, &attributes, (40, 30).into()),
            vec![logical(0, 0, 40, 30)]
        );
        assert!(opaque_of(true, &attributes, (40, 30).into()).is_empty());
    }

    #[test]
    fn an_opaque_region_adds_and_subtracts_in_order_cut_to_the_surface() {
        let attributes = SurfaceAttributes {
            opaque_region: Some(RegionAttributes::from_ops([
                (RectangleKind::Add, logical(-10, 0, 60, 30)),
                (RectangleKind::Subtract, logical(10, 10, 10, 10)),
                (RectangleKind::Add, logical(12, 12, 2, 2)),
            ])),
            ..SurfaceAttributes::default()
        };
        let opaque = opaque_of(true, &attributes, (40, 30).into());
        let area: i32 = opaque.iter().map(|rect| rect.size.w * rect.size.h).sum();
        assert_eq!(area, 40 * 30 - 100 + 4);
        assert!(
            opaque
                .iter()
                .all(|rect| logical(0, 0, 40, 30).contains_rect(*rect))
        );
        assert!(!opaque.iter().any(|rect| rect.contains((15, 15))));
        assert!(opaque.iter().any(|rect| rect.contains((12, 12))));
    }

    #[test]
    fn a_region_of_many_rectangles_is_opaque_in_a_few_pieces_within_it() {
        let mut rects: Vec<(RectangleKind, Rectangle<i32, Logical>)> = (0..100_000)
            .map(|at| (RectangleKind::Add, logical(at % 400, at / 400, 1, 1)))
            .collect();
        rects.push((RectangleKind::Subtract, logical(0, 0, 10, 1)));
        let attributes = SurfaceAttributes {
            opaque_region: Some(RegionAttributes::from_ops(rects)),
            ..SurfaceAttributes::default()
        };
        let opaque = opaque_of(true, &attributes, (400, 300).into());
        assert!(!opaque.is_empty());
        assert!(opaque.len() <= MAX_OPAQUE, "{} pieces", opaque.len());
        assert!(
            opaque
                .iter()
                .all(|rect| logical(10, 0, 390, 300).contains_rect(*rect)
                    || logical(0, 1, 400, 299).contains_rect(*rect))
        );
    }

    #[test]
    fn surface_damage_lands_in_the_part_of_the_buffer_a_viewport_shows() {
        let view = View {
            src: Rectangle::new((100.0, 50.0).into(), (200.0, 100.0).into()),
            dst: (400, 200).into(),
            offset: Point::default(),
        };
        assert_eq!(
            view.shown(logical(40, 20, 40, 20)),
            Rectangle::new((120.0, 60.0).into(), (20.0, 10.0).into())
        );
    }

    #[test]
    fn fractional_scale_overshoot_snaps_to_exact_output_for_1_to_1_and_opacity() {
        let zero = Point::<f64, Physical>::default();
        let area_2880 = Rectangle::<i32, Physical>::from_size((2880, 1800).into());
        let shown_2880 = Size::<f64, Physical>::from((1646.0 * 1.75, 1029.0 * 1.75));
        let raw_2880 = Rectangle::from_size((2881, 1801).into());

        // Native 2880x1800 buffer keeps its full source and zero texel margin.
        let native_src = Rectangle::<f64, Buffer>::from_size((2880.0, 1800.0).into());
        let snapped = snap_output_overshoot(
            zero,
            raw_2880,
            shown_2880,
            Some(area_2880),
            Some((native_src, Transform::Normal)),
        );
        assert_eq!(snapped.geometry, area_2880);
        assert_eq!(snapped.shown, (2880.0, 1800.0).into());
        assert_eq!(snapped.src, Some(native_src));
        assert_eq!(
            super::super::texel_margin((snapped.shown.w / 2880.0, snapped.shown.h / 1800.0)),
            (0.0, 0.0)
        );

        // 2881x1801 overshot buffer crops 1 texel along the inverse transform.
        let turned_src = Rectangle::<f64, Buffer>::from_size((1801.0, 2881.0).into());
        let snapped = snap_output_overshoot(
            zero,
            raw_2880,
            shown_2880,
            Some(area_2880),
            Some((turned_src, Transform::_270)),
        );
        assert_eq!(snapped.geometry, area_2880);
        let cropped = snapped.src.expect("cropped source");
        assert_eq!(
            Transform::_270.transform_size(cropped.size),
            Size::from((2880.0, 1800.0))
        );

        // 2560x1440 at 1.75 rounds to 2560x1440 yet carries subpixel overshoot.
        let area_1440 = Rectangle::<i32, Physical>::from_size((2560, 1440).into());
        let shown_1440 = Size::<f64, Physical>::from((1463.0 * 1.75, 823.0 * 1.75));
        let snapped = snap_output_overshoot(zero, area_1440, shown_1440, Some(area_1440), None);
        assert_eq!(snapped.geometry, area_1440);
        assert_eq!(snapped.shown, (2560.0, 1440.0).into());

        // Sliding surfaces away from the origin keep their unclipped geometry.
        let shifted = Point::<f64, Physical>::from((0.25, 0.0));
        let snapped = snap_output_overshoot(shifted, raw_2880, shown_2880, Some(area_2880), None);
        assert_eq!(snapped.geometry, raw_2880);
    }
}
