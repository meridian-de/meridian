//! content-type: what a surface says it shows, still pictures, a video or
//! a game.

use smithay::{
    reexports::{
        wayland_protocols::wp::content_type::v1::server::wp_content_type_v1::Type,
        wayland_server::protocol::wl_surface::WlSurface,
    },
    wayland::{compositor::with_states, content_type::ContentTypeSurfaceCachedState},
};

/// What the surface says it shows.
pub fn content_of(surface: &WlSurface) -> Type {
    with_states(surface, |states| {
        *states
            .cached_state
            .get::<ContentTypeSurfaceCachedState>()
            .current()
            .content_type()
    })
}

/// How a window's info names what it shows.
pub fn name(content: Type) -> &'static str {
    match content {
        Type::Photo => "photo",
        Type::Video => "video",
        Type::Game => "game",
        _ => "none",
    }
}
