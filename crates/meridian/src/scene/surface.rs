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

#![expect(unsafe_code, reason = "shared memory is read through a raw pointer")]

use std::{
    cell::RefCell,
    os::fd::{AsFd, BorrowedFd, OwnedFd},
    rc::Rc,
};

use meridian_vulkan::{self as vulkan, Region, Renderer, Texture, VulkanError};
use smithay::{
    backend::allocator::{
        Buffer as _,
        dmabuf::{Dmabuf, WeakDmabuf},
    },
    output::Output,
    reexports::wayland_server::{
        Resource,
        protocol::{wl_buffer::WlBuffer, wl_surface::WlSurface},
    },
    utils::{Buffer, Logical, Physical, Point, Rectangle, Scale, Size, Transform},
    wayland::{
        alpha_modifier::AlphaModifierSurfaceCachedState,
        compositor::{
            BufferAssignment, Damage, RectangleKind, SUBSURFACE_ROLE, SubsurfaceCachedState,
            SurfaceAttributes, SurfaceData, TraversalAction, is_sync_subsurface, with_states,
            with_surface_tree_downward, with_surface_tree_upward,
        },
        dmabuf::get_dmabuf,
        drm_syncobj::{DrmSyncPoint, DrmSyncobjCachedState},
        shm::{shm_format_to_fourcc, with_buffer_contents},
        single_pixel_buffer::get_single_pixel_buffer,
        viewporter::{self, ViewportCachedState},
    },
};
use tracing::warn;

use super::{Content, Draw, Element, History, Id, Sampled};

/// Buffers on the GPU a surface keeps taken in, for a client cycling
/// through a few.
const KEPT_IMPORTS: usize = 4;

#[derive(Debug)]
struct Attached {
    buffer: WlBuffer,
    release: Option<DrmSyncPoint>,
    fence: RefCell<Option<OwnedFd>>,
}

impl Drop for Attached {
    fn drop(&mut self) {
        self.buffer.release();
        let Some(release) = &self.release else {
            return;
        };
        let signalled = match self.fence.borrow().as_ref() {
            Some(fence) => release.import_sync_file(fence.as_fd()),
            None => release.signal(),
        };
        if let Err(error) = signalled {
            warn!("a buffer's release point was not signalled: {error}");
        }
    }
}

