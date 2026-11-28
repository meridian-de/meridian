//! `wl_surface`: its double-buffered state, its commits and its end.

use std::{
    cell::Cell,
    sync::{Arc, Mutex, MutexGuard},
};

use wayland_server::{
    Client, DataInit, DisplayHandle, Resource, WEnum, Weak,
    backend::{ClientId, ObjectId},
    protocol::{
        wl_buffer::WlBuffer,
        wl_callback::{self, WlCallback},
        wl_surface::{self, WlSurface},
    },
};

use super::{
    HookId, Role,
    cache::{Cacheable, Cached},
    client_scale, from_client,
    region::{RegionAttributes, region_of},
    subsurface::{self, Stack},
    transaction::{Blocker, Transaction},
};
use crate::{
    dispatch::Requests,
    geometry::{Buffer, Logical, Point, Rectangle, Size, Transform, of_wl_transform, wl_transform},
    state::State,
    user_data::UserDataMap,
};

type PreCommit = dyn Fn(&mut State, &WlSurface) + Send + Sync;
type Destruction = dyn Fn(&mut State, &WlSurface) + Send + Sync;

/// What a surface is: its role, its states and the data kept with it.
#[derive(Debug)]
pub struct SurfaceData {
    pub role: Option<Role>,
    pub data_map: UserDataMap,
    pub cached_state: Cached,
    /// Where a subsurface is on its parent, as the parent's state was last
    /// applied.
    pub location: Point<i32, Logical>,
    preferred: Cell<(i32, Transform)>,
}

/// A surface's buffer from a commit on.
#[derive(Debug)]
pub enum BufferAssignment {
    Removed,
    NewBuffer(WlBuffer),
}

/// Past this many rectangles a surface's damage is all of its buffer, cut
/// to the buffer's size where it is taken in. A client may damage any
/// number before a commit, and commits without a buffer gather them until
/// one comes, every frame drawing them working through each.
const MOST_DAMAGE: usize = 256;

/// Where a surface changed, in its own coordinates or its buffer's.
#[derive(Debug, PartialEq, Eq)]
pub enum Damage {
    Surface(Rectangle<i32, Logical>),
    Buffer(Rectangle<i32, Buffer>),
}

/// The state of `wl_surface` itself. What is taken in once, the buffer,
/// its offset, damage and frame callbacks, is taken out of the current
/// state as it is used.
#[derive(Debug)]
pub struct SurfaceAttributes {
    pub buffer: Option<BufferAssignment>,
    pub buffer_delta: Option<Point<i32, Logical>>,
    pub buffer_scale: i32,
    pub buffer_transform: Transform,
    pub opaque_region: Option<RegionAttributes>,
    pub input_region: Option<RegionAttributes>,
    pub damage: Vec<Damage>,
    pub frame_callbacks: Vec<WlCallback>,
}

impl Default for SurfaceAttributes {
    fn default() -> Self {
        Self {
            buffer: None,
            buffer_delta: None,
            buffer_scale: 1,
            buffer_transform: Transform::Normal,
            opaque_region: None,
            input_region: None,
            damage: Vec::new(),
            frame_callbacks: Vec::new(),
        }
    }
}

impl Cacheable for SurfaceAttributes {
    fn commit(&mut self) -> Self {
        Self {
            buffer: self.buffer.take(),
            buffer_delta: self.buffer_delta.take(),
            buffer_scale: self.buffer_scale,
            buffer_transform: self.buffer_transform,
            opaque_region: self.opaque_region.clone(),
            input_region: self.input_region.clone(),
            damage: std::mem::take(&mut self.damage),
            frame_callbacks: std::mem::take(&mut self.frame_callbacks),
        }
    }

    fn merge_into(self, into: &mut Self) {
        if let Some(buffer) = self.buffer
            && let Some(BufferAssignment::NewBuffer(replaced)) = into.buffer.replace(buffer)
            && !matches!(&into.buffer, Some(BufferAssignment::NewBuffer(new)) if *new == replaced)
        {
            replaced.release();
        }
        into.buffer_delta = match (into.buffer_delta, self.buffer_delta) {
            (Some(before), Some(after)) => Some(before + after),
            (before, after) => after.or(before),
        };
        into.buffer_scale = self.buffer_scale;
        into.buffer_transform = self.buffer_transform;
        into.opaque_region = self.opaque_region;
        into.input_region = self.input_region;
        into.damage.extend(self.damage);
        into.bound_damage();
        into.frame_callbacks.extend(self.frame_callbacks);
    }
}

impl SurfaceAttributes {
    pub fn add_damage(&mut self, damage: Damage) {
        self.damage.push(damage);
        self.bound_damage();
    }

