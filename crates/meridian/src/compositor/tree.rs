//! A surface and its subsurfaces as a tree, as their states were last
//! applied, and walks over it.

use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;

use super::surface::{SurfaceData, lock};

/// What a walk does past a surface.
#[derive(Debug)]
pub enum TraversalAction<T> {
    /// Goes on to its subsurfaces, handing them `T`.
    DoChildren(T),
    SkipChildren,
}

/// The surface a subsurface is on, while it is one.
pub fn get_parent(surface: &WlSurface) -> Option<WlSurface> {
    lock(surface).link.as_ref()?.parent.upgrade().ok()
}

/// Whether a surface's commits wait for its parent's: it is synchronized
/// or a surface above it is.
pub fn is_sync_subsurface(surface: &WlSurface) -> bool {
    let mut surface = surface.clone();
    loop {
        let link = lock(&surface).link.clone();
        match link {
            None => return false,
            Some(link) if link.sync => return true,
            Some(link) => match link.parent.upgrade() {
                Ok(parent) => surface = parent,
                Err(_) => return false,
            },
        }
    }
}

/// Walks a tree bottom first, as it is drawn. `filter` decides at each
/// surface whether to go on to its subsurfaces, `processor` is called on
/// each surface in its place among them, and `post_filter` after them,
/// ending the walk if it answers false. Each is handed the surface's data
/// locked: they lock no other surface of the tree's ancestors, as none is.
pub fn with_surface_tree_upward<T>(
    surface: &WlSurface,
    initial: &T,
    mut filter: impl FnMut(&WlSurface, &SurfaceData, &T) -> TraversalAction<T>,
    mut processor: impl FnMut(&WlSurface, &SurfaceData, &T),
    mut post_filter: impl FnMut(&WlSurface, &SurfaceData, &T) -> bool,
) {
    walk(
        surface,
        initial,
        &mut filter,
        &mut processor,
        &mut post_filter,
        false,
    );
}

/// The same, topmost first, as a pointer finds them.
pub fn with_surface_tree_downward<T>(
    surface: &WlSurface,
    initial: &T,
    mut filter: impl FnMut(&WlSurface, &SurfaceData, &T) -> TraversalAction<T>,
    mut processor: impl FnMut(&WlSurface, &SurfaceData, &T),
    mut post_filter: impl FnMut(&WlSurface, &SurfaceData, &T) -> bool,
) {
    walk(
        surface,
        initial,
        &mut filter,
        &mut processor,
        &mut post_filter,
        true,
    );
}

fn walk<T>(
    surface: &WlSurface,
    value: &T,
    filter: &mut impl FnMut(&WlSurface, &SurfaceData, &T) -> TraversalAction<T>,
    processor: &mut impl FnMut(&WlSurface, &SurfaceData, &T),
    post_filter: &mut impl FnMut(&WlSurface, &SurfaceData, &T) -> bool,
    topmost_first: bool,
) -> bool {
    let (next, below, above) = {
        let mut inner = lock(surface);
        let next = match filter(surface, &inner.data, value) {
            TraversalAction::DoChildren(next) => next,
            TraversalAction::SkipChildren => {
                processor(surface, &inner.data, value);
                return true;
            }
        };
        let stack = inner.data.cached_state.stack().current();
        let children = (!stack.is_empty()).then(|| stack.split());
        let Some((below, above)) = children else {
            processor(surface, &inner.data, value);
            return post_filter(surface, &inner.data, value);
        };
        (next, below, above)
    };
    // `None` is the surface itself, between those below and above it.
    let steps: Vec<Option<&WlSurface>> = if topmost_first {
        above
            .iter()
            .rev()
            .map(Some)
            .chain([None])
            .chain(below.iter().rev().map(Some))
            .collect()
    } else {
        below
            .iter()
            .map(Some)
            .chain([None])
            .chain(above.iter().map(Some))
            .collect()
    };
    for step in steps {
        match step {
            Some(child) => {
                if !walk(child, &next, filter, processor, post_filter, topmost_first) {
                    return false;
                }
            }
            None => processor(surface, &lock(surface).data, value),
        }
    }
    post_filter(surface, &lock(surface).data, value)
}