#[derive(Debug)]
enum Kind {
    Memory,
    Gpu(Dmabuf),
    Pixel([f32; 4]),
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
        viewporter::ensure_viewport_valid(states, surface);
        let mut viewport = states.cached_state.get::<ViewportCachedState>();
        let viewport = viewport.current();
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
        let offset = if states.role == Some(SUBSURFACE_ROLE) {
            states
                .cached_state
                .get::<SubsurfaceCachedState>()
                .current()
                .location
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
    imported: Vec<(WeakDmabuf, Texture)>,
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
            imported: Vec::new(),
        }
    }

    fn unmap(&mut self) {
        self.attached = None;
        self.kind = None;
        self.view = None;
        self.opaque.clear();
        self.memory = None;
        self.imported.clear();
    }

    fn surface_size(&self) -> Size<i32, Logical> {
        self.size.to_logical(self.scale, self.transform)
    }

    fn update(&mut self, states: &SurfaceData, client_scale: f64) {
        let mut syncobj = states.cached_state.get::<DrmSyncobjCachedState>();
        let syncobj = syncobj.current();
        let mut attributes = states.cached_state.get::<SurfaceAttributes>();
        let attributes = attributes.current();
        let new_buffer = match attributes.buffer.take() {
            Some(BufferAssignment::NewBuffer(buffer)) => {
                let Some((kind, size, alpha)) = kind_of(&buffer) else {
                    warn!("a client attached a buffer that cannot be shown");
                    self.unmap();
                    return;
                };
                self.kind = Some(kind);
                self.size = size;
                self.alpha = alpha;
                self.scale = attributes.buffer_scale.max(1);
                self.transform = attributes.buffer_transform.into();
                syncobj.acquire_point = None;
                self.attached = Some(Rc::new(Attached {
                    buffer,
                    release: syncobj.release_point.take(),
                    fence: RefCell::default(),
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
        match &self.kind {
            Some(Kind::Memory) => {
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
                let texture = copy_memory(renderer, &attached.buffer, reused, changed)?;
                // Copied: the client may draw into it again.
                drop(attached);
                self.memory = texture.clone().map(|texture| (texture, count));
                Ok(texture)
            }
            Some(Kind::Gpu(dmabuf)) => {
                let weak = dmabuf.weak();
                if let Some((_, texture)) = self.imported.iter().find(|(kept, _)| *kept == weak) {
                    return Ok(Some(texture.clone()));
                }
                let texture = import(renderer, dmabuf)?;
                self.imported.retain(|(kept, _)| !kept.is_gone());
                if self.imported.len() >= KEPT_IMPORTS {
                    self.imported.remove(0);
                }
                self.imported.push((weak, texture.clone()));
                Ok(Some(texture))
            }
            Some(Kind::Pixel(_)) | None => Ok(None),
        }
    }
}

fn kind_of(buffer: &WlBuffer) -> Option<(Kind, Size<i32, Buffer>, bool)> {
    if let Ok(pixel) = get_single_pixel_buffer(buffer) {
        let rgba = pixel.rgba32f();
        return Some((Kind::Pixel(rgba), Size::from((1, 1)), rgba[3] < 1.0));
    }
    if let Ok(dmabuf) = get_dmabuf(buffer) {
        let alpha =
            vulkan::format_of(dmabuf.format().code as u32).is_none_or(|format| format.alpha);
        let size = dmabuf.size();
        return Some((Kind::Gpu(dmabuf.clone()), size, alpha));
    }
    with_buffer_contents(buffer, |_, _, data| {
        let fourcc = shm_format_to_fourcc(data.format)?;
        let alpha = vulkan::format_of(fourcc as u32).is_none_or(|format| format.alpha);
        Some((Kind::Memory, Size::from((data.width, data.height)), alpha))
    })
    .ok()
    .flatten()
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
        .rects
        .iter()
        .fold(Vec::new(), |opaque, (kind, rect)| {
            let Some(rect) = rect.intersection(whole) else {
                return opaque;
            };
            match kind {
                RectangleKind::Add => {
                    let mut opaque = opaque;
                    let added = rect.subtract_rects(opaque.iter().copied());
                    opaque.extend(added);
                    opaque
                }
                RectangleKind::Subtract => Rectangle::subtract_rects_many(opaque, [rect]),
            }
        })
}

fn copy_memory(
    renderer: &mut Renderer,
    buffer: &WlBuffer,
    reused: Option<Texture>,
    changed: Option<Vec<Rectangle<i32, Buffer>>>,
) -> Result<Option<Texture>, VulkanError> {
    let copied = with_buffer_contents(buffer, |pointer, length, data| {
        let Some(fourcc) = shm_format_to_fourcc(data.format) else {
            return Ok(None);
        };
        let Some(format) = vulkan::format_of(fourcc as u32) else {
            return Ok(None);
        };
        let (width, height) = (data.width.max(0) as u32, data.height.max(0) as u32);
        let stride = data.stride.max(0) as usize;
        let offset = data.offset.max(0) as usize;
        let needed = offset
            + (height as usize).saturating_sub(1) * stride
            + width as usize * format.bytes_per_pixel();
        if needed > length || width == 0 || height == 0 {
            return Ok(None);
        }
        // SAFETY: the pool is mapped for `length` bytes through the call,
        // and the buffer was checked to lie within it.
        let pixels = unsafe { std::slice::from_raw_parts(pointer, length) };
        let pixels = &pixels[offset..];
        let fits = reused.filter(|texture| {
            texture.size() == (width, height) && texture.format().fourcc == format.fourcc
        });
        match (fits, changed) {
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
                renderer.upload(&texture, pixels, stride, &regions)?;
                Ok(Some(texture))
            }
            _ => renderer
                .import_memory(pixels, fourcc as u32, (width, height), stride, false)
                .map(Some),
        }
    });
    match copied {
        Ok(copied) => copied,
        Err(error) => {
            warn!("a shared memory buffer cannot be read: {error}");
            Ok(None)
        }
    }
}

fn import(renderer: &mut Renderer, dmabuf: &Dmabuf) -> Result<Texture, VulkanError> {
    let planes: Vec<vulkan::Plane<'_>> = dmabuf
        .handles()
        .zip(dmabuf.offsets())
        .zip(dmabuf.strides())
        .map(|((fd, offset), stride)| vulkan::Plane { fd, offset, stride })
        .collect();
    let format = dmabuf.format();
    let size = dmabuf.size();
    renderer.import_dmabuf(
        &vulkan::Dmabuf {
            width: size.w.max(0) as u32,
            height: size.h.max(0) as u32,
            fourcc: format.code as u32,
            modifier: format.modifier.into(),
            planes: &planes,
        },
        dmabuf.y_inverted(),
        false,
    )
}

fn state_of(states: &SurfaceData) -> &RefCell<State> {
    states.data_map.get_or_insert(|| RefCell::new(State::new()))
}

/// Takes in a surface's commit and those of the synced subsurfaces under
/// it, which apply with it; `client_scale` is its client's, as Xwayland
/// scales X11 clients.
pub fn committed(surface: &WlSurface, client_scale: f64) {
    if is_sync_subsurface(surface) {
        return;
    }
    with_surface_tree_upward(
        surface,
        (),
        |_, _, ()| TraversalAction::DoChildren(()),
        |_, states, ()| state_of(states).borrow_mut().update(states, client_scale),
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
            .get::<RefCell<State>>()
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
        .get::<RefCell<State>>()
        .and_then(|state| state.borrow().view)
}

/// What a surface and the subsurfaces it shows cover, its origin at
/// `location`.
pub fn bbox(surface: &WlSurface, location: Point<i32, Logical>) -> Rectangle<i32, Logical> {
    let mut covered = Rectangle::new(location, Size::default());
    with_surface_tree_downward(
        surface,
        location,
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
        location,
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
        Some(Point::default()),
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

/// Whether what a surface shows hides all of `rect`, in its own
/// coordinates; from its states, as a walk of its tree has them.
pub fn hides(states: &SurfaceData, rect: Rectangle<i32, Logical>) -> bool {
    states
        .data_map
        .get::<RefCell<State>>()
        .is_some_and(|state| {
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
pub struct Held {
    keep: Rc<Attached>,
    /// The client's dmabuf backing the element, eligible for direct plane
    /// scanout without GPU compositing.
    pub dmabuf: Dmabuf,
}

impl vulkan::Fenced for Held {
    fn fenced(&self, sync_file: BorrowedFd<'_>) -> bool {
        match sync_file.try_clone_to_owned() {
            Ok(fence) => {
                *self.keep.fence.borrow_mut() = Some(fence);
                true
            }
            Err(error) => {
                warn!("a buffer waits for the GPU to end without its fence: {error}");
                false
            }
        }
    }
}

impl std::fmt::Debug for Held {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Held")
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
) -> Vec<Element<Texture>> {
    if !surface.is_alive() {
        return with_states(surface, |states| {
            let state = states.data_map.get::<RefCell<State>>()?;
            element_of(&mut state.borrow_mut(), renderer, location, scale, alpha)
                .inspect_err(|error| warn!("a surface cannot be drawn: {error}"))
                .ok()
                .flatten()
        })
        .into_iter()
        .collect();
    }
    let mut elements = Vec::new();
    with_surface_tree_downward(
        surface,
        location,
        |_, states, location| match states
            .data_map
            .get::<RefCell<State>>()
            .and_then(|state| state.borrow().view)
        {
            Some(view) => {
                TraversalAction::DoChildren(*location + view.offset.to_f64().to_physical(scale))
            }
            None => TraversalAction::SkipChildren,
        },
        |_, states, location| {
            let Some(state) = states.data_map.get::<RefCell<State>>() else {
                return;
            };
            let multiplier = states
                .cached_state
                .get::<AlphaModifierSurfaceCachedState>()
                .current()
                .multiplier_f32()
                .unwrap_or(1.0);
            match element_of(
                &mut state.borrow_mut(),
                renderer,
                *location,
                scale,
                alpha * multiplier,
            ) {
                Ok(Some(element)) => elements.push(element),
                Ok(None) => {}
                Err(error) => warn!("a surface cannot be drawn: {error}"),
            }
        },
        |_, _, _| true,
    );
    elements
}

fn element_of(
    state: &mut State,
    renderer: &mut Renderer,
    location: Point<f64, Physical>,
    scale: Scale<f64>,
    alpha: f32,
) -> Result<Option<Element<Texture>>, VulkanError> {
    let Some(view) = state.view else {
        return Ok(None);
    };
    let location = location + view.offset.to_f64().to_physical(scale);
    let origin = location.to_i32_round();
    let size = ((view.dst.to_f64().to_physical(scale).to_point() + location).to_i32_round()
        - origin)
        .to_size();
    let geometry = Rectangle::new(origin, size);
    let draw = if let Some(Kind::Pixel(color)) = state.kind {
        Draw::Solid(color)
    } else {
        let Some(image) = state.texture(renderer)? else {
            return Ok(None);
        };
        let src = view.src.to_buffer(
            f64::from(state.scale),
            state.transform,
            &state.surface_size().to_f64(),
        );
        Draw::Texture(Sampled {
            image,
            src,
            transform: state.transform,
            content: Some(Content::of(&state.history)),
        })
    };
    let mut element = Element::new(state.id, geometry, draw);
    element.alpha = alpha;
    if alpha >= 1.0 {
        element.opaque = state
            .opaque
            .iter()
            .map(|rect| {
                let loc = rect.loc.to_f64().to_physical(scale) + location;
                let end = (rect.loc + rect.size.to_point())
                    .to_f64()
                    .to_physical(scale)
                    + location;
                let (loc, end) = (loc.to_i32_round(), end.to_i32_round());
                Rectangle::new(loc, (end - loc).to_size())
            })
            .filter_map(|rect| rect.intersection(geometry))
            .collect();
    }
    if let Some(Kind::Gpu(dmabuf)) = &state.kind
        && let Some(attached) = &state.attached
    {
        element.held = Some(Held {
            keep: Rc::clone(attached),
            dmabuf: dmabuf.clone(),
        });
    }
    Ok(Some(element))
}

#[cfg(test)]
mod tests {
    use smithay::wayland::compositor::RegionAttributes;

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
        let mut attributes = SurfaceAttributes::default();
        attributes.opaque_region = Some(RegionAttributes {
            rects: vec![
                (RectangleKind::Add, logical(-10, 0, 60, 30)),
                (RectangleKind::Subtract, logical(10, 10, 10, 10)),
                (RectangleKind::Add, logical(12, 12, 2, 2)),
            ],
        });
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
}
