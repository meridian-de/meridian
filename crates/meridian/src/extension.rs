//! Objects that extend a surface, of which most protocols allow it one of
//! each kind at a time.

use std::sync::Mutex;

use smithay::{
    reexports::wayland_server::{Resource, Weak, protocol::wl_surface::WlSurface},
    wayland::compositor::{SurfaceData, with_states},
};

struct Given<I>(Mutex<Option<Weak<I>>>);

/// Gives `surface` `object`, unless it has a living object of that kind
/// already: whether it was given.
pub fn attach<I: Resource + Send + Sync + 'static>(surface: &WlSurface, object: &I) -> bool {
    with_states(surface, |states| {
        states
            .data_map
            .insert_if_missing_threadsafe(|| Given::<I>(Mutex::new(None)));
        let given = states
            .data_map
            .get::<Given<I>>()
            .expect("the surface's objects");
        let mut given = given.0.lock().expect("the surface's objects");
        let taken = given
            .as_ref()
            .is_some_and(|held| held.upgrade().is_ok_and(|held| held.is_alive()));
        if !taken {
            *given = Some(object.downgrade());
        }
        !taken
    })
}

/// The living object of kind `I` a surface has, from its states.
pub fn attached<I: Resource + Send + Sync + 'static>(states: &SurfaceData) -> Option<I> {
    let given = states.data_map.get::<Given<I>>()?;
    let given = given.0.lock().expect("the surface's objects");
    given
        .as_ref()
        .and_then(|held| held.upgrade().ok())
        .filter(Resource::is_alive)
}
