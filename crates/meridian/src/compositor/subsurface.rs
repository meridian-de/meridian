//! `wl_subcompositor` and `wl_subsurface`: surfaces placed on a parent,
//! their place and stacking double-buffered state of the parent, their
//! commits applied with the parent's while synchronized.

use wayland_server::{
    Client, DataInit, DisplayHandle, Resource,
    protocol::{
        wl_subcompositor::{self, WlSubcompositor},
        wl_subsurface::{self, WlSubsurface},
        wl_surface::WlSurface,
    },
};

use super::{
    Role,
    cache::Cacheable,
    client_scale, from_client,
    surface::{Link, give_role, lock},
    tree::{get_parent, is_sync_subsurface},
};
use crate::{
    dispatch::Requests,
    geometry::{Logical, Point},
    state::State,
};

/// A surface's subsurfaces below it and above it, each bottom first, with
/// where each is on it.
#[derive(Debug, Clone, Default)]
pub struct Stack {
    below: Vec<(WlSurface, Point<i32, Logical>)>,
    above: Vec<(WlSurface, Point<i32, Logical>)>,
}

impl Cacheable for Stack {
    fn commit(&mut self) -> Self {
        self.clone()
    }
}

impl Stack {
    fn layers(&self) -> impl Iterator<Item = &(WlSurface, Point<i32, Logical>)> {
        self.below.iter().chain(&self.above)
    }

    fn holds(&self, surface: &WlSurface) -> bool {
        self.layers().any(|(held, _)| held == surface)
    }

    fn remove(&mut self, surface: &WlSurface) -> Option<Point<i32, Logical>> {
        let location = self
            .layers()
            .find(|(held, _)| held == surface)
            .map(|(_, location)| *location);
        self.below.retain(|(held, _)| held != surface);
        self.above.retain(|(held, _)| held != surface);
        location
    }

    fn place_above(&mut self, surface: &WlSurface, sibling: Option<&WlSurface>) {
        let location = self.remove(surface).unwrap_or_default();
        let layer = (surface.clone(), location);
        match sibling {
            None => self.above.insert(0, layer),
            Some(sibling) => {
                if let Some(at) = self.below.iter().position(|(held, _)| held == sibling) {
                    self.below.insert(at + 1, layer);
                } else if let Some(at) = self.above.iter().position(|(held, _)| held == sibling) {
                    self.above.insert(at + 1, layer);
                }
            }
        }
    }

    fn place_below(&mut self, surface: &WlSurface, sibling: Option<&WlSurface>) {
        let location = self.remove(surface).unwrap_or_default();
        let layer = (surface.clone(), location);
        match sibling {
            None => self.below.push(layer),
            Some(sibling) => {
                if let Some(at) = self.below.iter().position(|(held, _)| held == sibling) {
                    self.below.insert(at, layer);
                } else if let Some(at) = self.above.iter().position(|(held, _)| held == sibling) {
                    self.above.insert(at, layer);
                }
            }
        }
    }

    pub(super) fn split(&self) -> (Vec<WlSurface>, Vec<WlSurface>) {
        let surfaces = |layers: &[(WlSurface, Point<i32, Logical>)]| {
            layers.iter().map(|(surface, _)| surface.clone()).collect()
        };
        (surfaces(&self.below), surfaces(&self.above))
    }

    pub(super) fn is_empty(&self) -> bool {
        self.below.is_empty() && self.above.is_empty()
    }

    pub(super) fn placed(&self) -> Vec<(WlSurface, Point<i32, Logical>)> {
        self.layers().cloned().collect()
    }

    pub(super) fn into_surfaces(self) -> Vec<WlSurface> {
        self.below
            .into_iter()
            .chain(self.above)
            .map(|(surface, _)| surface)
            .collect()
    }
}

pub(super) fn children(surface: &WlSurface) -> Vec<WlSurface> {
    let mut inner = lock(surface);
    let stack = inner.data.cached_state.stack();
    if stack.pending().is_empty() {
        return Vec::new();
    }
    stack
        .pending()
        .placed()
        .into_iter()
        .map(|(child, _)| child)
        .collect()
}

pub(super) fn remove(parent: &WlSurface, surface: &WlSurface) {
    lock(parent).data.cached_state.stack().each(|stack| {
        stack.remove(surface);
    });
}

pub(super) fn orphan(state: &mut State, surface: &WlSurface, parent: &WlSurface) {
    {
        let mut inner = lock(surface);
        if inner
            .link
            .as_ref()
            .is_none_or(|link| link.parent.id() != parent.id())
        {
            return;
        }
        inner.link = None;
    }
    state.untie(surface);
    desynced(state, surface);
}

pub(super) fn desynced(state: &mut State, surface: &WlSurface) {
    if is_sync_subsurface(surface) {
        return;
    }
    let transaction = std::mem::take(&mut lock(surface).loose);
    if !transaction.is_empty() {
        super::queue(state, surface.client().as_ref(), transaction);
    }
    for child in children(surface) {
        let own_sync = lock(&child).link.as_ref().is_some_and(|link| link.sync);
        if !own_sync {
            desynced(state, &child);
        }
    }
}

#[derive(Debug)]
pub(super) struct Subcompositor;