    fn bound_damage(&mut self) {
        if self.damage.len() > MOST_DAMAGE {
            let whole = Rectangle::new((0, 0).into(), (i32::MAX, i32::MAX).into());
            self.damage = vec![Damage::Buffer(whole)];
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct Link {
    pub(super) object: ObjectId,
    pub(super) parent: Weak<WlSurface>,
    pub(super) sync: bool,
}

pub(super) struct Inner {
    pub(super) data: SurfaceData,
    pub(super) link: Option<Link>,
    pub(super) loose: Transaction,
    commits: u64,
    buffer_size: Option<Size<i32, Buffer>>,
    role_object: Option<ObjectId>,
    pre_commit: Vec<(HookId, Arc<PreCommit>)>,
    destruction: Vec<Arc<Destruction>>,
}

impl std::fmt::Debug for Inner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Inner")
            .field("data", &self.data)
            .field("link", &self.link)
            .field("commits", &self.commits)
            .finish_non_exhaustive()
    }
}

#[derive(Debug)]
pub(super) struct Surface(Mutex<Inner>);

impl Surface {
    pub(super) fn new() -> Self {
        Self(Mutex::new(Inner {
            data: SurfaceData {
                role: None,
                data_map: UserDataMap::new(),
                cached_state: Cached::default(),
                location: Point::default(),
                preferred: Cell::new((1, Transform::Normal)),
            },
            link: None,
            loose: Transaction::default(),
            commits: 0,
            buffer_size: None,
            role_object: None,
            pre_commit: Vec::new(),
            destruction: Vec::new(),
        }))
    }
}

/// A surface's data, locked. Only one surface is locked at a time, and
/// none while Meridian is called back.
///
/// # Panics
///
/// For a surface Meridian did not make, which there is none of.
pub(super) fn lock(surface: &WlSurface) -> MutexGuard<'_, Inner> {
    surface
        .data::<Surface>()
        .expect("every surface is Meridian's")
        .0
        .lock()
        .expect("a surface's state")
}

pub fn with_states<T>(surface: &WlSurface, f: impl FnOnce(&SurfaceData) -> T) -> T {
    f(&lock(surface).data)
}

/// Whether the pending commit gives the surface content, a buffer or edits
/// of its canvas, or takes it away; none when it does neither.
pub fn attaches(states: &SurfaceData) -> Option<bool> {
    match states
        .cached_state
        .get::<SurfaceAttributes>()
        .pending()
        .buffer
    {
        Some(BufferAssignment::NewBuffer(_)) => Some(true),
        Some(BufferAssignment::Removed) => Some(false),
        None => crate::canvas::pending_content(states),
    }
}