impl Requests<WlSubcompositor> for Subcompositor {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        resource: &WlSubcompositor,
        request: wl_subcompositor::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        let wl_subcompositor::Request::GetSubsurface {
            id,
            surface,
            parent,
        } = request
        else {
            return;
        };
        let object = data_init.init(
            id,
            Subsurface {
                surface: surface.clone(),
            },
        );
        let taken = {
            let inner = lock(&surface);
            inner.link.is_some() || inner.data.role.is_some_and(|role| role != Role::Subsurface)
        };
        if taken {
            resource.post_error(
                wl_subcompositor::Error::BadSurface,
                "the surface has another role or a wl_subsurface already",
            );
            return;
        }
        if within(&parent, &surface) {
            resource.post_error(
                wl_subcompositor::Error::BadParent,
                "the parent is the surface or under it",
            );
            return;
        }
        if depth(&parent) + height(&surface) > MOST_DEPTH {
            resource.post_error(
                wl_subcompositor::Error::BadParent,
                format!("subsurfaces nested over {MOST_DEPTH} deep"),
            );
            return;
        }
        give_role(&surface, Role::Subsurface).expect("a surface with no other role");
        super::set_role_object(&surface, &object);
        lock(&surface).link = Some(Link {
            object: object.id(),
            parent: parent.downgrade(),
            sync: true,
        });
        // Shown from the parent's next update on, above its other subsurfaces.
        let mut inner = lock(&parent);
        let pending = inner.data.cached_state.stack().pending();
        pending.above.push((surface, Point::default()));
    }
}

/// The most surfaces a tree of subsurfaces nests, its root counted: far
/// more than any toolkit uses, and each is a step down the stack of every
/// walk over the tree.
const MOST_DEPTH: usize = 64;

fn depth(surface: &WlSurface) -> usize {
    let mut depth = 1;
    let mut surface = surface.clone();
    while let Some(parent) = get_parent(&surface) {
        depth += 1;
        surface = parent;
    }
    depth
}

fn height(surface: &WlSurface) -> usize {
    let mut level = vec![surface.clone()];
    let mut height = 0;
    while !level.is_empty() && height <= MOST_DEPTH {
        height += 1;
        level = level.iter().flat_map(children).collect();
    }
    height
}

fn within(surface: &WlSurface, ancestor: &WlSurface) -> bool {
    let mut surface = surface.clone();
    loop {
        if surface == *ancestor {
            return true;
        }
        match get_parent(&surface) {
            Some(parent) => surface = parent,
            None => return false,
        }
    }
}

#[derive(Debug)]
pub(super) struct Subsurface {
    surface: WlSurface,
}

impl Subsurface {
    fn parent(&self, object: &WlSubsurface) -> Option<WlSurface> {
        let link = lock(&self.surface).link.clone()?;
        if link.object != object.id() {
            return None;
        }
        link.parent.upgrade().ok()
    }
}

impl Requests<WlSubsurface> for Subsurface {
    fn request(
        &self,
        state: &mut State,
        client: &Client,
        resource: &WlSubsurface,
        request: wl_subsurface::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        // Inert once the surface or its parent is gone.
        let Some(parent) = self.parent(resource) else {
            return;
        };
        let surface = &self.surface;
        match request {
            wl_subsurface::Request::SetPosition { x, y } => {
                let location = from_client(x, y, 0, 0, client_scale(client)).loc;
                let mut inner = lock(&parent);
                let pending = inner.data.cached_state.stack().pending();
                for (held, at) in pending.below.iter_mut().chain(&mut pending.above) {
                    if held == surface {
                        *at = location;
                    }
                }
            }
            wl_subsurface::Request::PlaceAbove { sibling } => {
                restack(resource, &parent, surface, &sibling, true);
            }
            wl_subsurface::Request::PlaceBelow { sibling } => {
                restack(resource, &parent, surface, &sibling, false);
            }
            wl_subsurface::Request::SetSync => {
                set_sync(surface, true);
            }
            wl_subsurface::Request::SetDesync => {
                let was_sync = set_sync(surface, false);
                if was_sync {
                    desynced(state, surface);
                }
            }
            _ => {}
        }
    }

    fn destroyed(
        &self,
        state: &mut State,
        _client: wayland_server::backend::ClientId,
        resource: &WlSubsurface,
    ) {
        // Taken off its parent at once, the surface shows nowhere until it
        // is made a subsurface again.
        let link = {
            let mut inner = lock(&self.surface);
            if inner
                .link
                .as_ref()
                .is_none_or(|link| link.object != resource.id())
            {
                return;
            }
            inner.link.take()
        };
        if let Some(parent) = link.and_then(|link| link.parent.upgrade().ok()) {
            remove(&parent, &self.surface);
        }
        state.untie(&self.surface);
        desynced(state, &self.surface);
    }
}

fn restack(
    object: &WlSubsurface,
    parent: &WlSurface,
    surface: &WlSurface,
    sibling: &WlSurface,
    above: bool,
) {
    let mut inner = lock(parent);
    let pending = inner.data.cached_state.stack().pending();
    let sibling = if sibling == parent {
        None
    } else if sibling != surface && pending.holds(sibling) {
        Some(sibling)
    } else {
        drop(inner);
        object.post_error(
            wl_subsurface::Error::BadSurface,
            "the surface is neither a sibling nor the parent",
        );
        return;
    };
    if above {
        pending.place_above(surface, sibling);
    } else {
        pending.place_below(surface, sibling);
    }
}

fn set_sync(surface: &WlSurface, sync: bool) -> bool {
    let mut inner = lock(surface);
    inner
        .link
        .as_mut()
        .is_some_and(|link| std::mem::replace(&mut link.sync, sync))
}