/// Gives a surface its role, unless it has another.
pub fn give_role(surface: &WlSurface, role: Role) -> Result<(), AlreadyHasRole> {
    let mut inner = lock(surface);
    match inner.data.role {
        Some(had) if had != role => Err(AlreadyHasRole),
        _ => {
            inner.data.role = Some(role);
            Ok(())
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AlreadyHasRole;

pub fn get_role(surface: &WlSurface) -> Option<Role> {
    lock(surface).data.role
}

/// The object playing a surface's role, which is to go before the surface.
pub fn set_role_object(surface: &WlSurface, object: &impl Resource) {
    lock(surface).role_object = Some(object.id());
}

pub fn add_pre_commit_hook(
    surface: &WlSurface,
    hook: impl Fn(&mut State, &WlSurface) + Send + Sync + 'static,
) -> HookId {
    let id = HookId::next();
    lock(surface).pre_commit.push((id, Arc::new(hook)));
    id
}

pub fn remove_pre_commit_hook(surface: &WlSurface, id: HookId) {
    lock(surface).pre_commit.retain(|(hook, _)| *hook != id);
}

pub fn add_destruction_hook(
    surface: &WlSurface,
    hook: impl Fn(&mut State, &WlSurface) + Send + Sync + 'static,
) {
    lock(surface).destruction.push(Arc::new(hook));
}

/// Holds the update a surface commits next back until `blocker` is
/// through, with every update applied with it.
pub fn add_blocker(surface: &WlSurface, blocker: impl Blocker + Send + 'static) {
    lock(surface).loose.block(Box::new(blocker));
}

/// Tells a surface the buffer scale and transform to draw at, where they
/// are not what it was told.
pub fn send_surface_state(
    surface: &WlSurface,
    states: &SurfaceData,
    scale: i32,
    transform: Transform,
) {
    if surface.version() < 6 {
        return;
    }
    let (told_scale, told_transform) = states.preferred.get();
    if told_scale != scale {
        surface.preferred_buffer_scale(scale);
    }
    if told_transform != transform {
        surface.preferred_buffer_transform(wl_transform(transform));
    }
    states.preferred.set((scale, transform));
}

impl Requests<WlSurface> for Surface {
    fn request(
        &self,
        state: &mut State,
        client: &Client,
        surface: &WlSurface,
        request: wl_surface::Request,
        display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        let scale = client_scale(client);
        let to_logical = |x: i32, y: i32| from_client(x, y, 0, 0, scale).loc;
        let pending = |f: &mut dyn FnMut(&mut SurfaceAttributes)| {
            let inner = lock(surface);
            f(inner.data.cached_state.get::<SurfaceAttributes>().pending());
        };
        match request {
            wl_surface::Request::Attach { buffer, x, y } => {
                let offset = (x != 0 || y != 0).then(|| to_logical(x, y));
                if offset.is_some() && surface.version() >= 5 {
                    surface.post_error(
                        wl_surface::Error::InvalidOffset,
                        "attach takes no offset from version 5 on",
                    );
                    return;
                }
                pending(&mut |attributes| {
                    if offset.is_some() {
                        attributes.buffer_delta = offset;
                    }
                    attributes.buffer = Some(match buffer.clone() {
                        Some(buffer) => BufferAssignment::NewBuffer(buffer),
                        None => BufferAssignment::Removed,
                    });
                });
            }
            wl_surface::Request::Damage {
                x,
                y,
                width,
                height,
            } => {
                if width < 0 || height < 0 {
                    return;
                }
                let rect = from_client(x, y, width, height, scale);
                pending(&mut |attributes| attributes.add_damage(Damage::Surface(rect)));
            }
            wl_surface::Request::DamageBuffer {
                x,
                y,
                width,
                height,
            } => {
                if width < 0 || height < 0 {
                    return;
                }
                let rect = Rectangle::new((x, y).into(), (width, height).into());
                pending(&mut |attributes| attributes.add_damage(Damage::Buffer(rect)));
            }
            wl_surface::Request::Frame { callback } => {
                let callback = data_init.init(callback, Callback);
                pending(&mut |attributes| attributes.frame_callbacks.push(callback.clone()));
            }
            wl_surface::Request::SetOpaqueRegion { region } => {
                let region = region.as_ref().map(region_of);
                pending(&mut |attributes| attributes.opaque_region.clone_from(&region));
            }
            wl_surface::Request::SetInputRegion { region } => {
                let region = region.as_ref().map(region_of);
                pending(&mut |attributes| attributes.input_region.clone_from(&region));
            }
            wl_surface::Request::SetBufferTransform { transform } => {
                let WEnum::Value(transform) = transform else {
                    surface.post_error(
                        wl_surface::Error::InvalidTransform,
                        "the transform is none of wl_output's",
                    );
                    return;
                };
                pending(&mut |attributes| attributes.buffer_transform = of_wl_transform(transform));
            }
            wl_surface::Request::SetBufferScale { scale } => {
                if scale < 1 {
                    surface.post_error(wl_surface::Error::InvalidScale, "the scale is below 1");
                    return;
                }
                pending(&mut |attributes| attributes.buffer_scale = scale);
            }
            wl_surface::Request::Offset { x, y } => {
                let offset = to_logical(x, y);
                pending(&mut |attributes| attributes.buffer_delta = Some(offset));
            }
            wl_surface::Request::Commit => commit(state, surface),
            wl_surface::Request::Destroy => {
                let role_object = lock(surface).role_object.clone();
                if role_object.is_some_and(|object| display.object_info(object).is_ok()) {
                    surface.post_error(
                        wl_surface::Error::DefunctRoleObject,
                        "destroyed before its role object",
                    );
                }
            }
            _ => {}
        }
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, surface: &WlSurface) {
        destroyed(state, surface);
    }
}

fn commit(state: &mut State, surface: &WlSurface) {
    let hooks: Vec<_> = lock(surface)
        .pre_commit
        .iter()
        .map(|(_, hook)| Arc::clone(hook))
        .collect();
    for hook in hooks {
        hook(state, surface);
    }
    if !sized_to_scale(surface) {
        return;
    }
    let synced = super::tree::is_sync_subsurface(surface);
    let (mut transaction, id) = {
        let mut inner = lock(surface);
        inner.commits += 1;
        let id = inner.commits;
        inner.data.cached_state.commit(id);
        (std::mem::take(&mut inner.loose), id)
    };
    for child in subsurface::children(surface) {
        let mut child = lock(&child);
        let child_synced = synced || child.link.as_ref().is_some_and(|link| link.sync);
        if child_synced {
            transaction.absorb(std::mem::take(&mut child.loose));
        }
    }
    transaction.add(surface, id);
    if synced {
        lock(surface).loose = transaction;
    } else {
        super::queue(state, surface.client().as_ref(), transaction);
    }
}

fn sized_to_scale(surface: &WlSurface) -> bool {
    let mut inner = lock(surface);
    let (size, scale) = {
        let mut attributes = inner.data.cached_state.get::<SurfaceAttributes>();
        let pending = attributes.pending();
        let size = match &pending.buffer {
            Some(BufferAssignment::NewBuffer(buffer)) => crate::buffers::dimensions(buffer),
            Some(BufferAssignment::Removed) => None,
            None => inner.buffer_size,
        };
        (size, pending.buffer_scale)
    };
    inner.buffer_size = size;
    let cropped = inner
        .data
        .cached_state
        .get::<crate::viewporter::Viewport>()
        .pending()
        .src
        .is_some();
    let exempt = matches!(
        inner.data.role,
        None | Some(Role::Cursor | Role::ToolCursor)
    );
    drop(inner);
    let whole = size.is_none_or(|size| size.w % scale == 0 && size.h % scale == 0);
    if whole || cropped || exempt {
        return true;
    }
    surface.post_error(
        wl_surface::Error::InvalidSize,
        format!("a buffer of {size:?} is not whole at scale {scale}"),
    );
    false
}

fn destroyed(state: &mut State, surface: &WlSurface) {
    let (link, children, buffers, hooks) = {
        let mut inner = lock(surface);
        let link = inner.link.take();
        let mut children: Vec<WlSurface> = Vec::new();
        inner.data.cached_state.stack().each(|stack| {
            for child in stack.take_all() {
                if !children.contains(&child) {
                    children.push(child);
                }
            }
        });
        let mut buffers: Vec<WlBuffer> = Vec::new();
        {
            let mut attributes = inner.data.cached_state.get::<SurfaceAttributes>();
            // A buffer only attached was never the surface's to give back.
            attributes.pending().buffer = None;
            attributes.each(|attributes| {
                if let Some(BufferAssignment::NewBuffer(buffer)) = attributes.buffer.take()
                    && !buffers.contains(&buffer)
                {
                    buffers.push(buffer);
                }
            });
        }
        (
            link,
            children,
            buffers,
            std::mem::take(&mut inner.destruction),
        )
    };
    if let Some(parent) = link.and_then(|link| link.parent.upgrade().ok()) {
        subsurface::remove(&parent, surface);
    }
    for child in &children {
        subsurface::orphan(state, child, surface);
    }
    for buffer in buffers {
        buffer.release();
    }
    for hook in hooks {
        hook(state, surface);
    }
}

pub(super) fn apply(state: &mut State, transaction: Transaction) {
    let mut applied = Vec::with_capacity(transaction.updates.len());
    for (surface, id) in transaction.updates {
        let Ok(surface) = surface.upgrade() else {
            continue;
        };
        let placed = {
            let mut inner = lock(&surface);
            inner.data.cached_state.apply(id);
            inner.data.cached_state.stack().current().placed()
        };
        for (child, location) in placed {
            lock(&child).data.location = location;
        }
        applied.push(surface);
    }
    for surface in applied {
        state.surface_committed(&surface);
    }
}

impl Stack {
    fn take_all(&mut self) -> Vec<WlSurface> {
        std::mem::take(self).into_surfaces()
    }
}

#[derive(Debug)]
pub(super) struct Callback;

impl Requests<WlCallback> for Callback {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &WlCallback,
        _request: wl_callback::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offsets_not_yet_taken_add_up_and_regions_follow_the_newest() {
        let mut current = SurfaceAttributes {
            buffer_delta: Some((3, 4).into()),
            ..SurfaceAttributes::default()
        };
        SurfaceAttributes {
            buffer_delta: Some((1, -1).into()),
            buffer_scale: 2,
            input_region: Some(RegionAttributes::default()),
            ..SurfaceAttributes::default()
        }
        .merge_into(&mut current);
        assert_eq!(current.buffer_delta, Some((4, 3).into()));
        assert_eq!(current.buffer_scale, 2);
        assert_eq!(current.input_region, Some(RegionAttributes::default()));
        SurfaceAttributes::default().merge_into(&mut current);
        assert_eq!(current.buffer_delta, Some((4, 3).into()));
        assert_eq!(current.input_region, None);
    }

    #[test]
    fn damage_gathered_without_a_buffer_stays_bounded() {
        let mut pending = SurfaceAttributes::default();
        let mut current = SurfaceAttributes::default();
        for at in 0..10_000 {
            pending.add_damage(Damage::Buffer(Rectangle::new(
                (at, 0).into(),
                (1, 1).into(),
            )));
            pending.commit().merge_into(&mut current);
            assert!(current.damage.len() <= MOST_DAMAGE, "{at}");
        }
        for _ in 0..10_000 {
            pending.add_damage(Damage::Surface(Rectangle::new(
                (0, 0).into(),
                (1, 1).into(),
            )));
        }
        assert!(pending.damage.len() <= MOST_DAMAGE);
    }
}
